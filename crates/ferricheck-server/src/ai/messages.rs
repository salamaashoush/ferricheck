//! The Anthropic Messages API over HTTP, typed. Anthropic publishes no Rust
//! SDK, so this does what theirs do: typed requests and replies, errors
//! classified by status and type, bounded retries that honour
//! `retry-after`, a timeout sized to the reply, and the request id of a
//! failed call kept for its log line.

use std::borrow::Cow;
use std::time::Duration;

use rand::RngExt as _;
use serde::{Deserialize, Serialize};

pub const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// Retries after the first attempt, as the official SDKs default to.
const MAX_RETRIES: u32 = 2;
/// A `retry-after` longer than this is not waited out: the caller is told
/// the model is busy instead.
const LONGEST_WAIT: Duration = Duration::from_mins(1);
/// Maximum AI response body size (16 MiB) so malicious or broken tenant
/// endpoints cannot OOM the server.
pub const MAX_AI_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Single-attempt connectivity probe timeout for `POST /ai-provider/test`.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Which wire protocol a [`Client`] speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = AiProvider)]
pub enum Provider {
  Anthropic,
  OpenAi,
  Bedrock,
}

impl Provider {
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Anthropic => "anthropic",
      Self::OpenAi => "openai",
      Self::Bedrock => "bedrock",
    }
  }

  #[must_use]
  pub fn parse(raw: &str) -> Option<Self> {
    match raw {
      "anthropic" => Some(Self::Anthropic),
      "openai" => Some(Self::OpenAi),
      "bedrock" => Some(Self::Bedrock),
      _ => None,
    }
  }
}

/// Outbound HTTP transport for an AI provider [`Client`].
///
/// Server-level / official provider endpoints may use [`Transport::Direct`];
/// any customer-supplied custom `base_url` MUST use [`Transport::Egress`] so
/// private networks and cloud metadata endpoints are blocked at DNS resolution
/// and request time.
#[derive(Clone)]
pub enum Transport {
  Direct(reqwest::Client),
  Egress(crate::egress::Egress),
}

#[derive(Clone)]
pub struct Client {
  transport: Transport,
  provider: Provider,
  url: String,
  key: Option<String>,
  bedrock: Option<super::bedrock::BedrockConfig>,
}

impl std::fmt::Debug for Client {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Client({:?}, {})", self.provider, self.url)
  }
}

#[derive(Debug, Serialize)]
pub struct Request<'a> {
  pub model: &'a str,
  pub max_tokens: u32,
  pub system: Vec<Content<'a>>,
  pub messages: Vec<Turn<'a>>,
  pub output_config: OutputConfig,
  /// Caches the prompt up to its last block, moving forward as a
  /// conversation grows.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub cache_control: Option<CacheControl>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub fallbacks: Option<Fallbacks>,
}

#[derive(Debug, Serialize)]
pub struct Turn<'a> {
  pub role: Role,
  pub content: Vec<Content<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
  User,
  Assistant,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content<'a> {
  Text {
    text: Cow<'a, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
  },
  Image {
    source: ImageSource,
  },
  ToolUse {
    id: Cow<'a, str>,
    name: Cow<'a, str>,
    input: serde_json::Value,
  },
  ToolResult {
    tool_use_id: Cow<'a, str>,
    content: Cow<'a, str>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_error: bool,
  },
}

impl<'a> Content<'a> {
  pub fn text(text: impl Into<Cow<'a, str>>) -> Self {
    Self::Text {
      text: text.into(),
      cache_control: None,
    }
  }

  /// Text that ends a prefix worth caching.
  pub fn cached(text: impl Into<Cow<'a, str>>) -> Self {
    Self::Text {
      text: text.into(),
      cache_control: Some(CacheControl::Ephemeral),
    }
  }

  #[must_use]
  pub fn jpeg(bytes: &[u8]) -> Self {
    use base64::Engine as _;
    Self::Image {
      source: ImageSource::Base64 {
        media_type: "image/jpeg",
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
      },
    }
  }
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
  Base64 { media_type: &'static str, data: String },
}

/// The five-minute cache: a draft's repair rounds and a burst of
/// diagnoses come well inside it.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CacheControl {
  Ephemeral,
}

#[derive(Debug, Serialize)]
pub struct OutputConfig {
  pub effort: Effort,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub format: Option<Format>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
  Low,
  Medium,
  High,
  Xhigh,
  Max,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Format {
  JsonSchema { schema: serde_json::Value },
}

/// Server-side fallback on a refusal: Anthropic's routing by refusal
/// category, so no model list is kept here.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fallbacks {
  Default,
}

#[derive(Debug, Deserialize)]
pub struct Message {
  pub id: String,
  /// The model that produced the reply, a fallback's when one answered.
  pub model: String,
  pub content: Vec<Block>,
  pub stop_reason: Option<StopReason>,
  #[serde(default)]
  pub stop_details: Option<StopDetails>,
  pub usage: Usage,
  #[serde(skip)]
  pub request_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
  Text {
    text: String,
  },
  /// Empty under the default `display`; never part of the answer.
  Thinking {
    #[serde(default)]
    thinking: String,
  },
  ToolUse {
    id: String,
    name: String,
    input: serde_json::Value,
  },
  /// Where a refusal handed the reply to a fallback model.
  Fallback {
    from: ModelRef,
    to: ModelRef,
  },
  #[serde(other)]
  Other,
}

