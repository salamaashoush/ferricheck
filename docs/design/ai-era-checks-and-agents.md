# Wave 3 Specification: AI-Era Checks, Web Bot Auth, Deterministic Healing, and Autonomous Platform

Wire-level implementation specification for Wave 3 across `ferridriver` (`0.10.0`) and `ferricheck` (`PROTOCOL_VERSION = 7`). See [`co-evolution-roadmap.md`](./co-evolution-roadmap.md) for track ownership, reserved migrations (`0235..=0242`), and exit gates.

---

## 1. AI-Era Check Kinds: `mcp`, `llm`, and `webmcp`

Add three variants to `CheckKind` (`crates/ferricheck-core/src/model.rs`) and `CheckConfig` (`crates/ferricheck-core/src/check.rs`):

| `CheckKind` | Wire tag | `uses_browser()` | Resource slot | Executor |
| --- | --- | --- | --- | --- |
| `CheckKind::Mcp` | `"mcp"` | `false` | `Resource::Cpu` | `exec/mcp.rs` |
| `CheckKind::Llm` | `"llm"` | `false` | `Resource::Cpu` | `exec/llm.rs` |
| `CheckKind::WebMcp` | `"webmcp"` | `true` | `Resource::Browser` | `exec/webmcp.rs` |

### 1.1 `kind: mcp` — Streamable-HTTP MCP Server Health, OAuth, Schema Drift, and Tool Calls

