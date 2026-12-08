//! DNS checks: one query, answered by the runner's own resolver or a named
//! server, judged on the records that came back. A name with no records of
//! the type is an empty answer to judge, not an error.

use std::time::{Duration, Instant};

use ferricheck_core::detail::{DnsAnswer, DnsRecord, FailureKind, Verdict};
use ferricheck_core::protocol::{RunDetail, Timings};
use ferricheck_core::{DnsConfig, RecordType, Source};
use hickory_resolver::config::{NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::proto::rr::RecordType as Wire;
use hickory_resolver::{Resolver, TokioResolver};

use crate::exec::http::elapsed_ms;
use crate::exec::{Context, Outcome};
use crate::secrets::Secrets;

const fn wire(record: RecordType) -> Wire {
  match record {
    RecordType::A => Wire::A,
    RecordType::Aaaa => Wire::AAAA,
    RecordType::Cname => Wire::CNAME,
    RecordType::Mx => Wire::MX,
    RecordType::Txt => Wire::TXT,
    RecordType::Ns => Wire::NS,
    RecordType::Caa => Wire::CAA,
    RecordType::Soa => Wire::SOA,
    RecordType::Srv => Wire::SRV,
  }
}

fn resolver(config: &DnsConfig, ctx: &Context) -> Result<(TokioResolver, Option<String>), String> {
  let Some(server) = &config.nameserver else {
    let resolver = TokioResolver::builder_tokio()
      .and_then(hickory_resolver::ResolverBuilder::build)
      .map_err(|e| format!("Could not read the runner's resolver settings: {e}"))?;
    return Ok((resolver, None));
  };
  let address =
    ferricheck_core::net::nameserver(server).ok_or_else(|| format!("{server} is not a nameserver address"))?;
  if !ctx.policy.allows(address.ip()) {
    return Err(format!("{address} is an address this runner may not reach"));
  }
  let mut nameserver = NameServerConfig::udp_and_tcp(address.ip());
  for connection in &mut nameserver.connections {
    connection.port = address.port();
  }
  let resolver = Resolver::builder_with_config(
    ResolverConfig::from_parts(None, Vec::new(), vec![nameserver]),
    TokioRuntimeProvider::default(),
  )
  .build()
  .map_err(|e| format!("Could not set up the resolver: {e}"))?;
  Ok((resolver, Some(address.to_string())))
}

pub async fn run(config: &DnsConfig, secrets: &Secrets, timeout: Duration, ctx: &Context) -> Outcome {
  let name = secrets.render(&config.name);
  let started = Instant::now();
  let (resolver, nameserver) = match resolver(config, ctx) {
    Ok(found) => found,
    Err(message) => return failed(elapsed_ms(started), FailureKind::Runner, message),
  };
  // A trailing dot makes the name absolute, so the search list never applies.
  let query = format!("{}.", name.trim_end_matches('.'));
  let looked_up = tokio::time::timeout(timeout, resolver.lookup(query, wire(config.record_type))).await;
  let total = elapsed_ms(started);
  let records = match looked_up {
    Ok(Ok(lookup)) => lookup
      .answers()
      .iter()
      .filter(|record| record.record_type() == wire(config.record_type))
      .map(|record| DnsRecord {
        record_type: record.record_type().to_string(),
        value: record.data.to_string(),
        ttl: record.ttl,
      })
      .collect(),
    Ok(Err(error)) if error.is_no_records_found() => Vec::new(),
    Ok(Err(error)) => {
      return failed(
        total,
        FailureKind::Dns,
        secrets.redact(&format!("DNS lookup failed for {name}: {error}")),
      );
    },
    Err(_) => {
      return failed(
        total,
        FailureKind::Timeout,
        format!("No answer for {name} within {} ms", timeout.as_millis()),
      );
    },
  };
  let values = records.iter().map(|r| r.value.as_str()).collect::<Vec<_>>().join("\n");
  let assertions: Vec<_> = secrets
    .render_assertions(&config.assertions)
    .iter()
    .map(|assertion| {
      assertion.evaluate_with(|source, _| match source {
        Source::Records => Some(values.clone()),
        Source::RecordCount => Some(records.len().to_string()),
        Source::ResponseTime => Some(total.to_string()),
        _ => None,
      })
    })
    .map(|result| secrets.reported(result))
    .collect();
  let error = assertions.iter().find(|a| !a.passed).map(|a| {
    let got = match a.actual.as_deref() {
      Some("") | None => "no records".to_owned(),
      Some(value) => value.replace('\n', ", "),
    };
    format!("Expected {}, got {got}", a.assertion)
  });
  let detail = RunDetail {
    assertions,
    timings: Some(Timings {
      dns: Some(total),
      connect: None,
      tls: None,
      first_byte: None,
      download: None,
      total,
    }),
    dns: Some(DnsAnswer { nameserver, records }),
    ..RunDetail::default()
  };
  match error {
    Some(error) => Outcome::failed(total, secrets.redact(&error), detail),
    None => Outcome::passed(total, detail),
  }
}

fn failed(total: u32, kind: FailureKind, message: String) -> Outcome {
  let detail = RunDetail {
    verdict: Some(Verdict {
      kind,
      summary: message.clone(),
      step_id: None,
      action_id: None,
      request_id: None,
      expected: None,
      received: None,
      line: None,
      observed: None,
    }),
    ..RunDetail::default()
  };
  Outcome::failed(total, message, detail)
}