#[derive(Debug, Deserialize)]
pub struct ModelRef {
  pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub enum StopReason {
  EndTurn,
  MaxTokens,
  Refusal,
  PauseTurn,
  /// `tool_use`, `stop_sequence` (neither is asked for here) or one this
  /// client does not know.
  Other(String),
}

impl From<String> for StopReason {
  fn from(reason: String) -> Self {
    match reason.as_str() {
      "end_turn" => Self::EndTurn,
      "max_tokens" => Self::MaxTokens,
      "refusal" => Self::Refusal,
      "pause_turn" => Self::PauseTurn,
      _ => Self::Other(reason),
    }
  }
}

impl StopReason {
  #[must_use]
  pub fn as_str(&self) -> &str {
    match self {
      Self::EndTurn => "end_turn",
      Self::MaxTokens => "max_tokens",
      Self::Refusal => "refusal",
      Self::PauseTurn => "pause_turn",
      Self::Other(reason) => reason,
    }
  }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StopDetails {
  #[serde(default)]
  pub category: Option<String>,
  #[serde(default)]
  pub explanation: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Usage {
  pub input_tokens: u64,
  pub output_tokens: u64,
  #[serde(default)]
  pub cache_creation_input_tokens: Option<u64>,
  #[serde(default)]
  pub cache_read_input_tokens: Option<u64>,
  /// One per model that ran, when a fallback was asked for: the top-level
  /// counts are only the last one's.
  #[serde(default)]
  pub iterations: Option<Vec<Iteration>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Iteration {
  /// Null for the model the request named.
  #[serde(default)]
  pub model: Option<String>,
  pub input_tokens: u64,
  pub output_tokens: u64,
  #[serde(default)]
  pub cache_creation_input_tokens: Option<u64>,
  #[serde(default)]
  pub cache_read_input_tokens: Option<u64>,
}

/// What one model's attempt at a reply read and wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
  /// Read at the full price: what the cache did not cover.
  pub input: u64,
  pub output: u64,
  pub cache_write: u64,
  pub cache_read: u64,
}

/// Why a reply that arrived is not an answer.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Stopped {
  #[error("the model's reply ran past its {0}-token limit and was cut off")]
  Truncated(u32),
  #[error("the model declined to answer{}", refusal_detail(.0))]
  Refused(StopDetails),
  #[error("the model paused before finishing its reply")]
  Paused,
  #[error("the model stopped for a reason this server does not handle ({0})")]
  Unexpected(String),
}

fn refusal_detail(details: &StopDetails) -> String {
  match (&details.category, &details.explanation) {
    (_, Some(explanation)) => format!(": {explanation}"),
    (Some(category), None) => format!(" ({category})"),
    (None, None) => String::new(),
  }
}

impl Message {
  /// The answer's text, once the stop reason says the answer is whole.
  ///
  /// # Errors
  /// When the model stopped for any reason but finishing its turn.
  pub fn text(&self, max_tokens: u32) -> Result<String, Stopped> {
    match &self.stop_reason {
      Some(StopReason::EndTurn) => Ok(
        self
          .content
          .iter()
          .filter_map(|block| match block {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
          })
          .collect(),
      ),
      Some(StopReason::MaxTokens) => Err(Stopped::Truncated(max_tokens)),
      Some(StopReason::Refusal) => Err(Stopped::Refused(self.stop_details.clone().unwrap_or_default())),
      Some(StopReason::PauseTurn) => Err(Stopped::Paused),
      Some(StopReason::Other(reason)) => Err(Stopped::Unexpected(reason.clone())),
      None => Err(Stopped::Unexpected("none given".to_owned())),
    }
  }

  /// Each model's share of the call, which is what is billed: the
  /// declining model's and the fallback's when a refusal fell back.
  /// `requested` is the model the request named.
  #[must_use]
  pub fn attempts(&self, requested: &str) -> Vec<(String, Tokens)> {
    match &self.usage.iterations {
      Some(iterations) if !iterations.is_empty() => iterations
        .iter()
        .map(|it| {
          (
            it.model.clone().unwrap_or_else(|| requested.to_owned()),
            Tokens {
              input: it.input_tokens,
              output: it.output_tokens,
              cache_write: it.cache_creation_input_tokens.unwrap_or(0),
              cache_read: it.cache_read_input_tokens.unwrap_or(0),
            },
          )
        })
        .collect(),
      _ => vec![(
        self.model.clone(),
        Tokens {
          input: self.usage.input_tokens,
          output: self.usage.output_tokens,
          cache_write: self.usage.cache_creation_input_tokens.unwrap_or(0),
          cache_read: self.usage.cache_read_input_tokens.unwrap_or(0),
        },
      )],
    }
  }

  /// The model a refusal handed the reply to, if one did.
  #[must_use]
  pub fn fell_back_to(&self) -> Option<&str> {
    self.content.iter().rev().find_map(|block| match block {
      Block::Fallback { to, .. } => Some(to.model.as_str()),
      _ => None,
    })
  }
}

/// A reply whose content is kept as the API wrote it.
#[derive(Debug, Clone, Deserialize)]
pub struct Raw {
  pub model: String,
  pub content: Vec<serde_json::Value>,
  pub stop_reason: Option<StopReason>,
  #[serde(default)]
  pub stop_details: Option<StopDetails>,
  pub usage: Usage,
  #[serde(skip)]
  pub request_id: Option<String>,
}

impl Raw {
  /// What the reply read and wrote.
  #[must_use]
  pub fn tokens(&self) -> Tokens {
    Tokens {
      input: self.usage.input_tokens,
      output: self.usage.output_tokens,
      cache_write: self.usage.cache_creation_input_tokens.unwrap_or(0),
      cache_read: self.usage.cache_read_input_tokens.unwrap_or(0),
    }
  }
}

/// The API's error types, by `error.type` and failing that by status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
  InvalidRequest,
  Authentication,
  Billing,
  Permission,
  NotFound,
  RequestTooLarge,
  RateLimit,
  Api,
  Overloaded,
  Other,
}

impl ErrorKind {
  pub(super) fn of(status: u16, kind: Option<&str>) -> Self {
    match kind {
      Some("invalid_request_error") => Self::InvalidRequest,
      Some("authentication_error") => Self::Authentication,
      Some("billing_error") => Self::Billing,
      Some("permission_error") => Self::Permission,
      Some("not_found_error") => Self::NotFound,
      Some("request_too_large") => Self::RequestTooLarge,
      Some("rate_limit_error") => Self::RateLimit,
      Some("api_error") => Self::Api,
      Some("overloaded_error") => Self::Overloaded,
      _ => match status {
        400 => Self::InvalidRequest,
        401 => Self::Authentication,
        402 => Self::Billing,
        403 => Self::Permission,
        404 => Self::NotFound,
        413 => Self::RequestTooLarge,
        429 => Self::RateLimit,
        529 => Self::Overloaded,
        500..=599 => Self::Api,
        _ => Self::Other,
      },
    }
  }
}

#[derive(Debug, Clone)]
pub struct StatusError {
  pub status: u16,
  pub kind: ErrorKind,
  pub message: String,
  pub request_id: Option<String>,
  pub retry_after: Option<Duration>,
  /// The API's own `x-should-retry`, which overrides the status.
  pub(super) should_retry: Option<bool>,
}

impl std::fmt::Display for StatusError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let what = match self.kind {
      ErrorKind::InvalidRequest => "the model refused the request as invalid",
      ErrorKind::Authentication => "the model provider refused this server's API key",
      ErrorKind::Billing => "the model provider refused the call for a billing problem on this server's account",
      ErrorKind::Permission => "this server's API key may not use the model",
      ErrorKind::NotFound => "the configured model was not found",
      ErrorKind::RequestTooLarge => "the request was too large for the model",
      ErrorKind::RateLimit => "the model provider is rate limiting this server; try again in a minute",
      ErrorKind::Api => "the model provider had an internal error; try again",
      ErrorKind::Overloaded => "the model is overloaded; try again in a minute",
      ErrorKind::Other => "the model call failed",
    };
    write!(f, "{what} ({}: {})", self.status, self.message)
  }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
  #[error("{0}")]
  Status(StatusError),
  #[error("the model did not answer within {} s", .0.as_secs())]
  Timeout(Duration),
  #[error("could not reach the model: {0}")]
  Connection(String),
  #[error("the model endpoint was refused: {0}")]
  Refused(String),
  #[error("the model's reply could not be read: {message}")]
  Decode {
    message: String,
    request_id: Option<String>,
  },
}

