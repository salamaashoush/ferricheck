//! Paging by SMS and voice call through Twilio: texts with the Messages
//! resource, calls with the Calls resource carrying their `TwiML` inline,
//! both form-encoded under HTTP Basic auth with the account SID and auth
//! token. Twilio's webhooks (replies, keys pressed, status callbacks) are
//! signed with `X-Twilio-Signature`: HMAC-SHA1 under the auth token over
//! the URL it called followed by each form parameter's name and value,
//! sorted by name, in base64.
//!
//! A 429 or a 5xx from Twilio is worth retrying, after `Retry-After` when
//! it says; any other refusal will be refused again.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha1::Sha1;

use crate::config::TwilioConfig;

/// Twilio's error for a number that texted STOP: it is sent nothing more
/// until it texts START.
pub const UNSUBSCRIBED: i64 = 21610;

/// What Twilio handles as opting out and back in, on a long code with
/// its default opt-out management.
const STOP_WORDS: [&str; 8] = [
  "STOP",
  "STOPALL",
  "UNSUBSCRIBE",
  "CANCEL",
  "END",
  "QUIT",
  "REVOKE",
  "OPTOUT",
];
const START_WORDS: [&str; 2] = ["START", "UNSTOP"];

#[derive(Clone)]
pub struct Twilio {
  http: reqwest::Client,
  base: String,
  account: String,
  token: String,
  pub from: String,
}

impl std::fmt::Debug for Twilio {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Twilio")
      .field("base", &self.base)
      .field("account", &self.account)
      .field("from", &self.from)
      .finish_non_exhaustive()
  }
}

/// A text or call Twilio took.
#[derive(Debug, Deserialize)]
pub struct Sent {
  pub sid: String,
  pub status: String,
}

/// Why Twilio did not take a text or call.
#[derive(Debug)]
pub struct Refused {
  pub status: Option<u16>,
  /// Twilio's error code, when it answered with one.
  pub code: Option<i64>,
  pub message: String,
  /// Seconds `Retry-After` asked for.
  pub retry_after: Option<u64>,
  /// Asking again would get the same answer.
  pub permanent: bool,
}

impl std::fmt::Display for Refused {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self.code {
      Some(code) => write!(f, "Twilio refused it ({code}): {}", self.message),
      None => write!(f, "Twilio: {}", self.message),
    }
  }
}

#[derive(Deserialize)]
struct ErrorBody {
  code: Option<i64>,
  message: Option<String>,
}

impl Twilio {
  /// The client, when the account, its token and a number to send from are
  /// all configured.
  #[must_use]
  pub fn from_config(http: reqwest::Client, config: &TwilioConfig) -> Option<Self> {
    let account = config.account_sid.clone().filter(|v| !v.trim().is_empty())?;
    let token = config.auth_token.clone().filter(|v| !v.trim().is_empty())?;
    let from = config.from_number.as_deref().and_then(normalize)?;
    let base = config
      .api_base
      .as_ref()
      .map_or("https://api.twilio.com", url::Url::as_str)
      .trim_end_matches('/')
      .to_owned();
    Some(Self {
      http,
      base,
      account,
      token,
      from,
    })
  }

  async fn create(&self, resource: &str, form: &[(&str, &str)]) -> Result<Sent, Refused> {
    let url = format!("{}/2010-04-01/Accounts/{}/{resource}.json", self.base, self.account);
    let response = self
      .http
      .post(url)
      .basic_auth(&self.account, Some(&self.token))
      .form(form)
      .send()
      .await
      .map_err(|error| Refused {
        status: None,
        code: None,
        message: format!("sending: {error}"),
        retry_after: None,
        permanent: false,
      })?;
    let status = response.status();
    let retry_after = response
      .headers()
      .get(reqwest::header::RETRY_AFTER)
      .and_then(|value| value.to_str().ok())
      .and_then(|value| value.trim().parse::<u64>().ok());
    let body = response.text().await.unwrap_or_default();
    if status.is_success() {
      return serde_json::from_str(&body).map_err(|error| Refused {
        status: Some(status.as_u16()),
        code: None,
        message: format!("an answer that is not a {resource} resource: {error}"),
        retry_after: None,
        permanent: false,
      });
    }
    let error: Option<ErrorBody> = serde_json::from_str(&body).ok();
    Err(Refused {
      status: Some(status.as_u16()),
      code: error.as_ref().and_then(|e| e.code),
      message: error
        .and_then(|e| e.message)
        .unwrap_or_else(|| body.chars().take(300).collect()),
      retry_after,
      permanent: !(status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error()),
    })
  }

