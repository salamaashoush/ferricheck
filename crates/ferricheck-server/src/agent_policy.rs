//! What an organization lets connected agents do. Admins decide whether
//! agents may connect at all, the most scope one may hold, and which
//! clients may connect. The policy is read again at every use of a token,
//! the way a person's role is, so a change takes effect on the next
//! request: turning agents off stops every grant, a lower cap narrows them
//! and a client taken off the list stops working. Grants are kept, so
//! turning a policy back reopens them.

use serde::{Deserialize, Serialize};
use sqlx::Postgres;
use uuid::Uuid;

use crate::oauth_client;
use crate::scopes::{Scope, Scopes};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentPolicy {
  /// Whether agents may connect at all.
  pub allowed: bool,
  /// The most scope an agent may hold; `null` leaves it to each person's
  /// role.
  pub scopes: Option<Vec<Scope>>,
  /// The only clients that may connect; `null` for any.
  pub clients: Option<AgentClients>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentClients {
  /// Hosts serving Client ID Metadata Documents, such as `claude.ai`: any
  /// client whose `client_id` is a document there.
  pub hosts: Vec<String>,
  /// Client ids: a registered client's, or the ferricheck CLI's.
  pub ids: Vec<String>,
}

impl Default for AgentPolicy {
  fn default() -> Self {
    Self {
      allowed: true,
      scopes: None,
      clients: None,
    }
  }
}

impl AgentPolicy {
  /// The policy as the organization's columns hold it.
  #[must_use]
  pub fn from_columns(
    allowed: bool,
    scopes: Option<&[String]>,
    limited: bool,
    hosts: Vec<String>,
    ids: Vec<String>,
  ) -> Self {
    Self {
      allowed,
      scopes: scopes.map(|names| names.iter().filter_map(|name| name.parse().ok()).collect()),
      clients: limited.then_some(AgentClients { hosts, ids }),
    }
  }

  /// What an agent may hold at most, implications included.
  #[must_use]
  pub fn cap(&self) -> Scopes {
    self.scopes.as_deref().map_or(Scopes::EVERYTHING, Scopes::of)
  }

  /// Why the policy keeps `client_id` out of the organization named `org`,
  /// if it does.
  #[must_use]
  pub fn refusal(&self, org: &str, client_id: &str, client_name: &str) -> Option<String> {
    if !self.allowed {
      return Some(format!("{org} has turned off connected agents"));
    }
    let clients = self.clients.as_ref()?;
    let listed = match document_host(client_id) {
      Some(host) => clients.hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(&host)),
      None => clients.ids.iter().any(|allowed| allowed == client_id),
    };
    (!listed).then(|| format!("{org} does not allow {client_name} to connect"))
  }
}

/// The host serving a Client ID Metadata Document, for a `client_id` that
/// names one.
#[must_use]
pub fn document_host(client_id: &str) -> Option<String> {
  oauth_client::is_document(client_id)
    .then(|| url::Url::parse(client_id).ok()?.host_str().map(str::to_ascii_lowercase))
    .flatten()
}

/// The policy of an organization.
pub async fn load<'e, E>(executor: E, org: Uuid) -> sqlx::Result<AgentPolicy>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let row = sqlx::query!(
    "SELECT agents_allowed, agent_scopes, agent_clients_limited, agent_client_hosts, agent_client_ids
     FROM organizations WHERE id = $1",
    org
  )
  .fetch_one(executor)
  .await?;
  Ok(AgentPolicy::from_columns(
    row.agents_allowed,
    row.agent_scopes.as_deref(),
    row.agent_clients_limited,
    row.agent_client_hosts,
    row.agent_client_ids,
  ))
}

/// Why the policies of a grant's organizations refuse it now, when every
/// one of them does, for the token endpoint, the MCP endpoint's challenge
/// and the event stream. A grant one organization still lets in stands;
/// each request is held to the policy of the organization it names.
pub async fn grant_refusal<'e, E>(executor: E, grant: Uuid) -> sqlx::Result<Option<String>>
where
  E: sqlx::Executor<'e, Database = Postgres>,
{
  let rows = sqlx::query!(
    "SELECT g.client_id, g.client_name, o.name, o.agents_allowed, o.agent_scopes, o.agent_clients_limited,
            o.agent_client_hosts, o.agent_client_ids
     FROM oauth_grants g JOIN oauth_grant_orgs go ON go.grant_id = g.id
     JOIN organizations o ON o.id = go.org_id AND o.deletion_requested_at IS NULL
     WHERE g.id = $1 ORDER BY o.name",
    grant
  )
  .fetch_all(executor)
  .await?;
  if rows.is_empty() {
    return Ok(Some(
      "the grant names no organization any more; connect again".to_owned(),
    ));
  }
  let mut refusals = Vec::with_capacity(rows.len());
  for row in rows {
    let refusal = AgentPolicy::from_columns(
      row.agents_allowed,
      row.agent_scopes.as_deref(),
      row.agent_clients_limited,
      row.agent_client_hosts,
      row.agent_client_ids,
    )
    .refusal(&row.name, &row.client_id, &row.client_name);
    match refusal {
      Some(reason) => refusals.push(reason),
      None => return Ok(None),
    }
  }
  Ok(Some(refusals.join("; ")))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn clients_are_matched_by_document_host_or_by_id() {
    let policy = AgentPolicy {
      allowed: true,
      scopes: None,
      clients: Some(AgentClients {
        hosts: vec!["Claude.ai".to_owned()],
        ids: vec!["fcoc_one".to_owned()],
      }),
    };
    assert_eq!(
      policy.refusal("Acme", "https://claude.ai/oauth/client.json", "Claude"),
      None
    );
    assert_eq!(policy.refusal("Acme", "fcoc_one", "Cursor"), None);
    assert!(policy.refusal("Acme", "fcoc_two", "Cursor").is_some());
    assert!(
      policy
        .refusal("Acme", "https://evil.example.com/claude.ai", "Claude")
        .is_some()
    );
    let off = AgentPolicy {
      allowed: false,
      ..AgentPolicy::default()
    };
    assert_eq!(
      off.refusal("Acme", "fcoc_one", "Cursor").as_deref(),
      Some("Acme has turned off connected agents")
    );
  }

  #[test]
  fn the_cap_is_everything_until_set() {
    assert_eq!(AgentPolicy::default().cap(), Scopes::EVERYTHING);
    let capped = AgentPolicy {
      scopes: Some(vec![Scope::ChecksWrite]),
      ..AgentPolicy::default()
    };
    assert!(capped.cap().allows(Scope::ChecksRead));
    assert!(!capped.cap().allows(Scope::RunsTrigger));
  }
}