impl Error {
  /// Retried: timeouts, lost connections, and 408, 409, 429 and 5xx (529
  /// included), unless the API said otherwise.
  #[must_use]
  pub fn retryable(&self) -> bool {
    match self {
      Self::Status(error) => error
        .should_retry
        .unwrap_or(matches!(error.status, 408 | 409 | 429 | 500..)),
      Self::Timeout(_) | Self::Connection(_) => true,
      Self::Refused(_) | Self::Decode { .. } => false,
    }
  }

  #[must_use]
  pub fn request_id(&self) -> Option<&str> {
    match self {
      Self::Status(error) => error.request_id.as_deref(),
      Self::Decode { request_id, .. } => request_id.as_deref(),
      Self::Timeout(_) | Self::Connection(_) | Self::Refused(_) => None,
    }
  }

  #[must_use]
  pub const fn kind(&self) -> Option<&ErrorKind> {
    match self {
      Self::Status(error) => Some(&error.kind),
      _ => None,
    }
  }
}

#[derive(Deserialize)]
struct ErrorEnvelope {
  error: ErrorBody,
  #[serde(default)]
  request_id: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
  #[serde(rename = "type")]
  kind: String,
  message: String,
}

struct PreparedRequest {
  headers: Vec<(&'static str, String)>,
  body: Vec<u8>,
}

impl Client {
  #[must_use]
  pub fn new(http: reqwest::Client, base: &url::Url, key: String) -> Self {
    Self::new_with_transport(Transport::Direct(http), base, key)
  }

  #[must_use]
  pub fn new_with_transport(transport: Transport, base: &url::Url, key: String) -> Self {
    Self {
      transport,
      provider: Provider::Anthropic,
      url: format!("{}/v1/messages", base.as_str().trim_end_matches('/')),
      key: Some(key),
      bedrock: None,
    }
  }

  /// Creates a client speaking the `OpenAI` `/chat/completions` protocol
  /// (`OpenAI`, Ollama, vLLM, `OpenRouter`, `LiteLLM`, etc.). `key` may be `None`
  /// for unauthenticated local servers such as Ollama.
  #[must_use]
  pub fn openai(http: reqwest::Client, base: &url::Url, key: Option<String>) -> Self {
    Self::openai_with_transport(Transport::Direct(http), base, key)
  }

  #[must_use]
  pub fn openai_with_transport(transport: Transport, base: &url::Url, key: Option<String>) -> Self {
    Self {
      transport,
      provider: Provider::OpenAi,
      url: super::openai::endpoint(base),
      key: key.filter(|value| !value.trim().is_empty()),
      bedrock: None,
    }
  }

  /// Creates a client speaking the native Amazon Bedrock Converse API
  /// (`POST {base}/model/{url_encoded_model_id}/converse`) with either a
  /// Bedrock Bearer API key or AWS4-HMAC-SHA256 `SigV4` signing.
  #[must_use]
  pub fn bedrock(http: reqwest::Client, base: &url::Url, region: String, auth: super::bedrock::BedrockAuth) -> Self {
    Self::bedrock_with_transport(Transport::Direct(http), base, region, auth)
  }

  #[must_use]
  pub fn bedrock_with_transport(
    transport: Transport,
    base: &url::Url,
    region: String,
    auth: super::bedrock::BedrockAuth,
  ) -> Self {
    Self {
      transport,
      provider: Provider::Bedrock,
      url: base.as_str().trim_end_matches('/').to_owned(),
      key: None,
      bedrock: Some(super::bedrock::BedrockConfig { region, auth }),
    }
  }

  #[must_use]
  pub const fn provider(&self) -> Provider {
    self.provider
  }

  #[must_use]
  pub const fn has_api_key(&self) -> bool {
    self.key.is_some() || self.bedrock.is_some()
  }

  /// Whether this client targets an unauthenticated OpenAI-compatible server
  /// (such as local Ollama) where calls carry zero per-token API fee.
  #[must_use]
  pub const fn is_keyless_local(&self) -> bool {
    matches!(self.provider, Provider::OpenAi) && self.key.is_none()
  }

  /// Whether outbound calls go through SSRF-hardened [`crate::egress::Egress`].
  #[must_use]
  pub const fn uses_egress(&self) -> bool {
    matches!(self.transport, Transport::Egress(_))
  }

  #[must_use]
  pub fn endpoint(&self) -> &str {
    &self.url
  }

  /// Single-attempt connectivity probe (0 retries, [`PROBE_TIMEOUT`]) for
  /// `POST /api/v1/orgs/{org}/ai-provider/test`.
  ///
  /// # Errors
  /// Any transport, SSRF refusal, HTTP status, timeout, or decode error from
  /// the single probe attempt.
  pub async fn probe(&self, model: &str) -> Result<Message, Error> {
    let request = Request {
      model,
      max_tokens: 32,
      system: Vec::new(),
      messages: vec![Turn {
        role: Role::User,
        content: vec![Content::text("Reply with OK.")],
      }],
      output_config: OutputConfig {
        effort: Effort::Low,
        format: None,
      },
      cache_control: None,
      fallbacks: None,
    };
    self.create_once(&request, PROBE_TIMEOUT).await
  }

