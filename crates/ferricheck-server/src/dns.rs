//! DNS lookups for proving control of a domain: the configured nameserver
//! or the system's. A query reaches only the resolver, never the domain's
//! own hosts, so it needs none of the egress client's address checks.

use hickory_resolver::config::{NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::proto::rr::{RData, RecordType};
use hickory_resolver::{Resolver, TokioResolver};

use crate::state::AppState;

fn resolver(state: &AppState) -> Result<TokioResolver, String> {
  match &state.config.dns_resolver {
    None => TokioResolver::builder_tokio()
      .and_then(hickory_resolver::ResolverBuilder::build)
      .map_err(|e| e.to_string()),
    Some(server) => {
      let address =
        ferricheck_core::net::nameserver(server).ok_or_else(|| format!("{server} is not a nameserver address"))?;
      let mut nameserver = NameServerConfig::udp_and_tcp(address.ip());
      for connection in &mut nameserver.connections {
        connection.port = address.port();
      }
      Resolver::builder_with_config(
        ResolverConfig::from_parts(None, Vec::new(), vec![nameserver]),
        TokioRuntimeProvider::default(),
      )
      .build()
      .map_err(|e| e.to_string())
    },
  }
}

/// The records of `kind` at `name`; none when the name has none.
pub async fn records(state: &AppState, name: &str, kind: RecordType) -> Result<Vec<RData>, String> {
  let resolver = resolver(state)?;
  let query = format!("{}.", name.trim_end_matches('.'));
  match tokio::time::timeout(std::time::Duration::from_secs(10), resolver.lookup(query, kind)).await {
    Ok(Ok(lookup)) => Ok(lookup.answers().iter().map(|record| record.data.clone()).collect()),
    Ok(Err(error)) if error.is_no_records_found() => Ok(Vec::new()),
    Ok(Err(error)) => Err(error.to_string()),
    Err(_) => Err("no answer within 10 seconds".to_owned()),
  }
}
