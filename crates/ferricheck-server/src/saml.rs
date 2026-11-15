//! SAML 2.0 single sign-on, ferricheck the service provider, through
//! `saml-rs`: its signature verification checks each signed reference
//! against the certificates in the identity provider's metadata (never one
//! the response carries), refuses an assertion or signature nested where
//! XML signature wrapping hides one, and hands back only content a verified
//! reference covers. On top of that an assertion must be signed itself,
//! name ferricheck in its audience and the organization's ACS as its
//! recipient, answer the `AuthnRequest` this sign-in sent, sit inside its
//! time bounds (five minutes of skew), and never have been accepted before.
//!
//! Each organization is its own service provider: its entity ID is its SP
//! metadata's address and its ACS is its own, so one organization's
//! provider cannot answer for another's.

use std::time::SystemTime;

use saml_rs::{
  AcsEndpoint, AssertionSignaturePolicy, AudienceValidationPolicy, AuthnRequest, AuthnRequestSigningPolicy,
  BrowserInput, CertificatePem, Credentials, EndpointUrl, EntityId, FormField, IdpDescriptor, MetadataTrustPolicy,
  Pending, PendingSnapshot, PrivateKeyPem, RelayStateParam, ReplayCache, ReplayKey, ReplayPolicy, Saml, SamlError,
  SamlValidationContext, Sp, SpConfig, SpValidationPolicy, SsoResponse, StartSso,
};

use crate::oidc::Identity;

/// The most of an identity provider's metadata kept.
pub const MAX_METADATA: usize = 512 * 1024;

/// An organization's service provider key: PKCS#8 and its self-signed
/// certificate, both PEM.
#[derive(Clone)]
pub struct SpKey {
  pub private_key: String,
  pub certificate: String,
}

impl std::fmt::Debug for SpKey {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("SpKey")
      .field("private_key", &"<sealed>")
      .finish_non_exhaustive()
  }
}

impl SpKey {
  /// A new RSA key for `entity_id` and a certificate for it good for ten
  /// years; providers pin the certificate, not its validity. Slow: call it
  /// off the async threads.
  pub fn generate(entity_id: &str) -> anyhow::Result<Self> {
    use rsa::pkcs8::EncodePrivateKey as _;
    let key = rsa::PrivateKey::new(&mut rand::rngs::SysRng, 2048)?;
    let private_key = key.to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)?.to_string();
    let pair = rcgen::KeyPair::from_pkcs8_pem_and_sign_algo(&private_key, &rcgen::PKCS_RSA_SHA256)?;
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(
      rcgen::DnType::CommonName,
      entity_id.chars().take(64).collect::<String>(),
    );
    params.not_before = rcgen::date_time_ymd(2026, 1, 1);
    params.not_after = rcgen::date_time_ymd(2036, 1, 1);
    let certificate = params.self_signed(&pair)?.pem();
    Ok(Self {
      private_key,
      certificate,
    })
  }
}

/// Where an organization's service provider lives on this install, and
/// the key its `AuthnRequest`s are signed with.
#[derive(Debug, Clone)]
pub struct SpPlace {
  pub entity_id: String,
  pub acs_url: String,
  pub key: Option<SpKey>,
}

impl SpPlace {
  #[must_use]
  pub fn of(public: &url::Url, org: &str) -> Self {
    let link = |path: &str| {
      public
        .join(path)
        .map_or_else(|_| format!("{public}{path}"), |url| url.to_string())
    };
    Self {
      entity_id: link(&format!("api/v1/auth/saml/{org}/metadata")),
      acs_url: link(&format!("api/v1/auth/saml/{org}/acs")),
      key: None,
    }
  }

  #[must_use]
  pub fn signing_with(self, key: SpKey) -> Self {
    Self { key: Some(key), ..self }
  }

  fn service_provider(&self) -> Result<Saml<Sp>, SamlError> {
    let mut validation = SpValidationPolicy::recommended();
    validation.assertions = AssertionSignaturePolicy::RequireSigned;
    validation.audience = AudienceValidationPolicy::Validate;
    let mut config =
      SpConfig::builder(EntityId::try_new(&self.entity_id)?).acs_endpoint(AcsEndpoint::post(&self.acs_url)?);
    if let Some(key) = &self.key {
      validation.authn_requests = AuthnRequestSigningPolicy::Sign;
      config = config.credentials(Credentials {
        signing_key: Some(PrivateKeyPem::new(&key.private_key)),
        signing_certificate: Some(CertificatePem::new(&key.certificate)),
        ..Credentials::default()
      });
    }
    Saml::sp(config.validation(validation).build()?)
  }