  async fn create_once(&self, request: &Request<'_>, timeout: Duration) -> Result<Message, Error> {
    match self.provider {
      Provider::Anthropic => {
        let betas: &[&str] = if request.fallbacks.is_some() {
          &[FALLBACK_BETA]
        } else {
          &[]
        };
        let (body, request_id) = self.send_bytes(&self.url, request, timeout, betas).await?;
        let mut message: Message = serde_json::from_slice(&body).map_err(|e| Error::Decode {
          message: e.to_string(),
          request_id: request_id.clone(),
        })?;
        message.request_id = request_id;
        Ok(message)
      },
      Provider::OpenAi => {
        let payload = super::openai::translate_request(request);
        let (body, request_id) = self.send_bytes(&self.url, &payload, timeout, &[]).await?;
        super::openai::parse_message(&body, request.model, request_id)
      },
      Provider::Bedrock => {
        let payload = super::bedrock::translate_request(request);
        let url = super::bedrock::converse_url(&self.url, request.model);
        let (body, request_id) = self.send_bytes(&url, &payload, timeout, &[]).await?;
        super::bedrock::parse_message(&body, request.model, request_id)
      },
    }
  }

  /// Sends `request`, retrying what can be retried with backoff.
  ///
  /// # Errors
  /// The last attempt's error, or the first that cannot be retried.
  pub async fn create(&self, request: &Request<'_>) -> Result<Message, Error> {
    match self.provider {
      Provider::Anthropic => {
        let betas: &[&str] = if request.fallbacks.is_some() {
          &[FALLBACK_BETA]
        } else {
          &[]
        };
        let (body, request_id) = self
          .retrying_bytes(&self.url, request, request.max_tokens, betas)
          .await?;
        let mut message: Message = serde_json::from_slice(&body).map_err(|e| Error::Decode {
          message: e.to_string(),
          request_id: request_id.clone(),
        })?;
        message.request_id = request_id;
        Ok(message)
      },
      Provider::OpenAi => {
        let payload = super::openai::translate_request(request);
        let (body, request_id) = self
          .retrying_bytes(&self.url, &payload, request.max_tokens, &[])
          .await?;
        super::openai::parse_message(&body, request.model, request_id)
      },
      Provider::Bedrock => {
        let payload = super::bedrock::translate_request(request);
        let url = super::bedrock::converse_url(&self.url, request.model);
        let (body, request_id) = self.retrying_bytes(&url, &payload, request.max_tokens, &[]).await?;
        super::bedrock::parse_message(&body, request.model, request_id)
      },
    }
  }

  /// Sends a request built as JSON, whose reply's content is kept as the
  /// API wrote it: an agent's turns go back to the model unchanged,
  /// thinking blocks and their signatures included.
  ///
  /// # Errors
  /// The last attempt's error, or the first that cannot be retried.
  pub async fn create_raw(&self, request: &serde_json::Value, betas: &[&str]) -> Result<Raw, Error> {
    let max_tokens = request["max_tokens"]
      .as_u64()
      .and_then(|n| u32::try_from(n).ok())
      .unwrap_or(16_000);
    match self.provider {
      Provider::Anthropic => {
        let (body, request_id) = self.retrying_bytes(&self.url, request, max_tokens, betas).await?;
        let mut raw: Raw = serde_json::from_slice(&body).map_err(|e| Error::Decode {
          message: e.to_string(),
          request_id: request_id.clone(),
        })?;
        raw.request_id = request_id;
        Ok(raw)
      },
      Provider::OpenAi => {
        let requested_model = request["model"].as_str().unwrap_or_default();
        let payload = super::openai::translate_raw_request(request);
        let (body, request_id) = self.retrying_bytes(&self.url, &payload, max_tokens, &[]).await?;
        super::openai::parse_raw(&body, requested_model, request_id)
      },
      Provider::Bedrock => {
        let requested_model = request["model"].as_str().unwrap_or_default();
        let payload = super::bedrock::translate_raw_request(request);
        let url = super::bedrock::converse_url(&self.url, requested_model);
        let (body, request_id) = self.retrying_bytes(&url, &payload, max_tokens, &[]).await?;
        super::bedrock::parse_raw(&body, requested_model, request_id)
      },
    }
  }

  async fn retrying_bytes<B: Serialize + Sync>(
    &self,
    url: &str,
    request: &B,
    max_tokens: u32,
    betas: &[&str],
  ) -> Result<(bytes::Bytes, Option<String>), Error> {
    let timeout = timeout_for(max_tokens);
    let mut retries = 0;
    loop {
      match self.send_bytes(url, request, timeout, betas).await {
        Err(error) if error.retryable() && retries < MAX_RETRIES => {
          let wait = match &error {
            Error::Status(StatusError {
              retry_after: Some(wait),
              ..
            }) => *wait,
            _ => backoff(retries),
          };
          if wait > LONGEST_WAIT {
            return Err(error);
          }
          tracing::info!(retries, wait_ms = wait.as_millis(), request_id = error.request_id(), %error, "retrying a model call");
          tokio::time::sleep(wait).await;
          retries += 1;
        },
        result => return result,
      }
    }
  }

  fn prepare_request<B: Serialize + Sync>(
    &self,
    url: &str,
    request: &B,
    betas: &[&str],
  ) -> Result<PreparedRequest, Error> {
    let body = serde_json::to_vec(request).map_err(|error| Error::Decode {
      message: error.to_string(),
      request_id: None,
    })?;
    let mut headers = Vec::with_capacity(6);
    headers.push(("content-type", "application/json".to_owned()));
    match self.provider {
      Provider::Anthropic => {
        if let Some(key) = &self.key {
          headers.push(("x-api-key", key.clone()));
        }
        headers.push(("anthropic-version", API_VERSION.to_owned()));
        if !betas.is_empty() {
          headers.push(("anthropic-beta", betas.join(",")));
        }
      },
      Provider::OpenAi => {
        if let Some(key) = &self.key {
          headers.push(("authorization", format!("Bearer {key}")));
        }
      },
      Provider::Bedrock => {
        if let Some(cfg) = &self.bedrock {
          match &cfg.auth {
            super::bedrock::BedrockAuth::Bearer(token) => {
              headers.push(("authorization", format!("Bearer {token}")));
            },
            super::bedrock::BedrockAuth::SigV4 {
              access_key_id,
              secret_access_key,
              session_token,
            } => {
              let parsed_url = url::Url::parse(url)
                .map_err(|error| Error::Connection(format!("invalid Bedrock endpoint URL: {error}")))?;
              let signed_headers = super::bedrock::sign_request(
                &parsed_url,
                &cfg.region,
                access_key_id,
                secret_access_key,
                session_token.as_deref(),
                &body,
              )?;
              headers.extend(signed_headers);
            },
          }
        }
      },
    }
    Ok(PreparedRequest { headers, body })
  }