  /// Texts `body` to `to`, with status changes posted to `callback`.
  pub async fn text(&self, to: &str, body: &str, callback: Option<&str>) -> Result<Sent, Refused> {
    let mut form = vec![("To", to), ("From", self.from.as_str()), ("Body", body)];
    if let Some(callback) = callback {
      form.push(("StatusCallback", callback));
    }
    self.create("Messages", &form).await
  }

  /// Calls `to` and plays `twiml`, with each step of the call posted to
  /// `callback`. Unanswered after 30 seconds, it is `no-answer`.
  pub async fn call(&self, to: &str, twiml: &str, callback: &str) -> Result<Sent, Refused> {
    self
      .create(
        "Calls",
        &[
          ("To", to),
          ("From", &self.from),
          ("Twiml", twiml),
          ("Timeout", "30"),
          ("StatusCallback", callback),
          ("StatusCallbackEvent", "initiated"),
          ("StatusCallbackEvent", "ringing"),
          ("StatusCallbackEvent", "answered"),
          ("StatusCallbackEvent", "completed"),
        ],
      )
      .await
  }

  /// Whether `signature` is Twilio's for a request to `url` with `params`.
  #[must_use]
  pub fn verifies(&self, url: &str, params: &[(String, String)], signature: &str) -> bool {
    let Ok(given) = STANDARD.decode(signature.trim()) else {
      return false;
    };
    mac(&self.token, url, params).verify_slice(&given).is_ok()
  }
}

fn mac(token: &str, url: &str, params: &[(String, String)]) -> Hmac<Sha1> {
  let mut sorted: Vec<&(String, String)> = params.iter().collect();
  sorted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
  let mut mac =
    <Hmac<Sha1> as KeyInit>::new_from_slice(token.as_bytes()).unwrap_or_else(|_| unreachable!("HMAC takes any key"));
  mac.update(url.as_bytes());
  for (name, value) in sorted {
    mac.update(name.as_bytes());
    mac.update(value.as_bytes());
  }
  mac
}

/// The `X-Twilio-Signature` Twilio would send for a request to `url` with
/// `params`.
#[must_use]
pub fn signature(token: &str, url: &str, params: &[(String, String)]) -> String {
  STANDARD.encode(mac(token, url, params).finalize().into_bytes())
}

/// A phone number in E.164: `+`, the country code and the number, spaces,
/// dots, dashes and brackets dropped.
#[must_use]
pub fn normalize(given: &str) -> Option<String> {
  let trimmed = given.trim();
  let digits: String = trimmed
    .strip_prefix('+')?
    .chars()
    .filter(|c| !matches!(c, ' ' | '-' | '.' | '(' | ')'))
    .collect();
  let valid =
    (7..=15).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit()) && !digits.starts_with('0');
  valid.then(|| format!("+{digits}"))
}

/// What a reply asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
  Stop,
  Start,
  Help,
  /// Acknowledge the page with this code, or the latest when none.
  Acknowledge(Option<String>),
  Other,
}

/// Reads a texted reply. `opt_out` is Twilio's `OptOutType`, which it sends
/// when it matched an opt-out keyword itself.
#[must_use]
pub fn reply(body: &str, opt_out: Option<&str>) -> Reply {
  match opt_out.map(str::to_ascii_uppercase).as_deref() {
    Some("STOP") => return Reply::Stop,
    Some("START") => return Reply::Start,
    Some("HELP") => return Reply::Help,
    _ => {},
  }
  let words: Vec<String> = body
    .split(|c: char| !c.is_ascii_alphanumeric())
    .filter(|word| !word.is_empty())
    .map(str::to_ascii_uppercase)
    .collect();
  if words.len() == 1 && STOP_WORDS.contains(&words[0].as_str()) {
    return Reply::Stop;
  }
  if words.len() == 1 && START_WORDS.contains(&words[0].as_str()) {
    return Reply::Start;
  }
  if words.len() == 1 && matches!(words[0].as_str(), "HELP" | "INFO") {
    return Reply::Help;
  }
  if let Some(code) = words
    .iter()
    .find(|word| word.len() == 4 && word.chars().all(|c| c.is_ascii_digit()))
  {
    return Reply::Acknowledge(Some(code.clone()));
  }
  if words.len() == 1 && matches!(words[0].as_str(), "ACK" | "OK" | "YES" | "1") {
    return Reply::Acknowledge(None);
  }
  Reply::Other
}