  /// The service provider's metadata, for the identity provider's admin.
  pub fn metadata(&self) -> Result<String, SamlError> {
    Ok(self.service_provider()?.metadata_xml().to_owned())
  }
}

/// An identity provider's metadata, read: its entity ID, and the descriptor
/// whose certificates verify what it signs.
pub struct Idp {
  descriptor: IdpDescriptor,
}

impl Idp {
  /// Reads metadata an organization's admin gave or its URL served. Its
  /// own signature is not required: an admin uploaded it, or it came over
  /// TLS from the address they gave.
  pub fn read(xml: &str) -> Result<Self, SamlError> {
    Ok(Self {
      descriptor: IdpDescriptor::from_metadata_xml(xml, MetadataTrustPolicy::UnsignedForCompatibility)?,
    })
  }

  #[must_use]
  pub fn entity_id(&self) -> &str {
    self.descriptor.entity_id().as_str()
  }
}

/// A sign-in sent to the identity provider: where to send the browser,
/// and the `AuthnRequest`'s ID its answer must name.
pub struct Started {
  pub url: String,
  pub request_id: String,
}

/// Starts SP-initiated sign-in over HTTP-Redirect, the answer coming back
/// over HTTP-POST with `relay_state`.
pub fn start(place: &SpPlace, idp: &Idp, relay_state: &str) -> Result<Started, SamlError> {
  let sp = place.service_provider()?;
  let relay = RelayStateParam::try_from_option(Some(relay_state.to_owned()))?;
  let started = sp.start_sso(&idp.descriptor, StartSso::redirect().relay_state(relay))?;
  Ok(Started {
    url: started.outbound.redirect_url()?.to_owned(),
    request_id: started.pending.id().as_str().to_owned(),
  })
}

/// The identifiers an accepted response carried, for the caller to record
/// so none is accepted again.
#[derive(Default)]
struct Seen(Vec<(String, String, SystemTime)>);

impl ReplayCache for Seen {
  fn check_and_store(&mut self, key: ReplayKey, expires_at: SystemTime) -> Result<(), SamlError> {
    self.0.push((key.kind().to_owned(), key.value().to_owned(), expires_at));
    Ok(())
  }
}

/// What a verified response says, and the identifiers it must never be
/// accepted under again.
pub struct Accepted {
  pub identity: Identity,
  pub seen: Vec<(String, String, SystemTime)>,
}

/// How an organization maps an assertion's attributes.
pub struct Mapping<'a> {
  /// The attribute carrying the address; the subject's name ID when none.
  pub email: Option<&'a str>,
  pub name: Option<&'a str>,
  pub groups: &'a str,
}

/// Verifies a posted response against the request it answers and reads
/// who it signs in.
pub fn finish(
  place: &SpPlace,
  idp: &Idp,
  (request_id, relay_state): (&str, &str),
  saml_response: &str,
  mapping: &Mapping<'_>,
  now: SystemTime,
) -> Result<Accepted, SamlError> {
  let sp = place.service_provider()?;
  let pending = Pending::<AuthnRequest>::from_snapshot(PendingSnapshot::authn_request(
    request_id,
    RelayStateParam::try_from_option(Some(relay_state.to_owned()))?,
    idp.entity_id(),
    "post",
    &place.acs_url,
    "post",
  ))?;
  let mut seen = Seen::default();
  let fields = vec![
    FormField::new("SAMLResponse", saml_response),
    FormField::new("RelayState", relay_state),
  ];
  let session = sp.finish_sso(
    &idp.descriptor,
    &pending,
    BrowserInput::<SsoResponse>::post(fields),
    SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut seen))
      .with_recipient_endpoint(EndpointUrl::try_new(&place.acs_url)?),
  )?;
  let attribute = |name: &str| {
    session
      .attributes()
      .get(name)
      .map(|attribute| {
        attribute
          .values()
          .iter()
          .map(|value| value.as_str().trim().to_owned())
          .filter(|value| !value.is_empty())
          .collect::<Vec<_>>()
      })
      .unwrap_or_default()
  };
  let subject = session.name_id().value().trim().to_owned();
  let email = match mapping.email {
    Some(name) => attribute(name).into_iter().next(),
    None => Some(subject.clone()),
  }
  .filter(|email| email.contains('@'))
  .ok_or_else(|| SamlError::Invalid("the assertion carries no email address".into()))?
  .to_lowercase();
  let name = mapping.name.and_then(|name| attribute(name).into_iter().next());
  let groups = attribute(mapping.groups);
  Ok(Accepted {
    identity: Identity {
      subject,
      email,
      name,
      groups,
    },
    seen: seen.0,
  })
}