  async fn dispatch_request(
    &self,
    url: &str,
    prepared: PreparedRequest,
    timeout: Duration,
  ) -> Result<reqwest::Response, Error> {
    match &self.transport {
      Transport::Direct(http) => {
        let mut builder = http.post(url).timeout(timeout).body(prepared.body);
        for (name, value) in prepared.headers {
          builder = builder.header(name, value);
        }
        builder.send().await.map_err(|e| transport(&e, timeout))
      },
      Transport::Egress(egress) => {
        let mut builder = egress.post(url).timeout(timeout).body(prepared.body);
        for (name, value) in prepared.headers {
          builder = builder.header(name, value);
        }
        builder.send().await.map_err(|e| egress_error(e, timeout))
      },
    }
  }

  async fn send_bytes<B: Serialize + Sync>(
    &self,
    url: &str,
    request: &B,
    timeout: Duration,
    betas: &[&str],
  ) -> Result<(bytes::Bytes, Option<String>), Error> {
    let prepared = self.prepare_request(url, request, betas)?;
    let response = self.dispatch_request(url, prepared, timeout).await?;
    let status = response.status().as_u16();
    let headers = response.headers();
    let request_id = match self.provider {
      Provider::Anthropic => header(headers, "request-id"),
      Provider::OpenAi => header(headers, "x-request-id").or_else(|| header(headers, "request-id")),
      Provider::Bedrock => header(headers, "x-amzn-requestid")
        .or_else(|| header(headers, "x-amz-request-id"))
        .or_else(|| header(headers, "request-id")),
    };
    let retry_after = retry_after(headers);
    let should_retry = header(headers, "x-should-retry").and_then(|value| value.parse().ok());
    let error_headers = (!(200..300).contains(&status) && self.provider == Provider::Bedrock).then(|| headers.clone());
    let body = crate::egress::Egress::read_limited(response, MAX_AI_RESPONSE_BYTES)
      .await
      .map(bytes::Bytes::from)
      .map_err(|error| match error {
        crate::egress::ReadError::TooLarge { max_bytes } => Error::Decode {
          message: format!("response body exceeded maximum size of {max_bytes} bytes"),
          request_id: request_id.clone(),
        },
        crate::egress::ReadError::Request(err) => transport(&err, timeout),
      })?;
    if (200..300).contains(&status) {
      return Ok((body, request_id));
    }
    match self.provider {
      Provider::Anthropic => {
        let envelope = serde_json::from_slice::<ErrorEnvelope>(&body).ok();
        Err(Error::Status(StatusError {
          status,
          kind: ErrorKind::of(status, envelope.as_ref().map(|e| e.error.kind.as_str())),
          message: envelope
            .as_ref()
            .map_or_else(|| format!("no error body (HTTP {status})"), |e| e.error.message.clone()),
          request_id: request_id.or_else(|| envelope.and_then(|e| e.request_id)),
          retry_after,
          should_retry,
        }))
      },
      Provider::OpenAi => Err(Error::Status(super::openai::parse_error(
        status,
        &body,
        request_id,
        retry_after,
        should_retry,
      ))),
      Provider::Bedrock => Err(Error::Status(super::bedrock::parse_error(
        status,
        error_headers.as_ref().unwrap_or(&reqwest::header::HeaderMap::new()),
        &body,
        request_id,
        retry_after,
        should_retry,
      ))),
    }
  }
}

fn egress_error(error: crate::egress::Error, timeout: Duration) -> Error {
  match error {
    crate::egress::Error::Refused(reason) => Error::Refused(reason),
    crate::egress::Error::Request(err) => {
      let mut source = std::error::Error::source(&err);
      while let Some(inner) = source {
        let text = inner.to_string();
        if text.contains("resolves only to private addresses") {
          return Error::Refused(text);
        }
        source = inner.source();
      }
      transport(&err, timeout)
    },
  }
}

fn transport(error: &reqwest::Error, timeout: Duration) -> Error {
  if error.is_timeout() {
    Error::Timeout(timeout)
  } else {
    match std::error::Error::source(error) {
      Some(source) => Error::Connection(format!("{error}: {source}")),
      None => Error::Connection(error.to_string()),
    }
  }
}

fn header(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
  headers.get(name)?.to_str().ok().map(str::to_owned)
}

/// `retry-after-ms`, or `retry-after` in seconds.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
  if let Some(ms) = header(headers, "retry-after-ms").and_then(|v| v.parse::<f64>().ok()) {
    return Duration::try_from_secs_f64(ms / 1000.0).ok();
  }
  header(headers, "retry-after")
    .and_then(|v| v.parse::<f64>().ok())
    .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
}

/// Half a second, doubling to at most eight, less up to a quarter at random
/// so callers that failed together do not retry together.
fn backoff(retries: u32) -> Duration {
  let base = (0.5 * 2f64.powi(i32::try_from(retries).unwrap_or(i32::MAX))).min(8.0);
  Duration::from_secs_f64(base * (1.0 - rand::rng().random::<f64>() * 0.25))
}