/// `text` safe inside a `TwiML` element or attribute.
#[must_use]
pub fn xml(text: &str) -> String {
  text
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
    .replace('\'', "&apos;")
}

/// A `TwiML` response saying `said`, in a `<Gather>` taking one key that
/// posts to `action`; said twice when no key is pressed.
#[must_use]
pub fn gather(said: &str, action: &str) -> String {
  let said = xml(said);
  let action = xml(action);
  format!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response>\
     <Gather input=\"dtmf\" numDigits=\"1\" timeout=\"8\" action=\"{action}\" method=\"POST\"><Say>{said}</Say></Gather>\
     <Gather input=\"dtmf\" numDigits=\"1\" timeout=\"8\" action=\"{action}\" method=\"POST\"><Say>{said}</Say></Gather>\
     <Say>Goodbye.</Say></Response>"
  )
}

/// A `TwiML` response saying `said` and hanging up.
#[must_use]
pub fn say(said: &str) -> String {
  format!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Say>{}</Say></Response>",
    xml(said)
  )
}

/// A `TwiML` response texting `message` back, or nothing.
#[must_use]
pub fn message(message: Option<&str>) -> String {
  match message {
    Some(text) => format!(
      "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Message>{}</Message></Response>",
      xml(text)
    ),
    None => "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response></Response>".to_owned(),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn signs_as_twilios_documentation_shows() {
    // The worked example in Twilio's "Security" page, given out of order.
    let params: Vec<(String, String)> = [
      ("To", "+18005551212"),
      ("CallSid", "CA1234567890ABCDE"),
      ("Caller", "+14158675310"),
      ("Digits", "1234"),
      ("From", "+14158675310"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    let url = "https://example.com/myapp.php?foo=1&bar=2";
    assert_eq!(signature("12345", url, &params), "L/OH5YylLD5NRKLltdqwSvS0BnU=");
    let http = reqwest::Client::new();
    let twilio = Twilio::from_config(
      http,
      &TwilioConfig {
        account_sid: Some("AC0".to_owned()),
        auth_token: Some("12345".to_owned()),
        from_number: Some("+15550001111".to_owned()),
        api_base: None,
      },
    )
    .unwrap();
    assert!(twilio.verifies(url, &params, "L/OH5YylLD5NRKLltdqwSvS0BnU="));
    assert!(!twilio.verifies(url, &params[1..], "L/OH5YylLD5NRKLltdqwSvS0BnU="));
    assert!(!twilio.verifies("https://example.com/myapp.php", &params, "L/OH5YylLD5NRKLltdqwSvS0BnU="));
  }

  #[test]
  fn numbers_are_e164() {
    assert_eq!(normalize("+1 (555) 123-4567").as_deref(), Some("+15551234567"));
    assert_eq!(normalize("+44 20 7946 0958").as_deref(), Some("+442079460958"));
    assert_eq!(normalize("555 123 4567"), None);
    assert_eq!(normalize("+0123456789"), None);
    assert_eq!(normalize("+12"), None);
    assert_eq!(normalize("+1555abc4567"), None);
  }

  #[test]
  fn replies_say_what_they_ask() {
    assert_eq!(reply("4821", None), Reply::Acknowledge(Some("4821".to_owned())));
    assert_eq!(
      reply("ack 4821 thanks", None),
      Reply::Acknowledge(Some("4821".to_owned()))
    );
    assert_eq!(reply(" ack ", None), Reply::Acknowledge(None));
    assert_eq!(reply("stop", None), Reply::Stop);
    assert_eq!(reply("anything", Some("STOP")), Reply::Stop);
    assert_eq!(reply("Unstop", None), Reply::Start);
    assert_eq!(reply("help", None), Reply::Help);
    assert_eq!(reply("who is this", None), Reply::Other);
  }

  #[test]
  fn twiml_escapes_what_it_says() {
    let twiml = gather("A & B <down>", "https://example.com/a?b=1&c=2");
    assert!(twiml.contains("A &amp; B &lt;down&gt;"), "{twiml}");
    assert!(
      twiml.contains("action=\"https://example.com/a?b=1&amp;c=2\""),
      "{twiml}"
    );
  }
}
