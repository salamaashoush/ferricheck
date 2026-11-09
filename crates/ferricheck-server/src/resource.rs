//! What an OAuth access token is for (RFC 8707): the HTTP API, or the MCP
//! endpoint. An MCP client may connect to `/mcp`, which reaches every
//! organization its grant names, or to `/mcp/{org}` or
//! `/mcp/{org}/{project}`, each its own resource with its own tokens, which
//! reach that organization, or that project, alone.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resource {
  Mcp(McpScope),
  Api,
}

/// How far an MCP endpoint reaches: everything its grant names, one
/// organization, or one project of it. Slugs as the URL names them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpScope {
  pub org: Option<String>,
  pub project: Option<String>,
}

impl McpScope {
  /// The scope a path below `/mcp` names: empty, `/{org}` or
  /// `/{org}/{project}`, each segment shaped as a slug.
  #[must_use]
  pub fn from_path(path: &str) -> Option<Self> {
    let mut segments = path.trim_matches('/').split('/').filter(|segment| !segment.is_empty());
    let org = segments.next();
    let project = segments.next();
    if segments.next().is_some() || !org.is_none_or(slug_shaped) || !project.is_none_or(slug_shaped) {
      return None;
    }
    Some(Self {
      org: org.map(str::to_owned),
      project: project.map(str::to_owned),
    })
  }

  /// `/{org}/{project}`, as much of it as the scope names.
  #[must_use]
  pub fn path(&self) -> String {
    let mut path = String::new();
    for segment in [&self.org, &self.project].into_iter().flatten() {
      path.push('/');
      path.push_str(segment);
    }
    path
  }
}

impl Resource {
  /// The identifier tokens for it carry as their audience, under the
  /// server's public URL (`issuer`).
  #[must_use]
  pub fn identifier(&self, issuer: &str) -> String {
    match self {
      Self::Mcp(scope) => format!("{issuer}/mcp{}", scope.path()),
      Self::Api => format!("{issuer}/api"),
    }
  }

  /// The resource `given` names on the server at `issuer`, comparing as RFC
  /// 3986 allows: the case of the scheme and host, and a trailing slash, do
  /// not matter.
  #[must_use]
  pub fn parse(issuer: &str, given: &str) -> Option<Self> {
    let given = canonical(given)?;
    if Some(&given) == canonical(&Self::Api.identifier(issuer)).as_ref() {
      return Some(Self::Api);
    }
    let mcp = canonical(&Self::Mcp(McpScope::default()).identifier(issuer))?;
    let rest = given.strip_prefix(&mcp)?;
    if !(rest.is_empty() || rest.starts_with('/')) {
      return None;
    }
    McpScope::from_path(rest).map(Self::Mcp)
  }

  #[must_use]
  pub const fn is_mcp(&self) -> bool {
    matches!(self, Self::Mcp(_))
  }
}

fn canonical(text: &str) -> Option<String> {
  let url = url::Url::parse(text).ok()?;
  if url.query().is_some() || url.fragment().is_some() {
    return None;
  }
  let mut text = url.to_string();
  if text.ends_with('/') {
    text.pop();
  }
  Some(text)
}

/// A slug's shape, which every organization's and project's slug has.
fn slug_shaped(text: &str) -> bool {
  (1..=63).contains(&text.len())
    && text
      .bytes()
      .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
mod tests {
  use super::*;

  const ISSUER: &str = "https://ferricheck.example.com";

  #[test]
  fn resources_compare_as_rfc_3986_allows() {
    let mcp = |org: Option<&str>, project: Option<&str>| {
      Some(Resource::Mcp(McpScope {
        org: org.map(str::to_owned),
        project: project.map(str::to_owned),
      }))
    };
    assert_eq!(
      Resource::parse(ISSUER, "https://ferricheck.example.com/mcp"),
      mcp(None, None)
    );
    assert_eq!(
      Resource::parse(ISSUER, "HTTPS://Ferricheck.Example.com/mcp/"),
      mcp(None, None)
    );
    assert_eq!(
      Resource::parse(ISSUER, "https://ferricheck.example.com/mcp/acme"),
      mcp(Some("acme"), None)
    );
    assert_eq!(
      Resource::parse(ISSUER, "https://ferricheck.example.com/mcp/acme/storefront/"),
      mcp(Some("acme"), Some("storefront"))
    );
    assert_eq!(
      Resource::parse(ISSUER, "https://ferricheck.example.com/api"),
      Some(Resource::Api)
    );
    for refused in [
      "https://ferricheck.example.com/",
      "https://other.example.com/mcp",
      "https://ferricheck.example.com/mcp#x",
      "https://ferricheck.example.com/mcp?org=acme",
      "https://ferricheck.example.com/mcpx",
      "https://ferricheck.example.com/mcp/Acme",
      "https://ferricheck.example.com/mcp/acme/storefront/checks",
      "https://ferricheck.example.com/api/acme",
      "ferricheck.example.com/mcp",
    ] {
      assert_eq!(Resource::parse(ISSUER, refused), None, "{refused}");
    }
  }

  #[test]
  fn an_identifier_names_the_scope() {
    let scoped = Resource::Mcp(McpScope {
      org: Some("acme".to_owned()),
      project: Some("storefront".to_owned()),
    });
    assert_eq!(
      scoped.identifier(ISSUER),
      "https://ferricheck.example.com/mcp/acme/storefront"
    );
    assert_eq!(Resource::parse(ISSUER, &scoped.identifier(ISSUER)), Some(scoped));
    assert_eq!(
      Resource::Mcp(McpScope::default()).identifier(ISSUER),
      "https://ferricheck.example.com/mcp"
    );
  }
}
