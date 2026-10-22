//! Logging, and with the `otel` feature the process's own traces sent to an
//! OTLP collector. The exporter reads the standard variables
//! (`OTEL_EXPORTER_OTLP_ENDPOINT` or `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`,
//! `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_SERVICE_NAME`,
//! `OTEL_RESOURCE_ATTRIBUTES`); without an endpoint nothing is exported.

use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// Flushes spans not yet exported when dropped at exit.
pub struct Telemetry {
  #[cfg(feature = "otel")]
  provider: Option<opentelemetry_sdk::trace::SdkTracerProvider>,
}

impl Drop for Telemetry {
  fn drop(&mut self) {
    #[cfg(feature = "otel")]
    if let Some(provider) = self.provider.take()
      && let Err(error) = provider.shutdown()
    {
      eprintln!("flushing traces failed: {error}");
    }
  }
}

/// `to_stderr` keeps stdout for a command's result document alone.
pub fn init(json: bool, to_stderr: bool) -> Telemetry {
  let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=info"));
  let layer = tracing_subscriber::fmt::layer;
  let fmt = match (json, to_stderr) {
    (true, true) => layer().json().with_writer(std::io::stderr).boxed(),
    (true, false) => layer().json().boxed(),
    (false, true) => layer().with_writer(std::io::stderr).boxed(),
    (false, false) => layer().boxed(),
  };
  let registry = tracing_subscriber::registry().with(fmt).with(filter);
  #[cfg(feature = "otel")]
  {
    let (layer, provider) = match otel::provider() {
      Ok(Some(provider)) => {
        use opentelemetry::trace::TracerProvider as _;
        let tracer = provider.tracer("ferricheck");
        (Some(tracing_opentelemetry::layer().with_tracer(tracer)), Some(provider))
      },
      Ok(None) => (None, None),
      Err(error) => {
        eprintln!("not exporting traces: {error:#}");
        (None, None)
      },
    };
    registry.with(layer).init();
    Telemetry { provider }
  }
  #[cfg(not(feature = "otel"))]
  {
    registry.init();
    Telemetry {}
  }
}

#[cfg(feature = "otel")]
mod otel {
  use opentelemetry_otlp::WithExportConfig as _;
  use opentelemetry_sdk::Resource;
  use opentelemetry_sdk::trace::SdkTracerProvider;

  /// A provider exporting over OTLP/HTTP, when an endpoint is configured.
  pub fn provider() -> anyhow::Result<Option<SdkTracerProvider>> {
    let configured = ["OTEL_EXPORTER_OTLP_ENDPOINT", "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT"]
      .iter()
      .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    if !configured {
      return Ok(None);
    }
    let exporter = opentelemetry_otlp::SpanExporter::builder()
      .with_http()
      .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
      .build()?;
    let mut resource = Resource::builder();
    if std::env::var_os("OTEL_SERVICE_NAME").is_none() {
      resource = resource.with_service_name("ferricheck");
    }
    Ok(Some(
      SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(resource.build())
        .build(),
    ))
  }
}