Defined in `crates/ferricheck-core/src/mcp_check.rs`, executed in `crates/ferricheck-runner/src/exec/mcp.rs` using `ferricheck-runner`'s egress-checked `reqwest` client (SSRF-safe, supports tunnels and custom `TlsOptions`).

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpCheckConfig {
  /// Streamable-HTTP MCP endpoint URL (supports {{SECRET}}).
  pub url: String,
  /// Optional HTTP headers (e.g. Authorization: Bearer {{MCP_TOKEN}}).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub headers: Vec<Header>,
  /// Optional OAuth 2.1 discovery and/or client_credentials verification.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub oauth: Option<McpOAuthCheck>,
  /// Expected MCP protocol version negotiated in `initialize` (default: any 2025-*).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expected_protocol_version: Option<String>,
  /// Schema drift verification on `tools/list`.
  #[serde(default)]
  pub schema_drift: McpSchemaDriftConfig,
  /// Ordered tool calls to invoke after `initialize` + `tools/list` (max 10).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tool_calls: Vec<McpToolCallCheck>,
  /// Latency budget for `initialize` + `tools/list` handshake.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_handshake_ms: Option<u32>,
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthCheck {
  /// Verify `/.well-known/oauth-protected-resource` (RFC 9728) and linked AS metadata.
  #[serde(default = "yes")]
  pub verify_discovery: bool,
  /// When true, probe unauthenticated first and assert 401 + valid WWW-Authenticate resource_metadata.
  #[serde(default)]
  pub require_auth_challenge: bool,
  /// Optional OAuth client_credentials exchange using {{SECRET}} refs.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub token_url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub client_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub client_secret: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpSchemaDriftConfig {
  /// Tool names that MUST be advertised by `tools/list`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub required_tools: Vec<String>,
  /// Pinned canonical SHA-256 hex digest of sorted tool descriptors.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub baseline_digest: Option<String>,
  /// Pinned snapshot of tool schemas (tool_name -> canonical JSON) used to compute exact diffs.
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  pub baseline_schemas: BTreeMap<String, serde_json::Value>,
  #[serde(default)]
  pub fail_on_added_tools: bool,
  #[serde(default = "yes")]
  pub fail_on_removed_tools: bool,
  #[serde(default = "yes")]
  pub fail_on_schema_change: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct McpToolCallCheck {
  pub name: String,
  #[serde(default)]
  pub arguments: serde_json::Value,
  #[serde(default)]
  pub expect_error: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_duration_ms: Option<u32>,
  /// Optional JSON Schema validating `structuredContent` or parsed JSON text content.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub output_schema: Option<serde_json::Value>,
  /// Reuse ferricheck_core::assertion::Assertion (JSONPath, contains, equals, regex).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<Assertion>,
}
```

#### Execution Sequence (`exec/mcp.rs`)

1. **OAuth discovery (if enabled)**:
   - If `require_auth_challenge`, `POST` `initialize` without credentials and assert HTTP `401` with `WWW-Authenticate: Bearer ... resource_metadata="..."`.
   - Fetch `resource_metadata` URL (or `<origin>/.well-known/oauth-protected-resource`), validate JSON fields (`resource`, `authorization_servers`), fetch first authorization server's `/.well-known/oauth-authorization-server` (fallback `/.well-known/openid-configuration`), assert `token_endpoint` and `code_challenge_methods_supported` includes `"S256"`.
   - If `client_id` + `client_secret` provided, perform `grant_type=client_credentials` token exchange and attach `Authorization: Bearer <token>`.
2. **Streamable-HTTP `initialize`**:
   - `POST` JSON-RPC `initialize` with `Accept: application/json, text/event-stream`. Handle both `application/json` and `text/event-stream` SSE responses. Record `Mcp-Session-Id` header if returned, then send `notifications/initialized`.
3. **`tools/list` + canonical schema fingerprint**:
   - Paginate `tools/list` using `nextCursor` (capped at 10 pages / 2,000 tools).
   - Canonicalize each tool as `{ name, description, inputSchema: canonical_json(keys_sorted), annotations }`, sort by `name`, compute `SHA-256` hex digest.
   - Compare against `baseline_digest` / `baseline_schemas`: record `added_tools`, `removed_tools`, and per-tool `changed_paths: Vec<String>` (JSON Pointer paths).
4. **`tools/call` assertions**:
   - Invoke each `McpToolCallCheck` sequentially on the same MCP session (respecting `Mcp-Session-Id`), assert `isError == expect_error`, latency, `output_schema` via `jsonschema`, and `assertions`.
5. **Teardown**: send `DELETE` with `Mcp-Session-Id` if one was issued (best-effort, 2 s timeout).

API helper endpoint: `POST /api/v1/orgs/{org}/projects/{project}/checks/{check}/mcp/pin-baseline` pins the latest passing run's tool schemas and digest as the check's `schemaDrift` baseline.

### 1.2 `kind: llm` — Streaming Telemetry, Schema Contracts, and Sampled LLM-as-a-Judge

Defined in `crates/ferricheck-core/src/llm_check.rs`, executed in `crates/ferricheck-runner/src/exec/llm.rs`.

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum LlmWireFormat {
  OpenAiChat,
  OpenAiResponses,
  AnthropicMessages,
  GeminiGenerate,
  BedrockConverse,
  CustomSse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LlmCheckConfig {
  pub url: String,
  pub wire_format: LlmWireFormat,
  pub model: String,
  /// Supports {{SECRET}} interpolation (e.g. Authorization, x-api-key).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub headers: Vec<Header>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub system_prompt: Option<String>,
  pub prompt: String,
  #[serde(default = "yes")]
  pub stream: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub max_tokens: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub temperature: Option<f32>,
  /// Raw override body for CustomSse (mutually exclusive with prompt/model helpers).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub raw_body: Option<serde_json::Value>,
  /// Budgets evaluated deterministically on the runner.
  #[serde(default)]
  pub budgets: LlmBudgets,
  /// Optional JSON Schema validating the assembled assistant output.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub response_json_schema: Option<serde_json::Value>,
  /// Standard deterministic assertions (contains, regex, jsonpath).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub assertions: Vec<Assertion>,
  /// Optional sampled semantic judge evaluated server-side using org's BYOK AI config.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub judge: Option<LlmJudgeConfig>,
  #[serde(default, skip_serializing_if = "TlsOptions::is_empty")]
  pub tls: TlsOptions,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LlmBudgets {
  pub max_ttft_ms: Option<u32>,
  pub min_tokens_per_sec: Option<f64>,
  pub max_inter_token_ms: Option<u32>,
  pub max_total_ms: Option<u32>,
  pub min_output_tokens: Option<u32>,
  pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LlmJudgeConfig {
  /// Fraction of passing deterministic runs to evaluate (0.0..=1.0, default 0.1).
  pub sample_rate: f32,
  /// Natural-language evaluation rubric (max 2000 chars).
  pub rubric: String,
  /// Passing threshold (0..=100, default 70).
  pub min_score: u8,
  /// Optional model override from org_ai_config; defaults to org's fast/eval model.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub judge_model: Option<String>,
}
```

#### Streaming Telemetry and Server-Side Judge Architecture

- **Runner telemetry (`exec/llm.rs`)**: parses SSE frames incrementally as chunks arrive (never buffering the full response before timing):
  - `ttft_ms`: elapsed time from request send to first non-empty content/text delta token.
  - `max_inter_token_ms`: maximum gap between consecutive content chunks; if a gap exceeds `max_inter_token_ms` (or hard stall cap 30 s), aborts stream immediately with `FailureKind::Timeout` (`"LLM stream stalled after N tokens"`).
  - `tokens_per_sec`: `output_tokens / ((last_token_at - first_token_at).as_secs_f64())` using provider-reported `usage.completion_tokens` (falling back to chunk-estimated token count when absent).
  - Output text clipped to 32 KiB in `RunDetail::llm` (redacted via `Secrets`).
- **Server-side sampled judge (`crates/ferricheck-server/src/engine/llm_judge.rs`)**:
  - Keeping judge evaluation on the control plane ensures the org's BYOK AI provider credentials (`org_ai_config`) never travel to runners and every judge call is metered cleanly against the org's AI credit (`billing::agent`).
  - When a `kind: llm` run passes deterministic checks and `judge.is_some()`, `record.rs` rolls deterministic hash sampling `hash(run_id) / u64::MAX < sample_rate`. If selected, enqueues a lightweight `llm_judge_queue` job (or runs inline with a 15 s timeout before finalizing alert state) that asks the org's configured AI provider (`ai::*`) to return strict structured JSON `{ "score": 0..100, "verdict": "pass"|"fail", "reasoning": "..." }`. If `score < min_score`, transitions run status to `Failed` with `FailureKind::Assertion`.

### 1.3 `kind: webmcp` — WebMCP Site Contract Checks

Defined in `crates/ferricheck-core/src/webmcp_check.rs`, executed in `crates/ferricheck-runner/src/exec/webmcp.rs` over `ferridriver worker`.

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebMcpCheckConfig {
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub setup_script: Option<String>,
  #[serde(default = "yes")]
  pub all_frames: bool,
  /// Reuse identical schema drift verification contract as McpCheckConfig.
  #[serde(default)]
  pub schema_drift: McpSchemaDriftConfig,
  /// Annotation invariants (e.g. every tool matching "delete_*|checkout_*" MUST declare consequential=true).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub annotation_rules: Vec<WebMcpAnnotationRule>,
  /// Optional live tool invocations. Consequential tools are refused unless `allow_consequential = true`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tool_calls: Vec<McpToolCallCheck>,
  #[serde(default)]
  pub allow_consequential: bool,
  #[serde(default)]
  pub capture: CapturePolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WebMcpAnnotationRule {
  /// Glob matched against tool name.
  pub tool_pattern: String,
  pub require_read_only: Option<bool>,
  pub require_consequential: Option<bool>,
  pub require_declarative: Option<bool>,
}
```

### 1.4 SQL Migration (`0235_ai_era_checks.sql`)

```sql
-- 0235_ai_era_checks.sql
ALTER TABLE checks DROP CONSTRAINT checks_kind_check;
ALTER TABLE checks ADD CONSTRAINT checks_kind_check
  CHECK (kind IN (
    'http', 'tcp', 'browser', 'performance', 'heartbeat',
    'dns', 'ssl', 'multistep', 'accessibility', 'audit', 'heap',
    'mcp', 'llm', 'webmcp'
  ));
```

---

## 2. Web Bot Auth (RFC 9421) Ed25519 HTTP Message Signatures

Synthetic monitors and AI agents frequently get blocked by WAFs and bot managers (Cloudflare, Akamai, Fastly). Implementing RFC 9421 Web Bot Auth (`draft-meunier-web-bot-auth-architecture` + `draft-meunier-http-message-signatures-directory`) lets customers cryptographically verify `ferricheck` traffic without fragile static IP allowlists or shared bypass secrets.

### 2.1 `ferridriver` Signer (`crates/ferridriver/src/web_bot_auth.rs`)

Dependencies: `ed25519-dalek` (already pure RustCrypto, zero unsafe C deps).

```rust
// crates/ferridriver-config/src/web_bot_auth.rs
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebBotAuthConfig {
  /// Enable RFC 9421 signing on matching hosts.
  pub enabled: bool,
  /// Public directory URL advertised in `Signature-Agent` (RFC 8941 String, e.g.
  /// "https://ferricheck.example.com/orgs/acme/projects/web/.well-known/http-message-signatures-directory").
  pub signature_agent: String,
  /// RFC 7638 JWK SHA-256 thumbprint (base64url, no padding) used as `keyid`.
  pub key_id: String,
  /// Base64url-encoded 32-byte Ed25519 private seed, or env var reference (`env:FERRICHECK_BOT_KEY`).
  pub private_key: String,
  /// Host allowlist (`app.example.com`, `*.example.com`). Empty signs nothing (fail-closed).
  pub sign_hosts: Vec<String>,
  /// Signature validity window in seconds (default 300, max 900).
  #[serde(default = "default_validity_secs")]
  pub validity_secs: u64,
}
```

#### Wire Format Signed per Outbound Request

For every outbound request whose URL host matches `sign_hosts`:

1. Extract `@authority` (lowercase host + non-default port per RFC 9421 Section 2.2.3).
2. Generate `created = unix_secs()`, `expires = created + validity_secs`, `nonce = base64url(random_16_bytes())`.
3. Construct headers:
   - `Signature-Agent`: `"<signature_agent>"` (RFC 8941 quoted string).
   - `Signature-Input`:
     ```text
     sig1=("@authority" "signature-agent");alg="ed25519";keyid="<kid>";nonce="<nonce>";tag="web-bot-auth";created=<created>;expires=<expires>
     ```
   - Signature base string (RFC 9421 Section 2.5):
     ```text
     "@authority": app.example.com
     "signature-agent": "https://ferricheck.example.com/..."
     "@signature-params": ("@authority" "signature-agent");alg="ed25519";keyid="<kid>";nonce="<nonce>";tag="web-bot-auth";created=<created>;expires=<expires>
     ```
   - `Signature`: `sig1=:<base64(ed25519_sign(base_string))>:` (standard base64 byte sequence per RFC 8941).
4. **Cross-backend attachment**:
   - **Chromium**: `Fetch.enable` request interception injects fresh per-request headers (handling 301/302 redirects cleanly so `@authority` always matches the final target host, and stripping `Signature*` if redirected off `sign_hosts`).
   - **Firefox BiDi**: `network.addIntercept(phases: ["beforeRequestSent"])` -> `network.continueRequest(headers)`.
   - **WebKit**: network route interception injecting the three headers.
   - **HTTP / Multistep / MCP / LLM checks (`ferricheck-runner`)**: calls the same `ferridriver_web_bot_auth::sign_request` helper directly in `exec/http.rs` and `exec/multistep.rs`.

### 2.2 `ferricheck` Project Key Management and Public Directory

#### SQL Migration (`0236_project_signing_keys.sql`)

```sql
-- 0236_project_signing_keys.sql
CREATE TABLE project_signing_keys (
  id              uuid PRIMARY KEY,
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id      uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  kid             text NOT NULL,
  public_jwk      jsonb NOT NULL,            -- { kty: "OKP", crv: "Ed25519", x: "...", kid: "...", use: "sig" }
  private_key_enc bytea NOT NULL,            -- AES-256-GCM envelope via crate::crypto
  status          text NOT NULL CHECK (status IN ('active', 'retiring', 'revoked')),
  created_at      timestamptz NOT NULL DEFAULT now(),
  rotated_at      timestamptz,
  expires_at      timestamptz,
  UNIQUE (project_id, kid)
);

CREATE UNIQUE INDEX project_signing_keys_one_active
  ON project_signing_keys (project_id)
  WHERE status = 'active';
```

#### HTTP Routes (`crates/ferricheck-server/src/api/bot_auth.rs`)

- **Authenticated management API** (requires `ProjectAction::ManageSettings`):
  - `GET /api/v1/orgs/{org}/projects/{project}/bot-auth/keys` — lists public keys (`kid`, `status`, `publicJwk`, `createdAt`, `expiresAt`, `directoryUrl`); never returns private key bytes.
  - `POST /api/v1/orgs/{org}/projects/{project}/bot-auth/keys/rotate` — generates a new Ed25519 keypair, marks previous `active` key as `retiring` with `expires_at = now() + interval '7 days'`, sets new key `active`, emits audit event `bot_auth.key_rotated`.
  - `DELETE /api/v1/orgs/{org}/projects/{project}/bot-auth/keys/{kid}` — immediately marks key `revoked` (excluded from directory).
- **Public unauthenticated directory endpoints** (RFC `draft-meunier-http-message-signatures-directory`):
  - `GET /orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory`
  - `GET /.well-known/http-message-signatures-directory` (aggregates active/retiring keys for single-tenant self-hosted deployments or custom-domain routing).
  - Response:
    - `Content-Type: application/http-message-signatures-directory+json`
    - `Cache-Control: public, max-age=3600`
    - Body: `{ "keys": [ { "kty": "OKP", "crv": "Ed25519", "x": "...", "kid": "...", "use": "sig" } ] }`
    - Self-signed with RFC 9421 `Signature-Input` and `Signature` using the project's `active` key (`tag="http-message-signatures-directory"`).
- **Check and session opt-in**:
  - `BrowserConfig`, `HttpConfig`, `MultistepConfig`, and `SessionTask` gain `#[serde(default)] pub web_bot_auth: Option<WebBotAuthTarget>` (`{ enabled: bool, hosts: Vec<String> }`).
  - At job claim/ack time, `ferricheck-server` decrypts the project's active signing key into `Job::bot_auth_key` (ephemeral, memory-only on runner, registered in `Secrets` redactor so it never appears in logs/traces).

---

## 3. Deterministic Multi-Locator Healing, MCP `trace_inspect`, and `ferridriver init --agents`

### 3.1 Multi-Locator Healing Metadata (`ferridriver/src/trace/locators.rs`, `ferridriver-trace/src/heal.rs`)

When a browser check or CI test fails on `ElementNotFound` / actionability timeout, dumping raw HTML to an LLM is expensive and noisy. Instead, `ferridriver` captures deterministic structural fingerprints on every passing action so failures can be healed deterministically first (and passed as high-signal context to an agent when confidence is medium).

#### Trace Schema Extension (Backward-Compatible)

Optional `locators` field added to `Action` events in `trace.trace` (`ferridriver-trace/src/model.rs`):

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocatorBundle {
  /// The selector written in the test.
  pub primary: String,
  /// Ranked deterministic alternatives captured when the element resolved.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub fallbacks: Vec<RankedLocator>,
  /// Compact structural fingerprint for cross-run matching.
  pub fingerprint: DomFingerprint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedLocator {
  pub strategy: LocatorStrategy,
  pub selector: String,
  /// Guaranteed unique on the page at capture time.
  pub unique: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocatorStrategy {
  TestId,
  RoleAndName,
  Label,
  Placeholder,
  AltText,
  Text,
  CssStable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomFingerprint {
  pub tag: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub role: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessible_name: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub parent_landmark: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub href_path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub input_type: Option<String>,
  pub sibling_index: u32,
}
```

#### Deterministic Healing Scorer (`ferridriver-trace/src/heal.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealCandidate {
  pub locator: String,
  pub strategy: LocatorStrategy,
  /// Deterministic confidence score in 0.0..=1.0.
  pub confidence: f32,
  pub matched_signals: Vec<String>,
  pub unique_in_snapshot: bool,
}

pub fn rank_heal_candidates(
  failed_action: &Action,
  historical_bundle: &LocatorBundle,
  failing_aria_snapshot: &AriaNode,
) -> Vec<HealCandidate>;
```

Strict safety rules:
1. **Never heal assertions**: if `failed_action.category == "expect"` AND the target element WAS found (value/text/visibility mismatch rather than element missing), `rank_heal_candidates` MUST return an empty `Vec`.
2. **Weighted deterministic scoring**: exact `test_id` match (+0.45), exact `(role, accessible_name)` match (+0.35), same `parent_landmark` (+0.10), same `tag` / `input_type` / `href_path` (+0.10), penalized by -0.25 if multiple nodes match (non-unique). Only candidates with `confidence >= 0.65` and `unique_in_snapshot == true` are emitted.

### 3.2 MCP `trace_inspect` Tool (`crates/ferridriver-mcp/src/tools/trace.rs`)

Exposes `ferridriver-trace::TraceModel` over MCP so coding agents and `ferricheck` Incident / SuiteTriage agents can inspect `.zip` traces surgically with bounded token budgets (every response capped at 8 KiB):

```rust
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TraceInspectParams {
  /// Path to trace.zip (confined to script_root / artifacts_root / configured trace dir).
  pub path: String,
  /// Query mode: "summary" | "failures" | "action" | "network" | "console" | "heal_candidates".
  pub mode: String,
  /// Required when mode == "action".
  #[serde(default)]
  pub call_id: Option<String>,
  /// Optional baseline passing trace.zip path for mode == "heal_candidates".
  #[serde(default)]
  pub baseline_trace: Option<String>,
  /// Filter network requests (e.g. status >= 400 or URL substring).
  #[serde(default)]
  pub filter: Option<String>,
  #[serde(default)]
  pub limit: Option<usize>,
}
```

### 3.3 `ferridriver init --agents` (`crates/ferridriver-cli/src/commands/init_agents.rs`)

Extends `ferridriver init` with `--agents [claude|cursor|copilot|all]`, writing three opinionated agent prompts wired to `ferridriver mcp` (including `trace_inspect` and `webmcp_tools`):

| Agent | Generated Paths (`--agents all`) | Workflow & Constraints |
| --- | --- | --- |
| **Planner** | `.claude/agents/ferridriver-planner.md`, `.github/agents/ferridriver-planner.agent.md`, `.cursor/rules/ferridriver-planner.mdc` | Navigates target URL via `ferridriver mcp` (`navigate`, `snapshot`, `webmcp_tools`), writes structured Markdown scenarios to `specs/<flow>.plan.md` with explicit assertions and edge cases. Never writes credentials into plans. |
| **Generator** | `ferridriver-generator.{md,agent.md,mdc}` | Consumes `specs/<flow>.plan.md`, generates `@ferridriver/test` `.spec.ts` (or Gherkin `.feature` when `--bdd`), prefers `getByRole`/`getByLabel`/`getByTestId`, verifies every spec passes via `ferridriver test`. |
| **Healer** | `ferridriver-healer.{md,agent.md,mdc}` | Runs failing spec with `--trace on`, calls `trace_inspect(mode: "failures")` and `trace_inspect(mode: "heal_candidates")`, patches broken locators using live `snapshot`, **strictly prohibited from deleting or weakening `expect(...)` assertions**, re-verifies with `ferridriver test`. |

---

## 4. `ferricheck` Platform Wave 3 Subsystems

### 4.1 GitOps PR Remediation from Incident Agent

Allows the built-in Incident Agent (and SuiteTriage Agent) to open a pull request with a verified script/test fix directly in the customer's repository.

#### SQL Migration (`0237_git_integrations.sql`)

```sql
-- 0237_git_integrations.sql
CREATE TABLE project_git_integrations (
  id                uuid PRIMARY KEY,
  org_id            uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id        uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  provider          text NOT NULL CHECK (provider IN ('github', 'gitlab')),
  repo_owner        text NOT NULL,
  repo_name         text NOT NULL,
  default_branch    text NOT NULL DEFAULT 'main',
  api_base_url      text NOT NULL DEFAULT 'https://api.github.com',
  token_enc         bytea NOT NULL,          -- AES-256-GCM encrypted PAT or GitHub App installation token ref
  path_prefix       text NOT NULL DEFAULT '',
  enabled           boolean NOT NULL DEFAULT true,
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, provider, repo_owner, repo_name)
);

CREATE TABLE agent_git_prs (
  id                uuid PRIMARY KEY,
  org_id            uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id        uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  agent_run_id      uuid NOT NULL REFERENCES agent_runs(id) ON DELETE CASCADE,
  integration_id    uuid NOT NULL REFERENCES project_git_integrations(id) ON DELETE CASCADE,
  incident_id       uuid REFERENCES incidents(id) ON DELETE SET NULL,
  suite_run_id      uuid REFERENCES suite_runs(id) ON DELETE SET NULL,
  branch            text NOT NULL,
  pr_number         int4 NOT NULL,
  pr_url            text NOT NULL,
  title             text NOT NULL,
  state             text NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'merged', 'closed')),
  created_at        timestamptz NOT NULL DEFAULT now()
);
```

#### API Routes and Agent Tool (`crates/ferricheck-server/src/api/git_integrations.rs`, `src/gitops.rs`)

- `GET/POST/DELETE /api/v1/orgs/{org}/projects/{project}/git-integrations` (admin only; validates token scope against target repo on create).
- New agent tool `propose_git_pr`:
  - Inputs: `{ integrationId?, title, body, files: [{ path, content }], baseBranch?, incidentId?, suiteRunId? }`.
  - **Safety invariants**:
    1. Gated as `Class::Check`: under `Autonomy::Suggest`, stored as a reviewable diff proposal in `agent_proposals` until a human clicks Approve; under `Autonomy::Checks` or `Autonomy::Full`, opens the PR directly on a newly created branch `ferricheck/fix-<short-id>` (NEVER commits directly to `default_branch`).
    2. Rejects paths outside `path_prefix`, paths containing `..`, or changes exceeding 5 files / 128 KiB total.
    3. Secret scanner (`ferridriver-trace::redact`) runs over diff content before pushing to GitHub/GitLab API; aborts if any project secret value appears.
    4. Requires at least one passing `test_check` verification run ID in the agent run's history for check fixes before PR creation.

### 4.2 `Kind::SuiteTriage` Agent

Extends `crates/ferricheck-server/src/agent/mod.rs` (`Kind`) and `tools.rs`:

```rust
pub enum Kind {
  Author,
  Incident,
  SuiteTriage,
}
```

- **Default budget**: `Budget { turns: 20, minutes: 8, cents: 25 }`.
- **Scopes**: `[Scope::SuitesRead, Scope::SuitesWrite, Scope::ChecksRead, Scope::SessionsRun]`.
- **Tool surface (`SUITE_TRIAGE_MCP`)**: `get_suite_run`, `list_failing_tests`, `get_test`, `get_test_history`, `triage_suite_test` (`Class::Work`), `mute_test` (`Class::Check`), `list_change_events` (`Class::Read`), `trace_inspect` (`Class::Read`), `propose_git_pr` (`Class::Check`).
- **Behavior**:
  1. Groups failing tests in a `suite_run` by normalized error signature, failing HTTP endpoint, and failing locator.
  2. Cross-references recent `change_events` (within 2 hours) and 14-day test flake history.
  3. Writes structured triage rows into `suite_test_triage` (`category`: `product_bug | automation_bug | environment | flaky | to_investigate`, `note` citing evidence/cluster ID).
  4. For `automation_bug` with deterministic `HealCandidate` (`confidence >= 0.85`), proposes a GitOps PR via `propose_git_pr`. For chronic `flaky` tests (>= 3 flake flips in 7 days), creates a `mute_test` proposal.
- **SQL Migration (`0238_suite_triage_agent.sql`)**:
  ```sql
  ALTER TABLE projects
    ADD COLUMN agent_suite_triage boolean NOT NULL DEFAULT false;
  ALTER TABLE agent_runs DROP CONSTRAINT agent_runs_kind_check;
  ALTER TABLE agent_runs ADD CONSTRAINT agent_runs_kind_check
    CHECK (kind IN ('author', 'incident', 'suite_triage'));
  ALTER TABLE agent_runs
    ADD COLUMN suite_run_id uuid REFERENCES suite_runs(id) ON DELETE SET NULL;
  ```
- **API**: `POST /api/v1/orgs/{org}/projects/{project}/suites/runs/{suite_run}/triage-agent` (manual trigger) + automatic trigger on `suite_runs` transition to `failed` when `projects.agent_suite_triage = true`.

### 4.3 Deployment and Change Events API

Correlates deployments, feature-flag flips, and rollbacks with latency regressions, incidents, and suite failures.

#### SQL Migration (`0239_change_events.sql`)

```sql
-- 0239_change_events.sql
CREATE TABLE change_events (
  id              uuid PRIMARY KEY,        -- UUIDv7
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id      uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  environment_id  uuid REFERENCES environments(id) ON DELETE SET NULL,
  kind            text NOT NULL CHECK (kind IN ('deploy', 'rollback', 'feature_flag', 'config', 'infra')),
  service         text NOT NULL CHECK (length(service) BETWEEN 1 AND 128),
  version         text CHECK (version IS NULL OR length(version) <= 128),
  commit_sha      text CHECK (commit_sha IS NULL OR length(commit_sha) <= 64),
  commit_url      text CHECK (commit_url IS NULL OR (length(commit_url) <= 2000 AND commit_url ~ '^https?://')),
  author          text CHECK (author IS NULL OR length(author) <= 128),
  title           text NOT NULL CHECK (length(title) BETWEEN 1 AND 256),
  metadata        jsonb NOT NULL DEFAULT '{}',
  occurred_at     timestamptz NOT NULL DEFAULT now(),
  created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX change_events_project_occurred
  ON change_events (project_id, occurred_at DESC);
```

#### API Routes and CLI (`crates/ferricheck-server/src/api/change_events.rs`)

- `POST /api/v1/orgs/{org}/projects/{project}/change-events` (accepts `Idempotency-Key`, returns `201 Created`).
- `GET /api/v1/orgs/{org}/projects/{project}/change-events?from=&to=&kind=&service=&environment=&cursor=` (cursor-paginated).
- `DELETE /api/v1/orgs/{org}/projects/{project}/change-events/{id}`.
- `POST /api/v1/inbound/change-events/{token}` — lightweight webhook receiver for GitHub Actions `deployment_status`, Vercel, LaunchDarkly, and ArgoCD.
- CLI: `ferricheck change-event create --kind deploy --service api --version v2.14.0 --commit $GITHUB_SHA --title "Release 2.14.0"`.
- MCP tool `list_change_events` exposed to both external coding agents and built-in Incident / SuiteTriage agents.

### 4.4 Step-Level OTLP Spans and OTLP Metrics

Extends `crates/ferricheck-server/src/notify/otlp.rs` and `crates/ferricheck-server/src/api/observability.rs`.

#### Step-Level Child Spans

In `otlp::export_request(span: &RunSpan)`:
- Keep the existing root span (`spanId = root_span_id`, `traceId = trace_id`, `kind = SPAN_KIND_CLIENT`).
- Walk `report.detail.steps` recursively (and `report.detail.multistep` / `mcp` tool calls / `audit` categories), emitting up to `MAX_CHILD_SPANS = 128` child spans in the same `scopeSpans[0].spans` array:
  - `traceId`: identical to root span.
  - `parentSpanId`: parent step's `spanId` (or `root_span_id` for top-level steps).
  - `spanId`: deterministic 8-byte hash `SHA-256(run_id || step.id)[0..8]` (non-zero).
  - `startTimeUnixNano`: `report.started_at + step.start_ms`.
  - `endTimeUnixNano`: `start + step.duration_ms`.
  - Attributes: `ferricheck.step.id`, `ferricheck.step.category`, `ferricheck.step.status`, `code.lineno` (when `step.line` present).
  - On `StepStatus::Failed`: `status: { code: 2, message: error.message }`.

#### OTLP Metrics Export (`POST {endpoint}/v1/metrics`)

Adds opt-in `export_metrics: bool` and `export_step_spans: bool` to `OtlpSettings` / `OtlpInput` (`0240_otlp_metrics.sql` adds `otlp_export_metrics boolean NOT NULL DEFAULT false` and `otlp_export_step_spans boolean NOT NULL DEFAULT true` to `organizations`).

Emits standard OTLP/HTTP JSON `ExportMetricsServiceRequest` via the existing `outbox` delivery pipeline (retried on 408/429/5xx, rejected on other 4xx):

| Metric Name | OTLP Type | Unit | Attributes |
| --- | --- | --- | --- |
| `ferricheck.check.runs` | Sum (monotonic) | `1` | `check.id`, `check.name`, `check.kind`, `project`, `location`, `status` |
| `ferricheck.check.duration_ms` | Gauge | `ms` | `check.id`, `check.name`, `check.kind`, `location` |
| `ferricheck.check.up` | Gauge (`1` passed/degraded, `0` failed) | `1` | `check.id`, `check.name`, `location` |
| `ferricheck.web_vitals.lcp_ms` | Gauge | `ms` | `check.id`, `location` (and sibling `fcp_ms`, `cls`, `inp_ms`, `ttfb_ms`) |
| `ferricheck.audit.score` | Gauge (`0..100`) | `1` | `check.id`, `category` (`performance`/`accessibility`/`best_practices`/`seo`/`security`) |
| `ferricheck.llm.ttft_ms` / `tokens_per_sec` | Gauge | `ms` / `1` | `check.id`, `model` |
| `ferricheck.slo.budget_remaining_ratio` | Gauge | `1` | `slo.id`, `slo.name`, `project` |

### 4.5 Persisted SLOs with Multi-Window Burn-Rate Alerts

Today `crates/ferricheck-server/src/api/reports.rs` computes ad-hoc SLA reports on demand without persisted targets or error-budget burn-rate alerting.

#### SQL Migration (`0241_slos.sql`)

```sql
-- 0241_slos.sql
CREATE TABLE slos (
  id                    uuid PRIMARY KEY,
  org_id                uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id            uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name                  text NOT NULL CHECK (length(name) BETWEEN 1 AND 128),
  description           text NOT NULL DEFAULT '',
  sli_type              text NOT NULL CHECK (sli_type IN ('availability', 'latency')),
  target_ratio          double precision NOT NULL CHECK (target_ratio > 0.0 AND target_ratio < 1.0),
  latency_threshold_ms  int4 CHECK (
                          (sli_type = 'latency' AND latency_threshold_ms > 0)
                          OR (sli_type = 'availability' AND latency_threshold_ms IS NULL)
                        ),
  window_days           int2 NOT NULL CHECK (window_days IN (7, 28, 30, 90)),
  selector              jsonb NOT NULL,   -- { checkIds: [...], tags: [...], locationIds: [...] }
  burn_rate_rules       jsonb NOT NULL,   -- array of BurnRateRule
  paused                boolean NOT NULL DEFAULT false,
  created_at            timestamptz NOT NULL DEFAULT now(),
  updated_at            timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX slos_project ON slos (project_id);

CREATE TABLE slo_alert_states (
  slo_id                uuid NOT NULL REFERENCES slos(id) ON DELETE CASCADE,
  rule_name             text NOT NULL,
  firing                boolean NOT NULL DEFAULT false,
  long_burn_rate        double precision NOT NULL DEFAULT 0.0,
  short_burn_rate       double precision NOT NULL DEFAULT 0.0,
  fired_at              timestamptz,
  resolved_at           timestamptz,
  incident_id           uuid REFERENCES incidents(id) ON DELETE SET NULL,
  updated_at            timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (slo_id, rule_name)
);
```

#### Multi-Window Burn-Rate Evaluation (`crates/ferricheck-server/src/engine/slos.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BurnRateRule {
  pub name: String,                 // e.g. "fast_burn" | "slow_burn"
  pub severity: String,             // "critical" | "warning"
  pub long_window_minutes: u32,     // e.g. 60 (1h) or 360 (6h)
  pub short_window_minutes: u32,    // e.g. 5 (5m) or 30 (30m)
  pub burn_rate_threshold: f64,     // e.g. 14.4 or 6.0
  /// Minimum judged runs in long window before firing (avoids noise on low-frequency checks).
  #[serde(default = "default_min_samples")]
  pub min_samples: u32,             // default 10
}
```

Default rules created with every new SLO (Google SRE workbook Chapter 5):
- `fast_burn` (`critical`): `long = 60m`, `short = 5m`, `burn_rate >= 14.4` (consumes 2% of 30-day error budget in 1 hour).
- `slow_burn` (`warning`): `long = 360m`, `short = 30m`, `burn_rate >= 6.0` (consumes 5% of 30-day error budget in 6 hours).

Evaluation formula:
- `error_budget = 1.0 - target_ratio` (e.g. `0.001` for 99.9%).
- For `availability`: `bad_ratio(W) = failed_runs_excluding_maintenance(W) / total_judged_runs_excluding_maintenance(W)`.
- For `latency`: `bad_ratio(W) = runs_exceeding_threshold(W) / total_judged_runs_excluding_maintenance(W)`.
- `burn_rate(W) = bad_ratio(W) / error_budget`.
- Rule fires iff `burn_rate(long_window) >= threshold AND burn_rate(short_window) >= threshold AND samples(long_window) >= min_samples`.
- **Query efficiency**: runs every 60 s via `FOR UPDATE SKIP LOCKED` across replicas. Full `window_days` budget reads `check_stats_hourly`; sub-hour `short_window` (5 m / 30 m) queries the current weekly partition of `runs` by `(check_id, started_at >= now() - interval)` so burn-rate alerts detect fast outages within 60 seconds rather than waiting for hourly rollup boundaries.
- Firing a rule routes through existing `notify::alerts` (`alert_routes` matching `slo` events and severity) and optionally opens an incident linked to `slo_alert_states.incident_id`.

#### API Routes (`crates/ferricheck-server/src/api/slos.rs`)

- `GET/POST /api/v1/orgs/{org}/projects/{project}/slos`
- `GET/PATCH/DELETE /api/v1/orgs/{org}/projects/{project}/slos/{slo}`
- `GET /api/v1/orgs/{org}/projects/{project}/slos/{slo}/status` — returns `{ currentSli, targetRatio, errorBudgetTotalMinutes, errorBudgetRemainingRatio, errorBudgetRemainingMinutes, burnRates: [{ rule, firing, longBurnRate, shortBurnRate }], burnDownDaily: [...] }`.

### 4.6 Exposing `ferridriver`'s Managed Android and iOS Runners

`ferridriver` already implements `Android` (`crates/ferridriver/src/android.rs`, `AndroidOptions`, managed emulators, `AndroidDevice`, `AndroidWebView`) and `IosOptions` (`crates/ferridriver/src/ios.rs`, `simctl` managed CoreSimulator devices on macOS). Wave 3 wires them into `ferricheck`'s capability scheduler, runner, and browser check config.

#### Core Types and Protocol (`crates/ferricheck-core/src/mobile.rs`, `protocol.rs`)

Bump `PROTOCOL_VERSION` from `6` to `7`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum MobilePlatform {
  Android,
  Ios,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum MobileRuntime {
  Emulator,
  Simulator,
  RealDevice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MobileCapability {
  pub platform: MobilePlatform,
  pub runtime: MobileRuntime,
  /// AVD / simulator device model (e.g. "pixel_7", "iPhone 16").
  pub model: String,
  /// OS version / API level (e.g. "34", "18.2").
  pub os_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MobileTarget {
  pub platform: MobilePlatform,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub runtime: Option<MobileRuntime>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub os_version: Option<String>,
  /// Android browser/WebView package (default: "com.android.chrome").
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub package: Option<String>,
}
```

- `ResourceSlots` adds `#[serde(default)] pub mobile: Slot`.
- `Resource` adds `Mobile` (a mobile job consumes 1 `mobile` slot + 1 `cpu` slot).
- `Capabilities` adds `#[serde(default)] pub mobile_devices: Vec<MobileCapability>`.
- `Requirements` adds `#[serde(default, skip_serializing_if = "Option::is_none")] pub mobile: Option<MobileTarget>`.
- `BrowserConfig` and `SessionTask` add `#[serde(default, skip_serializing_if = "Option::is_none")] pub mobile: Option<MobileTarget>`.

#### Runner Configuration and Lifecycle (`crates/ferricheck-runner/src/mobile/`)

```text
ferricheck runner
  --mobile-concurrency <N>         Number of concurrent mobile emulators/simulators (default 0)
  --android-avds <LIST>            Advertised Android AVD specs (e.g. pixel_7:34)
  --ios-simulators <LIST>          Advertised iOS simulator specs on macOS (e.g. "iPhone 16:18.2")
```

- **Startup probe**: verifies KVM/emulator binary (`ferridriver doctor --android`) on Linux or `xcrun simctl` (`ferridriver doctor --ios`) on macOS before advertising `mobile_devices`.
- **Execution**: passes `[test.browser.android]` or `[test.browser.ios]` in the generated `ferridriver.toml`, delegating boot, loopback proxy aliasing (`10.0.2.2` on Android emulator), download fetching, and guaranteed teardown (`IosOwner::close()` / emulator shutdown) to `ferridriver`.
- **SQL Migration (`0242_mobile_capabilities.sql`)**:
  ```sql
  ALTER TABLE jobs
    ADD COLUMN req_mobile_platform text CHECK (req_mobile_platform IS NULL OR req_mobile_platform IN ('android', 'ios')),
    ADD COLUMN req_mobile_model text;
  ```
  Updates `job_matches` and `job_shape` in `claim_candidates` so mobile jobs are strictly matched to runners advertising the requested platform/model and never stall non-mobile runner pools.

---

## 5. Wave 3 Verification Plan

1. **AI-era check executors**:
   - `kind: mcp`: integration test against an in-process `rmcp` Streamable-HTTP server verifying OAuth RFC 9728 401 challenge + discovery, baseline digest pinning, added/removed/changed tool JSON Pointer diffs, and `tools/call` assertions.
   - `kind: llm`: integration test against a mock SSE server simulating exact inter-token delays (asserting TTFT, tokens/sec, stall abort, JSON Schema validation, and server-side sampled judge metering).
   - `kind: webmcp`: test against local HTML page registering `document.modelContext` + `<form toolname>` tools, verifying annotation rules and consequential block by default.
2. **Web Bot Auth (RFC 9421)**:
   - Cross-engine signature test (Chromium, Firefox, WebKit, HTTP check): local HTTP echo server verifies `Signature-Input`, `Signature`, and `Signature-Agent` against public JWK fetched from `/.well-known/http-message-signatures-directory`.
   - Redirect test: 302 redirect from allowlisted host to non-allowlisted host strips `Signature*` headers; 302 between two allowlisted hosts re-signs `@authority` for the second host.
   - Key rotation test: `active` + `retiring` both verify; `revoked` fails verification immediately.
3. **Deterministic healing, `trace_inspect`, `init --agents`**:
   - Fixture test renaming CSS IDs/classes while keeping semantic role/label: `rank_heal_candidates` returns unique locator with `confidence >= 0.85`.
   - Assertion-failure fixture (`expect(h1).toHaveText('Wrong')`): `rank_heal_candidates` returns `[]`.
   - `trace_inspect` MCP test: verify every mode stays under 8 KiB and respects path confinement.
   - `ferridriver init --agents all`: verify generated agent files and non-clobbering without `--force`.
4. **Platform Wave 3**:
   - GitOps PR test: mock GitHub API verifies branch creation `ferricheck/fix-*`, PR creation, secret redaction refusal, and refusal to push to `main`.
   - `Kind::SuiteTriage`: seeded failing suite run with 5 failures (3 sharing one 502 endpoint, 1 broken locator, 1 chronic flake) verifies clustered triage rows in `suite_test_triage` within budget.
   - Change events: CRUD, inbound webhook ingestion, and time-window query returned to Incident Agent.
   - OTLP v2: unit + mock-collector tests asserting `parentSpanId` tree integrity for nested `Step`s and valid `ExportMetricsServiceRequest` metric names/units.
   - SLO burn-rate evaluator: time-mocked test inserting failing runs in the last 5 m / 1 h triggers `fast_burn` alert, suppresses duplicate alerts while firing, and auto-resolves once short window recovers.
   - Mobile scheduler: `crates/ferricheck-server/tests/dispatch.rs` test verifying Android/iOS jobs claim only on runners advertising matching `MobileCapability` and fail as unrunnable after 30 s when no mobile runner exists.