/// An hour for the most a reply can hold, as the official SDKs reckon a
/// non-streaming call, and never under a minute.
fn timeout_for(max_tokens: u32) -> Duration {
  Duration::from_secs((3600 * u64::from(max_tokens) / 128_000).max(60))
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicUsize, Ordering};

  use axum::http::{HeaderMap, StatusCode};
  use serde_json::{Value, json};

  use super::*;

  /// A stand-in Messages API answering each call with the next of
  /// `answers`, and counting the calls.
  /// A status, extra headers and a body.
  type Answer = (StatusCode, Vec<(&'static str, &'static str)>, Value);

  async fn api(answers: Vec<Answer>) -> (url::Url, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let answers = Arc::new(answers);
    let app = axum::Router::new().route(
      "/v1/messages",
      axum::routing::post(move |headers: HeaderMap, axum::Json(request): axum::Json<Value>| {
        let (calls, answers) = (seen.clone(), answers.clone());
        async move {
          assert_eq!(headers["anthropic-version"], API_VERSION);
          assert_eq!(headers["x-api-key"], "key");
          assert!(
            request.get("temperature").is_none(),
            "this model rejects sampling settings"
          );
          assert!(request.get("thinking").is_none(), "thinking stays adaptive");
          let n = calls.fetch_add(1, Ordering::SeqCst);
          let (status, extra, body) = answers[n.min(answers.len() - 1)].clone();
          let mut response = axum::response::IntoResponse::into_response((status, axum::Json(body)));
          for (name, value) in extra {
            response.headers_mut().insert(name, value.parse().unwrap());
          }
          response
        }
      }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}").parse().unwrap(), calls)
  }

  fn request() -> Request<'static> {
    Request {
      model: "claude-sonnet-5-5",
      max_tokens: 1000,
      system: vec![Content::cached("guide")],
      messages: vec![Turn {
        role: Role::User,
        content: vec![Content::text("hello")],
      }],
      output_config: OutputConfig {
        effort: Effort::Low,
        format: None,
      },
      cache_control: Some(CacheControl::Ephemeral),
      fallbacks: None,
    }
  }

  fn reply(stop: &str) -> Value {
    json!({
      "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-sonnet-5-5",
      "content": [{ "type": "thinking", "thinking": "", "signature": "sig" }, { "type": "text", "text": "done" }],
      "stop_reason": stop, "stop_details": null,
      "usage": { "input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 700, "cache_read_input_tokens": 0,
                 "iterations": [{ "type": "message", "model": null, "input_tokens": 10, "output_tokens": 5,
                                  "cache_creation_input_tokens": 700, "cache_read_input_tokens": 0 }] }
    })
  }

  fn error(kind: &str) -> Value {
    json!({ "type": "error", "error": { "type": kind, "message": "slow down" }, "request_id": "req_body" })
  }

  #[test]
  fn requests_take_the_documented_shape() {
    let mut request = request();
    request.output_config.format = Some(Format::JsonSchema {
      schema: json!({ "type": "object" }),
    });
    request.fallbacks = Some(Fallbacks::Default);
    request.messages[0].content.push(Content::jpeg(b"\xff\xd8"));
    let value = serde_json::to_value(&request).unwrap();
    assert_eq!(
      value["system"][0],
      json!({ "type": "text", "text": "guide", "cache_control": { "type": "ephemeral" } })
    );
    assert_eq!(value["cache_control"], json!({ "type": "ephemeral" }));
    assert_eq!(
      value["output_config"],
      json!({ "effort": "low", "format": { "type": "json_schema", "schema": { "type": "object" } } })
    );
    assert_eq!(value["fallbacks"], "default");
    assert_eq!(value["messages"][0]["role"], "user");
    assert_eq!(
      value["messages"][0]["content"][0],
      json!({ "type": "text", "text": "hello" })
    );
    assert_eq!(value["messages"][0]["content"][1]["source"]["type"], "base64");
    assert_eq!(value["messages"][0]["content"][1]["source"]["media_type"], "image/jpeg");
  }

  #[tokio::test]
  async fn reads_text_past_thinking_and_counts_cache_tokens() {
    let (url, _) = api(vec![(
      StatusCode::OK,
      vec![("request-id", "req_ok")],
      reply("end_turn"),
    )])
    .await;
    let message = Client::new(reqwest::Client::new(), &url, "key".into())
      .create(&request())
      .await
      .unwrap();
    assert_eq!(message.text(1000).unwrap(), "done");
    assert_eq!(message.request_id.as_deref(), Some("req_ok"));
    assert_eq!(
      message.attempts("claude-sonnet-5-5"),
      vec![(
        "claude-sonnet-5-5".to_owned(),
        Tokens {
          input: 10,
          output: 5,
          cache_write: 700,
          cache_read: 0
        }
      )]
    );
  }

  #[tokio::test]
  async fn every_stop_reason_has_an_outcome() {
    let (url, _) = api(vec![(StatusCode::OK, vec![], reply("max_tokens"))]).await;
    let client = Client::new(reqwest::Client::new(), &url, "key".into());
    let message = client.create(&request()).await.unwrap();
    assert!(matches!(message.text(1000), Err(Stopped::Truncated(1000))));

    let mut refused = reply("refusal");
    refused["content"] = json!([]);
    refused["stop_details"] =
      json!({ "type": "refusal", "category": "cyber", "explanation": "could enable cyber harm" });
    let message: Message = serde_json::from_value(refused).unwrap();
    let stopped = message.text(1000).unwrap_err();
    assert!(matches!(&stopped, Stopped::Refused(details) if details.category.as_deref() == Some("cyber")));
    assert_eq!(
      stopped.to_string(),
      "the model declined to answer: could enable cyber harm"
    );

    let message: Message = serde_json::from_value(reply("pause_turn")).unwrap();
    assert!(matches!(message.text(1000), Err(Stopped::Paused)));
    let message: Message = serde_json::from_value(reply("tool_use")).unwrap();
    assert!(matches!(message.text(1000), Err(Stopped::Unexpected(reason)) if reason == "tool_use"));
  }

  #[tokio::test]
  async fn a_fallback_bills_each_model_that_ran() {
    let mut fell_back = reply("end_turn");
    fell_back["model"] = json!("claude-sonnet-5");
    fell_back["content"] = json!([
      { "type": "fallback", "from": { "model": "claude-sonnet-5-5" }, "to": { "model": "claude-sonnet-5" },
        "trigger": { "type": "refusal", "category": "cyber" } },
      { "type": "text", "text": "answer" }
    ]);
    fell_back["usage"]["iterations"] = json!([
      { "type": "message", "model": null, "input_tokens": 400, "output_tokens": 0 },
      { "type": "fallback_message", "model": "claude-sonnet-5", "input_tokens": 410, "output_tokens": 20,
        "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0 }
    ]);
    let message: Message = serde_json::from_value(fell_back).unwrap();
    assert_eq!(message.text(1000).unwrap(), "answer");
    assert_eq!(message.fell_back_to(), Some("claude-sonnet-5"));
    let attempts = message.attempts("claude-sonnet-5-5");
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].0, "claude-sonnet-5-5");
    assert_eq!(attempts[1].1.output, 20);
  }

  #[tokio::test]
  async fn overloads_and_rate_limits_are_retried_after_the_wait_they_ask() {
    let (url, calls) = api(vec![
      (
        StatusCode::TOO_MANY_REQUESTS,
        vec![("retry-after", "0")],
        error("rate_limit_error"),
      ),
      (
        StatusCode::from_u16(529).unwrap(),
        vec![("retry-after-ms", "10")],
        error("overloaded_error"),
      ),
      (StatusCode::OK, vec![], reply("end_turn")),
    ])
    .await;
    let message = Client::new(reqwest::Client::new(), &url, "key".into())
      .create(&request())
      .await
      .unwrap();
    assert_eq!(message.text(1000).unwrap(), "done");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
  }

  #[tokio::test]
  async fn retries_are_bounded_and_the_last_error_says_why() {
    let (url, calls) = api(vec![(
      StatusCode::from_u16(529).unwrap(),
      vec![("retry-after", "0"), ("request-id", "req_busy")],
      error("overloaded_error"),
    )])
    .await;
    let error = Client::new(reqwest::Client::new(), &url, "key".into())
      .create(&request())
      .await
      .unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 3, "the first try and two retries");
    assert_eq!(error.kind(), Some(&ErrorKind::Overloaded));
    assert_eq!(error.request_id(), Some("req_busy"));
    assert!(error.to_string().starts_with("the model is overloaded"), "{error}");
  }

  #[tokio::test]
  async fn a_wait_longer_than_a_minute_is_not_waited_out() {
    let (url, calls) = api(vec![(
      StatusCode::TOO_MANY_REQUESTS,
      vec![("retry-after", "600")],
      error("rate_limit_error"),
    )])
    .await;
    let error = Client::new(reqwest::Client::new(), &url, "key".into())
      .create(&request())
      .await
      .unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(error.kind(), Some(&ErrorKind::RateLimit));
  }

  #[tokio::test]
  async fn client_errors_are_not_retried() {
    let (url, calls) = api(vec![(StatusCode::UNAUTHORIZED, vec![], error("authentication_error"))]).await;
    let error = Client::new(reqwest::Client::new(), &url, "key".into())
      .create(&request())
      .await
      .unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(error.kind(), Some(&ErrorKind::Authentication));
    assert_eq!(
      error.request_id(),
      Some("req_body"),
      "taken from the body without the header"
    );
    assert!(!error.to_string().contains("key\""), "{error}");
  }

  #[tokio::test]
  async fn the_api_can_veto_a_retry() {
    let (url, calls) = api(vec![(
      StatusCode::INTERNAL_SERVER_ERROR,
      vec![("x-should-retry", "false")],
      error("api_error"),
    )])
    .await;
    Client::new(reqwest::Client::new(), &url, "key".into())
      .create(&request())
      .await
      .unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
  }

  #[test]
  fn kinds_come_from_the_type_or_else_the_status() {
    assert_eq!(
      ErrorKind::of(400, Some("request_too_large")),
      ErrorKind::RequestTooLarge
    );
    assert_eq!(ErrorKind::of(529, None), ErrorKind::Overloaded);
    assert_eq!(ErrorKind::of(502, None), ErrorKind::Api);
    assert_eq!(ErrorKind::of(402, None), ErrorKind::Billing);
    assert_eq!(ErrorKind::of(418, None), ErrorKind::Other);
  }

  #[test]
  fn the_timeout_grows_with_the_reply() {
    assert_eq!(timeout_for(1000), Duration::from_mins(1));
    assert_eq!(timeout_for(16_000), Duration::from_secs(450));
    for retries in 0..6 {
      assert!(backoff(retries) <= Duration::from_secs(8));
    }
  }

  #[tokio::test]
  async fn openai_client_round_trips_messages_and_raw_tool_calls() {
    let seen_auth = Arc::new(parking_lot::Mutex::new(Vec::<Option<String>>::new()));
    let auth_log = seen_auth.clone();
    let app = axum::Router::new().route(
      "/v1/chat/completions",
      axum::routing::post(move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
        let auth_log = auth_log.clone();
        async move {
          let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
          auth_log.lock().push(auth);
          let reply = if body.get("tools").is_some() {
            json!({
              "id": "chatcmpl-tool",
              "model": body["model"],
              "choices": [{
                "index": 0,
                "message": {
                  "role": "assistant",
                  "content": null,
                  "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "list_checks", "arguments": "{\"limit\":5}" }
                  }]
                },
                "finish_reason": "tool_calls"
              }],
              "usage": { "prompt_tokens": 42, "completion_tokens": 11 }
            })
          } else {
            json!({
              "id": "chatcmpl-text",
              "model": body["model"],
              "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "hello from openai" },
                "finish_reason": "stop"
              }],
              "usage": { "prompt_tokens": 15, "completion_tokens": 4 }
            })
          };
          let mut response = axum::response::IntoResponse::into_response((StatusCode::OK, axum::Json(reply)));
          response
            .headers_mut()
            .insert("x-request-id", "req_oai".parse().unwrap());
          response
        }
      }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base: url::Url = format!("http://{}/v1", listener.local_addr().unwrap()).parse().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Keyed OpenAI client sends Bearer header and parses text reply.
    let keyed = Client::openai(reqwest::Client::new(), &base, Some("sk-test".into()));
    let req = Request {
      model: "gpt-4o-mini",
      ..request()
    };
    let msg = keyed.create(&req).await.unwrap();
    assert_eq!(msg.text(1000).unwrap(), "hello from openai");
    assert_eq!(msg.request_id.as_deref(), Some("req_oai"));

    // Keyless Ollama-style client omits Authorization header and parses tool_calls in create_raw.
    let ollama = Client::openai(reqwest::Client::new(), &base, None);
    let raw = ollama
      .create_raw(
        &json!({
          "model": "llama3.1",
          "max_tokens": 1000,
          "system": [{ "type": "text", "text": "sys" }],
          "tools": [{ "name": "list_checks", "description": "List", "input_schema": { "type": "object" } }],
          "messages": [{ "role": "user", "content": [{ "type": "text", "text": "list" }] }]
        }),
        &[],
      )
      .await
      .unwrap();
    assert_eq!(raw.stop_reason, Some(StopReason::Other("tool_use".to_owned())));
    assert_eq!(raw.content[0]["type"], "tool_use");
    assert_eq!(raw.content[0]["name"], "list_checks");
    assert_eq!(raw.content[0]["input"]["limit"], 5);

    let recorded = seen_auth.lock().clone();
    assert_eq!(recorded, vec![Some("Bearer sk-test".to_owned()), None]);
  }

  #[derive(Clone, Debug)]
  struct SeenBedrockCall {
    uri: String,
    auth: Option<String>,
    amz_date: Option<String>,
    content_sha: Option<String>,
    session_token: Option<String>,
  }

  async fn mock_bedrock_api() -> (url::Url, Arc<parking_lot::Mutex<Vec<SeenBedrockCall>>>) {
    let seen = Arc::new(parking_lot::Mutex::new(Vec::<SeenBedrockCall>::new()));
    let log = seen.clone();
    let app = axum::Router::new().route(
      "/model/{model_id}/converse",
      axum::routing::post(
        move |uri: axum::http::Uri, headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
          let log = log.clone();
          async move {
            let hdr = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
            log.lock().push(SeenBedrockCall {
              uri: uri.to_string(),
              auth: hdr("authorization"),
              amz_date: hdr("x-amz-date"),
              content_sha: hdr("x-amz-content-sha256"),
              session_token: hdr("x-amz-security-token"),
            });
            let reply = if body["toolConfig"]["toolChoice"]["tool"]["name"] == "structured_output" {
              json!({
                "output": { "message": { "role": "assistant", "content": [{
                  "toolUse": { "toolUseId": "tu_struct", "name": "structured_output", "input": { "ok": true, "summary": "verified" } }
                }] } },
                "stopReason": "tool_use",
                "usage": { "inputTokens": 30, "outputTokens": 12 }
              })
            } else {
              json!({
                "output": { "message": { "role": "assistant", "content": [{
                  "toolUse": { "toolUseId": "tu_agent", "name": "list_checks", "input": { "limit": 3 } }
                }] } },
                "stopReason": "tool_use",
                "usage": { "inputTokens": 45, "outputTokens": 15, "cacheReadInputTokens": 20 }
              })
            };
            let mut response = axum::response::IntoResponse::into_response((StatusCode::OK, axum::Json(reply)));
            response
              .headers_mut()
              .insert("x-amzn-requestid", "req_bedrock_ok".parse().unwrap());
            response
          }
        },
      ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base: url::Url = format!("http://{}", listener.local_addr().unwrap()).parse().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, seen)
  }

  #[tokio::test]
  async fn bedrock_client_round_trips_bearer_structured_output_and_sigv4_raw_tools() {
    let (base, seen) = mock_bedrock_api().await;

    // 1. Bearer token auth + typed Request with Format::JsonSchema.
    let bearer_client = Client::bedrock(
      reqwest::Client::new(),
      &base,
      "us-east-1".to_owned(),
      super::super::bedrock::BedrockAuth::Bearer("bedrock-api-key-123".to_owned()),
    );
    let mut req = request();
    req.model = "us.anthropic.claude-sonnet-4-5-20250929-v1:0";
    req.output_config.format = Some(Format::JsonSchema {
      schema: json!({
        "type": "object",
        "properties": { "ok": { "type": "boolean" }, "summary": { "type": "string" } },
        "required": ["ok", "summary"]
      }),
    });
    let msg = bearer_client.create(&req).await.unwrap();
    assert_eq!(msg.request_id.as_deref(), Some("req_bedrock_ok"));
    assert_eq!(msg.stop_reason, Some(StopReason::EndTurn));
    let parsed: Value = serde_json::from_str(&msg.text(1000).unwrap()).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["summary"], "verified");

    // 2. SigV4 auth (with STS session token) + raw agent tool call.
    let sigv4_client = Client::bedrock(
      reqwest::Client::new(),
      &base,
      "eu-west-1".to_owned(),
      super::super::bedrock::BedrockAuth::SigV4 {
        access_key_id: "ASIAEXAMPLE".to_owned(),
        secret_access_key: "secret-example".to_owned(),
        session_token: Some("sts-token-xyz".to_owned()),
      },
    );
    let raw = sigv4_client
      .create_raw(
        &json!({
          "model": "amazon.nova-pro-v1:0",
          "max_tokens": 1000,
          "system": [{ "type": "text", "text": "sys" }],
          "tools": [{ "name": "list_checks", "description": "List", "input_schema": { "type": "object" } }],
          "messages": [{ "role": "user", "content": [{ "type": "text", "text": "list" }] }]
        }),
        &[],
      )
      .await
      .unwrap();
    assert_eq!(raw.stop_reason, Some(StopReason::Other("tool_use".to_owned())));
    assert_eq!(raw.content[0]["type"], "tool_use");
    assert_eq!(raw.content[0]["name"], "list_checks");
    assert_eq!(raw.content[0]["input"]["limit"], 3);
    assert_eq!(raw.usage.cache_read_input_tokens, Some(20));

    let calls = seen.lock().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(
      calls[0].uri,
      "/model/us.anthropic.claude-sonnet-4-5-20250929-v1%3A0/converse"
    );
    assert_eq!(calls[0].auth.as_deref(), Some("Bearer bedrock-api-key-123"));
    assert_eq!(calls[0].amz_date, None);
    assert_eq!(calls[1].uri, "/model/amazon.nova-pro-v1%3A0/converse");
    let sig_auth = calls[1].auth.as_deref().unwrap();
    assert!(sig_auth.starts_with("AWS4-HMAC-SHA256 Credential=ASIAEXAMPLE/"));
    assert!(sig_auth.contains("/eu-west-1/bedrock/aws4_request"));
    assert!(calls[1].amz_date.is_some());
    assert!(calls[1].content_sha.is_some());
    assert_eq!(calls[1].session_token.as_deref(), Some("sts-token-xyz"));
  }

  #[tokio::test]
  async fn egress_transport_refuses_private_endpoints_without_retrying() {
    let egress = crate::egress::Egress::new(false).unwrap();
    for raw_url in [
      "http://169.254.169.254/v1",
      "http://127.0.0.1:11434/v1",
      "https://[::1]/v1",
      "http://localhost:11434/v1",
    ] {
      let base: url::Url = raw_url.parse().unwrap();
      let client = Client::openai_with_transport(Transport::Egress(egress.clone()), &base, None);
      assert!(client.uses_egress());
      assert!(client.is_keyless_local());
      let error = client.create(&request()).await.unwrap_err();
      assert!(
        matches!(error, Error::Refused(_)),
        "expected Error::Refused for {raw_url}, got {error:?}"
      );
      assert!(!error.retryable(), "Error::Refused must not be retryable");
    }
  }

  #[tokio::test]
  async fn probe_performs_single_attempt_without_retries() {
    let (url, calls) = api(vec![(
      StatusCode::from_u16(529).unwrap(),
      vec![("retry-after", "0")],
      error("overloaded_error"),
    )])
    .await;
    let client = Client::new(reqwest::Client::new(), &url, "key".into());
    let err = client.probe("claude-sonnet-5-5").await.unwrap_err();
    assert_eq!(err.kind(), Some(&ErrorKind::Overloaded));
    assert_eq!(calls.load(Ordering::SeqCst), 1, "probe must never retry");

    let (ok_url, ok_calls) = api(vec![(StatusCode::OK, vec![], reply("end_turn"))]).await;
    let ok_client = Client::new(reqwest::Client::new(), &ok_url, "key".into());
    let msg = ok_client.probe("claude-sonnet-5-5").await.unwrap();
    assert_eq!(msg.model, "claude-sonnet-5-5");
    assert_eq!(ok_calls.load(Ordering::SeqCst), 1);
  }
}
