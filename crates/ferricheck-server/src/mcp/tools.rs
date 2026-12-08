//! MCP tool router definitions. Every tool forwards to the HTTP API through
//! the helpers in [`super::client`].

use std::time::Duration;

use base64::Engine as _;
use http::Method;
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Resource};
use rmcp::{tool, tool_router};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::client::{
  Failure, NO_CAPACITY_RETRY, SESSION_END_WAIT, answer, brief_job, is_valid_artifact_name, items,
  percent_encode_path_segment, plain, query, session_settled, window_body, with_query,
};
use super::params::{
  AddFollowUp, AnswerSessionHumanRequest, ApproveAgentAction, CheckHistory, CommentOnIncident, ConnectSession,
  ControlSession, CreateBrowserProfile, CreateChangeEvent, CreateCheck, CreateEnvironment, CreateOverride,
  CreateProject, CreateSession, CreateShareLink, CreateSlo, DEFAULT_HUMAN_WAIT_SECONDS, DeleteCheck, DeleteVariable,
  Deploy, ExportSession, ExtendSession, FailingTests, GeolocationInput, GetAgentRun, GetRunNetwork, GetRunScreenshot,
  GetSessionEvidence, Id, InProject, ListAgentRuns, ListChangeEvents, ListChecks, ListDeliveries, ListFollowUps,
  ListIncidents, ListLocations, ListOrgIncidents, ListRuns, ListSessions, ListSuiteRuns, ListSuiteTests, ListSuites,
  ListVariables, MAX_HUMAN_WAIT_SECONDS, MAX_TOOL_WAIT_SECONDS, MergeVisualBaselines, MoveChecks, MuteCheck, MuteTest,
  OpenIncident, PostStatusUpdate, ProfileByName, PublishIncident, RejectAgentAction, RenameEnvironment, RequestHuman,
  ResolveIncident, ReviewVisualChanges, RevokeBotAuthKey, RotateBotAuthKey, RouteFields, RunCheck, RunSuiteFiles,
  SessionDiagnostics, SessionExtract, SessionRunBdd, SessionRunScript, SessionScreenshot, SessionSearchPage,
  SessionSnapshot, SessionWebMcpCall, SessionWebMcpTools, SetVariable, StartAgentRun, StartSuiteRun, StatusPageRef,
  TestCheck, TriggerChecks, UnmuteTest, UpdateCheck, UpdateIncident, UpdateRoute, UpdateWindow, ViewportInput,
  VisualChanges, WaitFor, WindowFields, WritePostmortem,
};
use super::schema::{
  check_overview, check_summaries, check_toggle, deleted, muted, output, output_items, output_shape, queued_test,
  run_network_summary, run_screenshot_meta, session_command_result, session_evidence, status_page_detail,
  tunnel_detail,
};
use super::{Mcp, NamedOrg, endpoint};

#[tool_router(vis = "pub(super)")]
impl Mcp {
  #[tool(
    description = "List a project's checks, worst first, with their current status and last-day uptime; page on with cursor set to the nextCursor answered.",
    output_schema = check_summaries(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListChecks>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = with_query(
          format!("{base}/checks"),
          &[
            ("status", p.status.clone()),
            ("q", p.q.clone()),
            ("limit", p.limit.map(|limit| limit.to_string())),
            ("cursor", p.cursor.clone()),
          ],
        );
        let page = self.call(&parts, Method::GET, &path, None).await?;
        let summary: Vec<Value> = page["items"]
          .as_array()
          .into_iter()
          .flatten()
          .map(|c| json!({ "id": c["id"], "name": c["name"], "kind": c["kind"], "status": c["status"], "uptime24h": c["uptime24h"], "openIncident": c["openIncident"] }))
          .collect();
        Ok(json!({ "items": summary, "nextCursor": page["nextCursor"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "A check's definition, per-location state, last-day stats and recent runs.",
    output_schema = check_overview(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let base = format!("{base}/checks/{}", p.id);
        let check = self.call(&parts, Method::GET, &base, None).await?;
        let stats = self
          .call(&parts, Method::GET, &format!("{base}/stats?window=24h"), None)
          .await?;
        let runs = self
          .call(&parts, Method::GET, &format!("{base}/runs?limit=10"), None)
          .await?;
        Ok(json!({ "check": check, "stats24h": stats["total"], "recentRuns": runs["items"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "Run a check now from each of its locations; returns the queued job ids. wait_for_job waits for one.",
    output_schema = output("Queued"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn run_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RunCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/checks/{}/run", p.id),
            Some(json!({})),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's runs, or one check's, newest first: each run's check, location, status, error, duration and trigger. Filter by status (failures for failed and error runs), flaky runs or a location; page back with before set to the nextCursor answered. get_run gives one run in full. Every run is kept for the detail term (30 days unless the server keeps them longer); past it the pages hold the failures and the runs either side of each change of status, and get_check_history gives the check's hours.",
    output_schema = output_shape(json!({
      "type": "object",
      "required": ["items"],
      "properties": {
        "items": { "type": "array", "items": { "$ref": "#/components/schemas/RunSummary" } },
        "nextCursor": { "type": ["string", "null"], "description": "Pass as before for the next page; null at the end." },
      },
    })),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_runs(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListRuns>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = match &p.check_id {
          Some(check) => format!("{base}/checks/{check}/runs"),
          None => format!("{base}/runs"),
        };
        let path = with_query(
          path,
          &[
            ("status", p.status.clone()),
            ("flaky", p.flaky.map(|flaky| flaky.to_string())),
            ("location", p.location_id.clone()),
            ("limit", p.limit.map(|limit| limit.to_string())),
            ("before", p.before.clone()),
          ],
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "A check's history hour by hour, newest first, kept for its organization's run retention: judged runs, failures, degraded and flaky runs, uptime, p50, p95 and p99 latency, and runs not judged. Starts where list_runs stops holding every run unless before says otherwise; page back with before set to the nextCursor answered.",
    output_schema = output_shape(json!({
      "type": "object",
      "required": ["items"],
      "properties": {
        "items": { "type": "array", "items": { "$ref": "#/components/schemas/HistoryHour" } },
        "nextCursor": { "type": ["string", "null"], "description": "Pass as before for the next page; null at the end." },
      },
    })),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_check_history(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CheckHistory>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = with_query(
          format!("{base}/checks/{}/history", p.check_id),
          &[
            ("location", p.location_id.clone()),
            ("limit", p.limit.map(|limit| limit.to_string())),
            ("before", p.before.clone()),
          ],
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "A run's full result: error, assertions or test outcomes, timings and any AI diagnosis. A response's body comes cut to 2 KB, and a hop's headers are left empty where they are the response's own. values says what it read: its environment and, for each name, where the value came from (source test, check, environment, project or organization; none when nothing defined it, which leaves the run not judged with cause configuration), which version, and a plain value, never a secret's. Its artifacts (trace, video, screenshots, network log) come as links to fetch with the same API key.",
    output_schema = output("Run"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let owner = format!("{base}/runs/{}", p.id);
        let mut run = self.call(&parts, Method::GET, &owner, None).await?;
        brief_job(&mut run);
        let links = self.links(&mut run, &owner);
        Ok((run, links))
      }
      .await,
    )
  }

  #[tool(
    description = "One-call root-cause bundle for a run: consecutive failures, failingSince, last passing run, structural diff since last pass, variable/secret value changes, simultaneous sibling runs at other locations, and retry attempts.",
    output_schema = output("RunContext"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_run_context(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/runs/{}/context", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A run's captured HTTP network requests and page console lines. Pass failed_only: true to focus on failing requests (status >= 400 or network error) and limit (default 30, max 200) to keep context lean.",
    output_schema = run_network_summary(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_run_network(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<GetRunNetwork>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let log = self
          .call(&parts, Method::GET, &format!("{base}/runs/{}/network", p.id), None)
          .await?;
        let limit = usize::try_from(p.limit.unwrap_or(30).clamp(1, 200)).unwrap_or(30);
        let all_entries = log["entries"].as_array().cloned().unwrap_or_default();
        let total_entries = all_entries.len();
        let failed_entries = all_entries.iter().filter(|e| is_failed_network_entry(e)).count();
        let filtered: Vec<Value> = if p.failed_only {
          all_entries.into_iter().filter(is_failed_network_entry).collect()
        } else {
          all_entries
        };
        let truncated = filtered.len() > limit;
        let entries: Vec<Value> = filtered.into_iter().take(limit).collect();
        let all_console = log["console"].as_array().cloned().unwrap_or_default();
        let console: Vec<Value> = if p.failed_only {
          all_console
            .into_iter()
            .filter(|line| matches!(line["level"].as_str(), Some("error" | "warning")))
            .take(limit)
            .collect()
        } else {
          all_console.into_iter().take(limit).collect()
        };
        let frames_count = log["frames"].as_array().map_or(0, Vec::len);
        Ok(json!({
          "entries": entries,
          "totalEntries": total_entries,
          "failedEntries": failed_entries,
          "truncated": truncated,
          "console": console,
          "framesCount": frames_count,
        }))
      }
      .await,
    )
  }

  #[tool(
    description = "Fetch a run's failure screenshot (or a named image artifact from get_run) in-process and return it inline as an image content block. Works seamlessly over OAuth without needing a separate authenticated HTTP fetch.",
    output_schema = run_screenshot_meta(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_run_screenshot(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<GetRunScreenshot>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let artifact_name = if let Some(name) = p.name {
          if !is_valid_artifact_name(&name) {
            return Err(Failure {
              field: Some("name".to_owned()),
              ..Failure::new("invalid", "artifact name must be a plain filename")
            });
          }
          name
        } else {
          let run = self
            .call(&parts, Method::GET, &format!("{base}/runs/{}", p.id), None)
            .await?;
          pick_screenshot_artifact(&run).ok_or_else(|| {
            Failure::new(
              "not_found",
              "this run has no screenshot artifact; check get_run's artifacts list",
            )
          })?
        };
        let encoded = percent_encode_path_segment(&artifact_name);
        let path = format!("{base}/runs/{}/artifacts/{encoded}", p.id);
        let (bytes, mime_type) = self.fetch_bytes(&parts, &path).await?;
        let mime = ensure_image_mime(&artifact_name, &p.id, &encoded, &mime_type)?;
        let encoded_image = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let meta = json!({
          "runId": p.id,
          "name": artifact_name,
          "mimeType": mime,
          "sizeBytes": bytes.len(),
        });
        Ok((meta, vec![ContentBlock::image(encoded_image, mime)]))
      }
      .await,
    )
  }

  #[tool(
    description = "What a check's next run would read for each name its definition reads: where each value comes from (source test, check, environment, project or organization; none when nothing defines it), its kind and version, a plain value, and changed when its last run read something else. Look here when a check broke after a value changed.",
    output_schema = output("CheckValues"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_check_values(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/checks/{}/values", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Ask the model what went wrong with a failed run: users affected (app_regression), the check out of date (check_drift, with the repaired script for a browser check), network or flaky, citing the evidence. The answer is kept on the run, so asking again returns it; the run that opens an incident is diagnosed without asking. Each answer counts against the organization's monthly AI allowance, and once it is spent the call is refused with ai_allowance_spent.",
    output_schema = output("Diagnosis"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn diagnose_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/runs/{}/diagnose", p.id);
        self.call(&parts, Method::POST, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "List a project's incidents, newest first.",
    output_schema = output_items("Incident"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_incidents(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListIncidents>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!(
          "{base}/incidents{}",
          query(&[("status", p.status.as_deref()), ("q", p.search.as_deref())])
        );
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "An incident with its timeline.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}", p.id);
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Acknowledge an open incident, telling the team and PagerDuty someone is on it.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = true)
  )]
  async fn acknowledge_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/acknowledge", p.id);
        self.call(&parts, Method::POST, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Close an incident by hand, as fixed or, with not_an_incident, as a false alarm. If the check still fails, its next failures open a new one.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = true)
  )]
  async fn resolve_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ResolveIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/resolve", p.id);
        let resolution = if p.not_an_incident { "not_an_incident" } else { "fixed" };
        self
          .call(
            &parts,
            Method::POST,
            &path,
            Some(json!({ "note": p.note, "resolution": resolution })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Open an incident by hand, for a problem no check caught yet. It alerts like any other and stays open until resolved.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn open_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<OpenIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({
          "title": p.title,
          "checkId": p.check_id,
          "severity": p.severity,
          "assigneeId": p.assignee_id,
          "note": p.note,
        });
        self
          .call(&parts, Method::POST, &format!("{base}/incidents"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Rename an incident, change its severity or assignee, or attach it to another open incident (one outage, \
                   several failing checks). Each change lands on its timeline.",
    output_schema = output("IncidentDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = serde_json::Map::new();
        if let Some(title) = p.title {
          body.insert("title".to_owned(), json!(title));
        }
        if let Some(severity) = p.severity {
          body.insert("severity".to_owned(), json!(severity));
        }
        if p.unassign {
          body.insert("assigneeId".to_owned(), Value::Null);
        } else if let Some(assignee) = p.assignee_id {
          body.insert("assigneeId".to_owned(), json!(assignee));
        }
        if p.detach {
          body.insert("parentId".to_owned(), Value::Null);
        } else if let Some(parent) = p.parent_id {
          body.insert("parentId".to_owned(), json!(parent));
        }
        let path = format!("{base}/incidents/{}", p.id);
        self.call(&parts, Method::PATCH, &path, Some(Value::Object(body))).await
      }
      .await,
    )
  }

  #[tool(
    description = "Add an update for the team to an incident's timeline. It stays internal: customers read status reports.",
    output_schema = output("IncidentEvent"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn comment_on_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CommentOnIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/comments", p.id);
        self
          .call(&parts, Method::POST, &path, Some(json!({ "body": p.body })))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The organization's status pages: address (slug), title, whether published, how many components.",
    output_schema = output_items("StatusPage"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_status_pages(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let pages = self.every(&parts, &format!("/api/v1/orgs/{org}/status-pages")).await?;
        Ok(items(pages))
      }
      .await,
    )
  }

  #[tool(
    description = "A status page with its components (what each shows now and the checks it follows) and the reports open on it, drafts included.",
    output_schema = status_page_detail(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_status_page(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<StatusPageRef>,
  ) -> CallToolResult {
    plain(
      async {
        let (base, page) = self.status_page(&parts, &p.page).await?;
        let components = self.every(&parts, &format!("{base}/components")).await?;
        let reports = self
          .call(&parts, Method::GET, &format!("{base}/reports?open=true"), None)
          .await?;
        Ok(json!({ "page": page, "components": components, "reports": reports["items"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "Tell customers about an incident: write a status report on a page, linked to the incident, naming what each component suffers. Subscribers are told unless notify is false; draft keeps it for a person to publish.",
    output_schema = output("StatusReportDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn publish_incident(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<PublishIncident>,
  ) -> CallToolResult {
    plain(
      async {
        let project = self.in_project(&parts, &p.project).await?;
        let incident = self
          .call(&parts, Method::GET, &format!("{project}/incidents/{}", p.id), None)
          .await?;
        let (base, _) = self.status_page(&parts, &p.page).await?;
        let components = self.impacts(&parts, &base, &p.components).await?;
        let body = json!({
          "title": p.title.unwrap_or_else(|| incident["title"].as_str().unwrap_or_default().to_owned()),
          "state": p.state,
          "message": p.message,
          "components": components,
          "incidentIds": [incident["id"]],
          "notify": p.notify.unwrap_or(true),
          "draft": p.draft,
        });
        self
          .call(&parts, Method::POST, &format!("{base}/reports"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Post an update to a status report: its new state, what customers should know, and what each component suffers now. resolved closes it.",
    output_schema = output("StatusReportDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn post_status_update(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<PostStatusUpdate>,
  ) -> CallToolResult {
    plain(
      async {
        let (base, _) = self.status_page(&parts, &p.page).await?;
        let mut body = json!({ "state": p.state, "message": p.message, "notify": p.notify.unwrap_or(true) });
        if let Some(components) = &p.components {
          body["components"] = Value::Array(self.impacts(&parts, &base, components).await?);
        }
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/reports/{}/updates", p.report),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "An incident's postmortem: its Markdown document and state (none until started, with the template as body), key timeline events, follow-ups, and the status reports its public postmortem went to.",
    output_schema = output("Postmortem"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_postmortem(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::GET,
            &format!("{base}/incidents/{}/postmortem", p.id),
            None,
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Write an incident's postmortem from its timeline and runs: the whole Markdown document and its state. A completed one is reopened as draft or in_review first.",
    output_schema = output("Postmortem"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn write_postmortem(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WritePostmortem>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/incidents/{}/postmortem", p.id);
        let public = match p.public_body {
          Some(public) => public,
          None => self.call(&parts, Method::GET, &path, None).await?["publicBody"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        };
        self
          .call(
            &parts,
            Method::PUT,
            &path,
            Some(json!({ "body": p.body, "state": p.state, "publicBody": public })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Follow-ups of incidents across the projects the credentials reach: open ones first, soonest due first.",
    output_schema = output_items("FollowUp"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_follow_ups(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListFollowUps>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut pairs: Vec<(&str, Option<&str>)> = vec![("state", p.state.as_deref())];
        pairs.extend(p.projects.iter().map(|project| ("project", Some(project.as_str()))));
        let page = self
          .call(
            &parts,
            Method::GET,
            &format!("/api/v1/orgs/{org}/follow-ups{}", query(&pairs)),
            None,
          )
          .await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "Add a follow-up to an incident: something the team will change, with an owner and a due date.",
    output_schema = output_items("FollowUp"),
    annotations(
      read_only_hint = false,
      destructive_hint = false,
      idempotent_hint = false,
      open_world_hint = false
    )
  )]
  async fn add_follow_up(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<AddFollowUp>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let added = self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/incidents/{}/follow-ups", p.id),
            Some(json!({ "title": p.title, "ownerId": p.owner_id, "dueOn": p.due_on })),
          )
          .await?;
        Ok(items(added))
      }
      .await,
    )
  }

  #[tool(
    description = "Create a check. Try the definition with test_check first; the first run starts at once.",
    output_schema = output("Check"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn create_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/checks"),
            Some(p.check.0),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Change a check's settings. Fields left out keep their value; `config` keys are merged into the current config. Validated exactly as an edit in the web app.",
    output_schema = output("Check"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateCheck>,
  ) -> CallToolResult {
    let UpdateCheck { id, config, .. } = &p;
    plain(
      self
        .update(&parts, &p.project, id, |input| {
          let fields = [
            ("version", p.version.map(Value::from)),
            ("name", p.name.clone().map(Value::from)),
            (
              "environmentId",
              p.environment_id
                .clone()
                .map(|id| if id.is_empty() { Value::Null } else { Value::from(id) }),
            ),
            (
              "tunnelId",
              p.tunnel_id
                .clone()
                .map(|id| if id.is_empty() { Value::Null } else { Value::from(id) }),
            ),
            (
              "variables",
              p.variables
                .clone()
                .map(|values| Value::Object(values.into_iter().map(|(k, v)| (k, Value::from(v))).collect())),
            ),
            ("enabled", p.enabled.map(Value::from)),
            ("intervalSeconds", p.interval_seconds.map(Value::from)),
            ("timeoutMs", p.timeout_ms.map(Value::from)),
            ("retries", p.retries.map(Value::from)),
            ("degradedMs", p.degraded_ms.map(Value::from)),
            ("failureThreshold", p.failure_threshold.map(Value::from)),
            ("recoveryThreshold", p.recovery_threshold.map(Value::from)),
            ("retryDelaySeconds", p.retry_delay_seconds.map(Value::from)),
            ("retryBackoff", p.retry_backoff.clone().map(Value::from)),
            ("retryElsewhere", p.retry_elsewhere.map(Value::from)),
            ("severity", p.severity.clone().map(Value::from)),
            ("locationQuorum", p.location_quorum.map(Value::from)),
            ("runStrategy", p.run_strategy.clone().map(Value::from)),
            ("tags", p.tags.clone().map(Value::from)),
            ("locations", p.locations.clone().map(Value::from)),
            ("runnerLabels", p.runner_labels.clone().map(Value::from)),
          ];
          for (field, value) in fields {
            if let Some(value) = value {
              input[field] = value;
            }
          }
          if let (Some(changes), Some(current)) = (config, input["config"].as_object_mut()) {
            for (key, value) in changes {
              if value.is_null() {
                current.remove(key);
              } else {
                current.insert(key.clone(), value.clone());
              }
            }
          }
        })
        .await,
    )
  }

  #[tool(
    description = "Pause a check: it stops running until resumed.",
    output_schema = check_toggle(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn pause_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      self
        .update(&parts, &p.project, &p.id, |input| input["enabled"] = Value::Bool(false))
        .await,
    )
  }

  #[tool(
    description = "Resume a paused check; it runs again at once.",
    output_schema = check_toggle(),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = true)
  )]
  async fn resume_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      self
        .update(&parts, &p.project, &p.id, |input| input["enabled"] = Value::Bool(true))
        .await,
    )
  }

  #[tool(
    description = "Silence a check's notifications for a while. It keeps running and recording.",
    output_schema = muted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn mute_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MuteCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let until = p
          .minutes
          .filter(|minutes| *minutes > 0)
          .map(|minutes| chrono::Utc::now() + chrono::Duration::minutes(i64::from(minutes)));
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/checks/{}/mute", p.id),
            Some(json!({ "until": until, "reason": p.reason })),
          )
          .await?;
        Ok(json!({ "id": p.id, "mutedUntil": until, "muteReason": p.reason }))
      }
      .await,
    )
  }

  #[tool(
    description = "Run an unsaved definition once from one location, without saving it. Returns a job id; wait_for_job returns its result.",
    output_schema = queued_test(),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn test_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<TestCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = p.definition.0;
        if !body.is_object() {
          return Err(Failure::new("invalid", "definition is an object with kind and config"));
        }
        body["locationId"] = Value::from(p.location_id);
        body["environmentId"] = p.environment_id.map_or(Value::Null, Value::from);
        if let Some(tunnel_id) = p.tunnel_id {
          body["tunnelId"] = if tunnel_id.is_empty() {
            Value::Null
          } else {
            Value::from(tunnel_id)
          };
        }
        body["timeoutMs"] = p.timeout_ms.map_or(Value::Null, Value::from);
        body["env"] = p
          .env
          .into_iter()
          .map(|(name, value)| json!({ "name": name, "value": value }))
          .collect();
        let queued = self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/checks/test"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await?;
        Ok(json!({ "jobId": queued["id"] }))
      }
      .await,
    )
  }

  #[tool(
    description = "A job's state, at once. A test's `result` holds its report once `status` is `done`, a response's body cut to 2 KB and a hop's headers left empty where they are the response's own; a run job points at its run. To wait for it, use wait_for_job.",
    output_schema = output("JobView"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_job(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut job = self
          .call(&parts, Method::GET, &format!("{base}/jobs/{}", p.id), None)
          .await?;
        brief_job(&mut job);
        Ok(self.job_links(&base, job))
      }
      .await,
    )
  }

  #[tool(
    description = "Wait until a job is `done` or `cancelled`, up to timeout_seconds (30 by default, at most 120), and return it as get_job does. The server holds the call and answers the moment the job finishes; if `status` is still `queued` or `leased`, call again.",
    output_schema = output("JobView"),
    annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn wait_for_job(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WaitFor>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/jobs/{}", p.id);
        let mut job = self
          .wait(&parts, &path, p.timeout_seconds, |job| {
            matches!(job["status"].as_str(), Some("done" | "cancelled"))
          })
          .await?;
        brief_job(&mut job);
        Ok(self.job_links(&base, job))
      }
      .await,
    )
  }

  #[tool(
    description = "Run many of a project's checks now as one batch, by tags (a check needs all of them) or ids, or all of them, from every location or some. Paused checks run only when listed by id. wait_for_batch returns the verdict.",
    output_schema = output("Batch"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn trigger_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<TriggerChecks>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "tags": p.tags, "checks": p.checks, "all": p.all, "locations": p.locations });
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/batches"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A batch's verdict, at once: `pending` until every run settles, then `passed` or `failed`, with each run's status and error. To wait for it, use wait_for_batch.",
    output_schema = output("Batch"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_batch(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/batches/{}", p.id);
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Wait until every run in a batch has settled, up to timeout_seconds (30 by default, at most 120), and return the batch as get_batch does. The server holds the call and answers the moment the last run finishes; if `status` is still `pending`, call again.",
    output_schema = output("Batch"),
    annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn wait_for_batch(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WaitFor>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/batches/{}", p.id);
        self
          .wait(&parts, &path, p.timeout_seconds, |batch| batch["status"] != "pending")
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Start a suite run: a ferridriver suite (JS/TS specs or Cucumber features) run across a location's workers. The run joins the suite its source names. Rerun an earlier run with rerun_of (only_failed for just the tests without a final pass), or name the manifest and listing `ferricheck run` uploaded. wait_for_suite_run returns the verdict.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn start_suite_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<StartSuiteRun>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "rerunOf": p.rerun_of, "onlyFailed": p.only_failed,
                           "manifest": p.manifest, "listing": p.listing, "mode": p.mode, "workdir": p.workdir,
                           "environment": p.environment, "location": p.location, "labels": p.labels,
                           "maxFailures": p.max_failures, "retries": p.retries, "workers": p.workers, "env": p.env });
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/suite-runs"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Run a suite from files given here: specs (or Cucumber features), their ferridriver config and the fixtures they import, sent as text. It ships them as `ferricheck run` does, has a worker list the tests, and starts the suite run, answering with it; wait_for_suite_run returns the verdict and list_failing_tests what failed. Use it to run tests you just wrote when you have no shell. With a shell, run `ferricheck run` in the suite's directory instead: it ships node_modules and files of any size, and prints results as they arrive. Fails with the listing's problems (a file that does not load, an undefined step) before anything runs.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn run_suite_files(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RunSuiteFiles>,
  ) -> CallToolResult {
    plain(self.suite_from_files(&parts, p).await)
  }

  #[tool(
    description = "A project's recent suite runs, newest first, with their verdicts and counts; filter by suite, branch (a prefix) or status.",
    output_schema = output_items("SuiteRunSummary"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_suite_runs(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSuiteRuns>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!(
          "{base}/suite-runs{}",
          query(&[
            ("suite", p.suite.as_deref()),
            ("branch", p.branch.as_deref()),
            ("status", p.status.as_deref())
          ])
        );
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "A project's suites (each a ferridriver project in one repository directory, named by its source such as acme/web:e2e), failing first, each with its default branch's latest verdict, pass rate, flaky and muted tests over 30 days.",
    output_schema = output_items("Suite"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_suites(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSuites>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let suites = self.every(&parts, &format!("{base}/suites")).await?;
        Ok(items(suites))
      }
      .await,
    )
  }

  #[tool(
    description = "A suite's tests over its recent runs on its default branch: the flaky ones (failed then passed, or changing between passing and failing), the failing ones, or the slowest, with fail and flake rates, durations and mutes.",
    output_schema = output("SuiteTests"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_suite_tests(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSuiteTests>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let days = p.days.map(|days| days.to_string());
        let path = format!(
          "{base}/suites/{}/tests{}",
          p.suite,
          query(&[
            ("view", p.view.as_deref()),
            ("branch", p.branch.as_deref()),
            ("days", days.as_deref())
          ])
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Mute a suite's test with a reason, for days (14 by default, at most 90): it still runs and records its attempts, and its failures fail no run started while the mute lasts. Ask the user before muting.",
    output_schema = output("TestMute"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn mute_test(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MuteTest>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "reason": p.reason, "days": p.days });
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/tests/{}/mute", p.test),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "End a suite test's mute, so its failures fail runs again; answers with the test as it now stands.",
    output_schema = output("TestDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn unmute_test(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UnmuteTest>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/tests/{}/mute", p.test), None)
          .await?;
        self
          .call(&parts, Method::GET, &format!("{base}/tests/{}", p.test), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A suite run at once: `running` until every unit settles, then `passed`, `failed`, `not_judged` (the platform could not run some tests) or `cancelled`, with counts and units. To wait for it, use wait_for_suite_run.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_suite_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/suite-runs/{}", p.id);
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Wait until a suite run has its verdict, up to timeout_seconds (30 by default, at most 120), and return it as get_suite_run does. The server answers the moment the last unit settles; if `status` is still `running`, call again. list_failing_tests then says what failed.",
    output_schema = output("SuiteRun"),
    annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn wait_for_suite_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WaitFor>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/suite-runs/{}", p.id);
        self
          .wait(&parts, &path, p.timeout_seconds, |run| run["status"] != "running")
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The tests of a suite run that failed (and, with include_flaky, those that passed only on a retry), each with every attempt's status, error and artifact names.",
    output_schema = output_items("SuiteTest"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_failing_tests(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<FailingTests>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let outcomes = if p.include_flaky { "failed,flaky" } else { "failed" };
        let path = format!("{base}/suite-runs/{}/tests?outcome={outcomes}", p.id);
        let tests = self.every(&parts, &path).await?;
        Ok(items(tests))
      }
      .await,
    )
  }

  #[tool(
    description = "The screenshot comparisons of a suite run (suite_run_id) or a browser check (check_id) that need a decision: screenshots that changed from their baseline, new ones with no baseline yet, and ones that could not be taken, each with its diff ratio, branch, platform and review state, plus counts of all of them. Image links take the same credentials. review_visual_changes approves or rejects them.",
    output_schema = output("VisualComparisons"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_visual_changes(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<VisualChanges>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = |field: &str, value: &Option<String>| -> Result<Option<uuid::Uuid>, Failure> {
          value
            .as_deref()
            .map(|v| {
              v.parse::<uuid::Uuid>().map_err(|_| Failure {
                field: Some(field.to_owned()),
                ..Failure::new("invalid", format!("{field} is an id"))
              })
            })
            .transpose()
        };
        let mut query = Vec::new();
        if let Some(run) = id("suite_run_id", &p.suite_run_id)? {
          query.push(format!("suiteRun={run}"));
        }
        if let Some(check) = id("check_id", &p.check_id)? {
          query.push(format!("check={check}"));
        }
        match p.review.as_deref().unwrap_or("unreviewed") {
          "all" => {},
          review @ ("unreviewed" | "approved" | "rejected") => query.push(format!("review={review}")),
          _ => {
            return Err(Failure {
              field: Some("review".to_owned()),
              ..Failure::new("invalid", "review is unreviewed, approved, rejected or all")
            });
          },
        }
        let path = format!("{base}/visual/comparisons?{}", query.join("&"));
        let changes = self.call(&parts, Method::GET, &path, None).await?;
        let links = changes["items"]
          .as_array()
          .into_iter()
          .flatten()
          .filter(|item| item["images"]["actual"].as_bool() == Some(true))
          .filter_map(|item| {
            let id = item["id"].as_str()?;
            let name = item["name"].as_str().unwrap_or("screenshot");
            Some(ContentBlock::resource_link(
              Resource::new(
                format!("{}{base}/visual/comparisons/{id}/images/actual", self.base),
                format!("{name} (actual)"),
              )
              .with_description("The screenshot taken; fetch it with the same credentials.")
              .with_mime_type("image/png"),
            ))
          })
          .take(20)
          .collect();
        Ok((changes, links))
      }
      .await,
    )
  }

  #[tool(
    description = "Approve or reject screenshot comparisons from list_visual_changes. Approving makes each screenshot the baseline for its branch, so the next run compares against it; rejecting keeps the baseline and marks the change as a regression. It changes nothing on the first call and answers with the plan and a confirmation token: show the user the plan and each screenshot, and only once they approve call again with `confirmation`.",
    output_schema = output("ReviewOutcome"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn review_visual_changes(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ReviewVisualChanges>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        if !matches!(p.decision.as_str(), "approve" | "reject") {
          return Err(Failure {
            field: Some("decision".to_owned()),
            ..Failure::new("invalid", "decision is approve or reject")
          });
        }
        let body = json!({ "comparisons": p.comparisons, "decision": p.decision, "comment": p.comment,
                           "confirmation": p.confirmation });
        self
          .call(&parts, Method::POST, &format!("{base}/visual/review"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Move a branch's approved baselines onto the project's default branch once the branch is merged, replacing the default branch's for the same screenshots. Use dry_run first. It changes nothing on the first call and answers with the plan and a confirmation token: show the user the plan, and only once they approve call again with `confirmation`.",
    output_schema = output("MergeOutcome"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn merge_visual_baselines(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MergeVisualBaselines>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "branch": p.branch, "dryRun": p.dry_run, "confirmation": p.confirmation });
        self
          .call(&parts, Method::POST, &format!("{base}/visual/merge"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The organizations the credentials reach, each with its slug (which every tool takes as `org` when there is more than one), the caller's role there, the scopes it holds, the projects it reaches, and why it holds nothing there if it does not.",
    output_schema = output_items("WhoAmIOrg"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_organizations(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(self.organizations(&parts).await.map(|orgs| items(Value::Array(orgs))))
  }

  #[tool(
    description = "The projects the credentials reach, each with its organization (`org`) and slug (which every project tool takes as `project`), the caller's role and rights there, and counts of its checks, failing checks, open incidents, environments and tunnels. Without `org`, every organization's.",
    output_schema = output_items("Project"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_projects(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let named = endpoint(&parts).0.org.is_some()
          || parts
            .extensions
            .get::<NamedOrg>()
            .is_some_and(|named| named.0.is_some());
        let orgs = if named {
          vec![self.org(&parts).await?]
        } else {
          self
            .organizations(&parts)
            .await?
            .iter()
            .filter(|org| org["refused"].is_null())
            .filter_map(|org| org["slug"].as_str().map(str::to_owned))
            .collect()
        };
        let mut all = Vec::new();
        for org in orgs {
          let projects = self.every(&parts, &format!("/api/v1/orgs/{org}/projects")).await?;
          for mut project in projects.as_array().cloned().unwrap_or_default() {
            project["org"] = Value::String(org.clone());
            all.push(project);
          }
        }
        Ok(items(Value::Array(all)))
      }
      .await,
    )
  }

  #[tool(
    description = "One project: its name, description, default access, the caller's role and rights there, and its counts.",
    output_schema = output("Project"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_project(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self.call(&parts, Method::GET, &base, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "What a project still needs set up, of the steps the credentials may act on: a check, a run that passed, somewhere for alerts to go, a teammate, CI or an agent, and a browser session an agent opened. Each step is done because the thing exists, whoever made it; tell the user what is left.",
    output_schema = output("Setup"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_project_setup(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self.call(&parts, Method::GET, &format!("{base}/setup"), None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Move checks to another project, with their runs, incidents and status page components; their environments map by name. All move or none: one needing a browser file or tunnel the target lacks, or managed by deploy, is refused with why. Run it with dry_run first and show the user each check's warnings and refusals.",
    output_schema = output("MovePlan"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn move_checks(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<MoveChecks>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = json!({ "checks": p.checks, "to": p.to, "environments": p.environments, "tunnel": p.tunnel,
                           "dryRun": p.dry_run });
        self
          .call(&parts, Method::POST, &format!("{base}/checks/move"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's environments (staging, production), with their ids and how many checks run in each.",
    output_schema = output_items("Environment"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_environments(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let environments = self.every(&parts, &format!("{base}/environments")).await?;
        Ok(items(environments))
      }
      .await,
    )
  }

  #[tool(
    description = "Variables checks read as {{NAME}} or process.env.NAME. kind is plain (value shown) or secret (value never shown). With project: what its checks read, its own (level project), its environments' (level environment) and the organization's (level organization); a value a more specific one hides carries hiddenBy, and with environment only what checks in it read. Without project: the organization's own and every project's. usedBy counts the checks that read each; lastUsedAt is when a run last received it.",
    output_schema = output_items("Variable"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_variables(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListVariables>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.values_of(&parts, p.project.as_deref()).await?;
        let path = match (&p.project, &p.environment) {
          (Some(_), Some(environment)) => format!(
            "{base}/variables?environment={}",
            url::form_urlencoded::byte_serialize(environment.as_bytes()).collect::<String>()
          ),
          _ => format!("{base}/variables"),
        };
        Ok(items(self.every(&parts, &path).await?))
      }
      .await,
    )
  }

  /// The variable of `name` defined exactly at the scope a tool names, from
  /// the list that scope's checks read.
  async fn variable_at(
    &self,
    parts: &http::request::Parts,
    base: &str,
    project: Option<&str>,
    environment: Option<&str>,
    name: &str,
  ) -> Result<Option<Value>, Failure> {
    let query = url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>();
    let path = match project {
      Some(_) => format!("{base}/variables"),
      None => format!("{base}/variables?q={query}&limit=200"),
    };
    let listed = self.call(parts, Method::GET, &path, None).await?;
    let rows = listed.get("items").cloned().unwrap_or(listed);
    let level = match (project, environment) {
      (Some(_), Some(_)) => "environment",
      (Some(_), None) => "project",
      (None, _) => "organization",
    };
    Ok(rows.as_array().into_iter().flatten().find_map(|row| {
      (row["name"] == name && row["level"] == level && row["environmentId"].as_str() == environment)
        .then(|| row.clone())
    }))
  }

  #[tool(
    description = "Set a variable, creating it when the scope has none of that name. A plain one is shown in clear everywhere. With secret true its value is sealed: redacted from every run, artifact and answer, and never shown again. A secret whose value lives in one of the organization's secret stores takes store and reference instead of a value, so the value never passes through this conversation; prefer that for credentials a person holds.",
    output_schema = output("Variable"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn set_variable(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SetVariable>,
  ) -> CallToolResult {
    plain(
      async {
        let secret = p.secret || p.store.is_some();
        let value = match (&p.value, &p.store) {
          (Some(_), Some(_)) => {
            return Err(Failure {
              field: Some("value".to_owned()),
              ..Failure::new("invalid", "give a value or a store and reference, not both")
            });
          },
          (Some(value), None) => value.clone(),
          (None, Some(_)) => String::new(),
          (None, None) => {
            return Err(Failure {
              field: Some("value".to_owned()),
              ..Failure::new("invalid", "give a value, or for a secret a store and reference")
            });
          },
        };
        let base = self.values_of(&parts, p.project.as_deref()).await?;
        let existing = self
          .variable_at(
            &parts,
            &base,
            p.project.as_deref(),
            p.environment_id.as_deref(),
            &p.name,
          )
          .await?;
        let kind = if secret { "secret" } else { "plain" };
        if let Some(row) = existing {
          let id = row["id"].as_str().unwrap_or_default();
          let body = json!({ "kind": kind, "value": value, "store": p.store, "reference": p.reference });
          self
            .call(&parts, Method::PATCH, &format!("{base}/variables/{id}"), Some(body))
            .await
        } else {
          let body = json!({ "name": p.name, "kind": kind, "value": value, "store": p.store,
                             "reference": p.reference, "environmentId": p.environment_id });
          self
            .call(&parts, Method::POST, &format!("{base}/variables"), Some(body))
            .await
        }
      }
      .await,
    )
  }

  #[tool(
    description = "Create a project in the organization, with the person who connected the agent as its admin. Needs projects:write, and the person's role must let them create projects there.",
    output_schema = output("Project"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_project(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateProject>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut body = json!({ "name": p.name, "slug": p.slug, "description": p.description.unwrap_or_default() });
        if let Some(access) = p.default_access {
          body["defaultAccess"] = Value::String(access);
        }
        self
          .call(
            &parts,
            Method::POST,
            &format!("/api/v1/orgs/{org}/projects"),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Create an environment in a project (staging, production): checks in it read its variables over the project's.",
    output_schema = output("Environment"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_environment(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateEnvironment>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/environments"),
            Some(json!({ "name": p.name })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Rename one of a project's environments.",
    output_schema = output("Environment"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn rename_environment(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RenameEnvironment>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::PATCH,
            &format!("{base}/environments/{}", p.id),
            Some(json!({ "name": p.name })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Delete one of a project's environments with its variables. Refused while a check runs in it or a CI trust policy releases it. Say what it removes before deleting.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
  )]
  async fn delete_environment(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/environments/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }

  #[tool(
    description = "Delete a variable, plain or secret, and answer with what was deleted. Refused while a check or location reads it and nothing broader defines its name; when a broader value exists, refused unless fallback is true, and the refusal names the checks and what they would read. Say what it changes before deleting.",
    output_schema = output("Variable"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
  )]
  async fn delete_variable(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<DeleteVariable>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.values_of(&parts, p.project.as_deref()).await?;
        let row = self
          .variable_at(
            &parts,
            &base,
            p.project.as_deref(),
            p.environment_id.as_deref(),
            &p.name,
          )
          .await?
          .ok_or_else(|| Failure::new("not_found", format!("there is no variable {} at that scope", p.name)))?;
        let id = row["id"].as_str().unwrap_or_default();
        self
          .call(
            &parts,
            Method::DELETE,
            &format!("{base}/variables/{id}?fallback={}", p.fallback),
            None,
          )
          .await?;
        Ok(row)
      }
      .await,
    )
  }

  #[tool(
    description = "A project's tunnels: each reaches the hosts its allowlist names on the network its agent runs in. A session given one with create_session reaches those hosts.",
    output_schema = output_items("Tunnel"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_tunnels(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/tunnels");
        Ok(items(self.every(&parts, &path).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "One of a project's tunnels, by id or name, with its agents: `status` is `online`, `degraded` (an agent short of sockets, or many recent connections failing), `offline`, `never_connected` or `closed`; `recent` counts the last hour's connections and failures. A check run that failed because its tunnel had no agent reads `error` with cause `tunnel_offline` and is not judged, so look here before blaming the target.",
    output_schema = tunnel_detail(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_tunnel(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = if p.id.parse::<uuid::Uuid>().is_ok() {
          p.id.clone()
        } else {
          let tunnels = self.every(&parts, &format!("{base}/tunnels")).await?;
          tunnels
            .as_array()
            .and_then(|all| {
              all
                .iter()
                .find(|tunnel| tunnel["name"] == p.id.trim().to_ascii_lowercase().as_str())
            })
            .and_then(|tunnel| tunnel["id"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| Failure::new("not_found", format!("the project has no tunnel {}", p.id)))?
        };
        let tunnel = self
          .call(&parts, Method::GET, &format!("{base}/tunnels/{id}"), None)
          .await?;
        let agents = self.every(&parts, &format!("{base}/tunnels/{id}/agents")).await?;
        Ok(json!({ "tunnel": tunnel, "agents": agents }))
      }
      .await,
    )
  }

  #[tool(
    description = "A project's browser files: storage states a browser check starts signed in with (`config.context.storageState`) and HAR archives it answers requests from (`config.context.har.archive`), by name, with what each holds and the checks using it. Their content never leaves the server; to add one, ask the user to upload it in the web app.",
    output_schema = output_items("BrowserFile"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_browser_files(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/browser-files");
        Ok(items(self.every(&parts, &path).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "Share a run, a suite run, an incident or an ended session's recording with someone outside the organization: a link (`url`, shown this once) that opens without signing in, read only, showing what the project's own page shows of that one object and nothing else, until `expiresAt` or until revoke_share_link. Only share when the user asked to.",
    output_schema = output("ShareLink"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn create_share_link(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateShareLink>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/share-links"),
            Some(json!({ "kind": p.kind, "objectId": p.object_id, "expiresInDays": p.expires_in_days })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's share links, newest first: what each shares, who made it, whether it is active, expired or revoked, and when it was last opened. Links themselves are never listed.",
    output_schema = output_items("ShareLink"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_share_links(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        Ok(items(self.every(&parts, &format!("{base}/share-links")).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "Revoke a share link by its id from list_share_links: it stops opening at once.",
    output_schema = output("ShareLink"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn revoke_share_link(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/share-links/{}", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A project's browser profiles: sign-ins a session given `profile` starts from and writes back when it ends, so an agent stays signed in from one session to the next. Each says what it holds (cookies, origins) and which open session writes it now; its content never leaves the server.",
    output_schema = output_items("BrowserProfile"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_browser_profiles(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        Ok(items(self.every(&parts, &format!("{base}/browser-profiles")).await?))
      }
      .await,
    )
  }

  #[tool(
    description = "Forget every cookie and origin a browser profile holds, so the next session on it starts signed out. Refused while a session writes it: end that session first.",
    output_schema = output("BrowserProfile"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn clear_browser_profile(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ProfileByName>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let all = self.every(&parts, &format!("{base}/browser-profiles")).await?;
        let id = all
          .as_array()
          .into_iter()
          .flatten()
          .find(|profile| profile["name"] == p.name.as_str())
          .and_then(|profile| profile["id"].as_str().map(str::to_owned))
          .ok_or_else(|| Failure {
            field: Some("name".to_owned()),
            ..Failure::new("invalid", format!("the project has no profile called {}", p.name))
          })?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/browser-profiles/{id}/clear"),
            Some(json!({})),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Locations checks can run from, with their ids, slugs, how many runners are online and their grant: the projects whose work each runs (every project, or the ones named). Pass project to list only the locations that project may use; a check, test, suite run or session naming another is refused.",
    output_schema = output_items("Location"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_locations(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListLocations>,
  ) -> CallToolResult {
    plain(
      async {
        let path = match p.project.as_deref() {
          Some(project) => format!("{}/locations", self.in_project(&parts, project).await?),
          None => format!("/api/v1/orgs/{}/locations", self.org(&parts).await?),
        };
        let locations = self.every(&parts, &path).await?;
        Ok(items(locations))
      }
      .await,
    )
  }

  #[tool(
    description = "Sync a project's declared checks (create, update, delete by key), as `ferricheck deploy` does. Use dry_run first. A deploy that deletes checks changes nothing and answers with the plan and a confirmation token: show the user the plan, and only once they approve call again with `confirmation`.",
    output_schema = output("DeployResult"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = true)
  )]
  async fn deploy(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Deploy>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let checks: Vec<Value> = p.checks.into_iter().map(|check| check.0).collect();
        let body = json!({ "environment": p.environment, "variables": p.variables,
                           "secrets": p.secrets, "environments": p.environments, "checks": checks, "dryRun": p.dry_run,
                           "confirmation": p.confirmation });
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/deploy"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Open a browser on one of the organization's runners and get a URL to drive it with: `connect.url` is a CDP WebSocket (kind `cdp`) or an MCP endpoint (kind `mcp`) that needs no other credentials until `connect.expiresAt`. Waits, up to `timeout_seconds`, for a runner with room and for the browser to be ready. Refused when the plan's sessions are all in use (`quota_exceeded`: end one) or no runner had room in time (`no_capacity`: try again later); end_session releases it, and it ends on its own when unused for its idle timeout. Anyone in the project can watch it live on the web app's sessions page.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn create_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateSession>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = json!({ "kind": p.kind, "browser": p.browser.as_deref().unwrap_or("chromium"),
                           "locationId": p.location_id, "url": p.url,
                           "name": p.name, "idleSeconds": p.idle_seconds, "maxSeconds": p.max_seconds,
                           "tunnelId": p.tunnel_id, "labels": p.labels, "browserFile": p.browser_file,
                           "profile": p.profile, "profileReadOnly": p.profile_read_only.unwrap_or(false),
                           "proxy": p.proxy.as_ref().map(|server| json!({ "server": server,
                                                                          "credentials": p.proxy_credentials })),
                           "record": p.record, "recorder": p.recorder.unwrap_or(false) });
        if let Some(device) = &p.device {
          body["device"] = json!(device);
        }
        if let Some(display) = &p.display {
          body["display"] = json!(display);
        }
        if let Some(viewport) = &p.viewport {
          body["viewport"] = viewport_json(viewport);
        }
        if let Some(color_scheme) = &p.color_scheme {
          body["colorScheme"] = json!(color_scheme);
        }
        if let Some(locale) = &p.locale {
          body["locale"] = json!(locale);
        }
        if let Some(timezone) = &p.timezone {
          body["timezone"] = json!(timezone);
        }
        if let Some(geolocation) = &p.geolocation {
          body["geolocation"] = geolocation_json(geolocation);
        }
        if let Some(headers) = &p.extra_headers
          && !headers.is_empty()
        {
          body["extraHeaders"] = json!(
            headers
              .iter()
              .map(|h| json!({ "name": h.name, "value": h.value }))
              .collect::<Vec<_>>()
          );
        }
        let budget = Duration::from_secs(u64::from(p.timeout_seconds.unwrap_or(30)));
        let deadline = Instant::now() + budget;
        // One key for every attempt, so an answer lost on the way is not a
        // second session.
        let key = uuid::Uuid::new_v4().to_string();
        // A runner frees a browser when another session ends: admission
        // looks for one for a few seconds each time, and is asked again
        // while the budget lasts, as `ferricheck session open` does.
        let created = loop {
          let sent = self
            .send(
              &parts,
              Method::POST,
              &format!("{base}/sessions"),
              Some(body.clone()),
              Some(&key),
            )
            .await;
          match sent {
            Err(refused) if refused.code == "no_capacity" && Instant::now() < deadline => {
              tokio::time::sleep(NO_CAPACITY_RETRY.min(deadline.saturating_duration_since(Instant::now()))).await;
            },
            sent => break sent?,
          }
        };
        let id = created["id"].as_str().unwrap_or_default().to_owned();
        let left = deadline.saturating_duration_since(Instant::now());
        let mut ready = self
          .wait(
            &parts,
            &format!("{base}/sessions/{id}"),
            Some(u32::try_from(left.as_secs()).unwrap_or(u32::MAX).max(1)),
            |session| !matches!(session["status"].as_str(), Some("queued" | "starting")),
          )
          .await?;
        // The URL is minted once, with the answer that created the session.
        ready["connect"] = created["connect"].clone();
        Ok(ready)
      }
      .await,
    )
  }

  #[tool(
    description = "A project's browser sessions, newest first: who started each, its kind, status and why it ended.",
    output_schema = output_items("BrowserSession"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_sessions(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListSessions>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let query = {
          let mut query = url::form_urlencoded::Serializer::new(String::new());
          if let Some(status) = &p.status {
            query.append_pair("status", status);
          }
          if let Some(label) = &p.label {
            query.append_pair("label", label);
          }
          query.finish()
        };
        let page = self
          .call(&parts, Method::GET, &format!("{base}/sessions?{query}"), None)
          .await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "End a browser session and free its runner's browser. Connections to it close. Answers once the runner has stopped it, with what its replay kept; a session still `live` with `stopRequested` after 15 seconds is ending, and get_session shows when it has.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
  )]
  async fn end_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/sessions/{}", p.id);
        let mut session = self
          .call(&parts, Method::POST, &format!("{path}/end"), Some(json!({})))
          .await?;
        // The runner stops the browser and keeps its replay after the
        // request; an agent told only `live` would poll for it.
        let deadline = Instant::now() + SESSION_END_WAIT;
        while !session_settled(&session) && Instant::now() < deadline {
          tokio::time::sleep(Duration::from_millis(500)).await;
          session = self.call(&parts, Method::GET, &path, None).await?;
        }
        Ok(session)
      }
      .await,
    )
  }

  #[tool(
    description = "Delegate writing a browser check to ferricheck's built-in agent. It opens a browser at the location (a session the team can watch and take over), walks the journey from url, writes the check in the project's style, runs it until it passes and proposes it: nothing is saved until a person approves it with approve_agent_action. Credentials are variable names from list_variables, typed by the runner so no model sees their values. Follow it with get_agent_run. Counts against the organization's agent credit.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn start_agent_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<StartAgentRun>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = json!({
          "goal": p.goal,
          "url": p.url,
          "locationId": p.location_id,
          "credentials": p.credentials,
        });
        if let Some(tunnel_id) = &p.tunnel_id {
          body["tunnelId"] = json!(tunnel_id);
        }
        if let Some(browser) = &p.browser {
          body["browser"] = json!(browser);
        }
        if let Some(device) = &p.device {
          body["device"] = json!(device);
        }
        if let Some(viewport) = &p.viewport {
          body["viewport"] = viewport_json(viewport);
        }
        if let Some(color_scheme) = &p.color_scheme {
          body["colorScheme"] = json!(color_scheme);
        }
        if let Some(locale) = &p.locale {
          body["locale"] = json!(locale);
        }
        if let Some(timezone) = &p.timezone {
          body["timezone"] = json!(timezone);
        }
        if let Some(geolocation) = &p.geolocation {
          body["geolocation"] = geolocation_json(geolocation);
        }
        if let Some(headers) = &p.extra_headers
          && !headers.is_empty()
        {
          body["extraHeaders"] = json!(
            headers
              .iter()
              .map(|h| json!({ "name": h.name, "value": h.value }))
              .collect::<Vec<_>>()
          );
        }
        self
          .send(
            &parts,
            Method::POST,
            &format!("{base}/agent-runs"),
            Some(body),
            p.idempotency_key.as_deref(),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A run of the built-in agent: its status (`queued`, `running`, `paused` while a person has its browser, `succeeded`, `failed`, `stopped` at its budget, `cancelled`), why it stopped, its summary, cost and budget, its transcript, and the actions it took or proposes, each `pending` until a person decides. With wait_seconds it answers once the run is over or the time is up.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_agent_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<GetAgentRun>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = format!("{base}/agent-runs/{}", p.id);
        let deadline =
          Instant::now() + Duration::from_secs(u64::from(p.wait_seconds.unwrap_or(0).min(MAX_TOOL_WAIT_SECONDS)));
        loop {
          let run = self.call(&parts, Method::GET, &path, None).await?;
          let over = !matches!(run["status"].as_str(), Some("queued" | "running" | "paused"));
          if over || Instant::now() >= deadline {
            return Ok(run);
          }
          tokio::time::sleep(Duration::from_secs(2)).await;
        }
      }
      .await,
    )
  }

  #[tool(
    description = "Approve or reject an action the built-in agent proposed (an agent run's `actions` with status `pending`): saving the check it wrote, repairing a check, resolving or attaching an incident, publishing to a status page. Approving carries it out at once, as the agent would have; do it only once the user has seen the action's summary and diff and agreed.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = true)
  )]
  async fn approve_agent_action(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ApproveAgentAction>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let decision = if p.approve { "approve" } else { "reject" };
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/agent-runs/{}/actions/{}/{decision}", p.run_id, p.action_id),
            Some(json!({ "note": p.note })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "A browser session: its status (`queued`, `starting`, `live`, `ended`, `cancelled`, `failed`, `no_runner`), who is connected and who holds control of its live view, when it ends by itself (`endsAt`), and once ended, why and what its replay kept.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/sessions/{}", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Read a browser session's live or recorded evidence: `console` (page console logs and uncaught errors; filter with `level`), `network` (HTTP requests; filter with `failed_only`, `url_contains`), `timeline` (lifecycle events and navigations), or `state` (live pages, emulation, and error counts).",
    output_schema = session_evidence(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_session_evidence(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<GetSessionEvidence>,
  ) -> CallToolResult {
    plain(
      async {
        let kind = p.kind.trim().to_ascii_lowercase();
        if !matches!(kind.as_str(), "console" | "network" | "timeline" | "state") {
          return Err(Failure {
            field: Some("kind".to_owned()),
            ..Failure::new("invalid", "kind must be console, network, timeline, or state")
          });
        }
        let base = self.in_project(&parts, &p.project).await?;
        let limit_u32 = p.limit.unwrap_or(50).clamp(1, 200);
        let limit = usize::try_from(limit_u32).unwrap_or(50);
        if kind == "state" {
          let mut raw = self
            .call(&parts, Method::GET, &format!("{base}/sessions/{}/devtools", p.id), None)
            .await?;
          if let Some(obj) = raw.as_object_mut() {
            obj.insert("kind".to_owned(), Value::String(kind));
          }
          return Ok(raw);
        }
        if kind == "timeline" {
          let raw = self
            .call(&parts, Method::GET, &format!("{base}/sessions/{}/timeline", p.id), None)
            .await?;
          let all = raw["items"].as_array().cloned().unwrap_or_default();
          let total = all.len();
          let truncated = total > limit;
          let capped: Vec<Value> = all.into_iter().take(limit).collect();
          let mut out = json!({
            "kind": kind,
            "total": total,
            "truncated": truncated,
            "items": capped,
          });
          if let Some(live) = raw.get("live").and_then(Value::as_bool) {
            out["live"] = Value::Bool(live);
          }
          return Ok(out);
        }
        let path = with_query(
          format!("{base}/sessions/{}/{kind}", p.id),
          &[
            ("level", (kind == "console").then_some(p.level.clone()).flatten()),
            ("failedOnly", p.failed_only.map(|v| v.to_string())),
            ("urlContains", p.url_contains.clone()),
            ("limit", Some(limit_u32.to_string())),
          ],
        );
        let raw = self.call(&parts, Method::GET, &path, None).await?;
        let all = raw["entries"].as_array().cloned().unwrap_or_default();
        let total = raw["total"]
          .as_u64()
          .and_then(|n| usize::try_from(n).ok())
          .unwrap_or(all.len());
        let truncated = raw["truncated"].as_bool().unwrap_or(false) || all.len() > limit;
        let capped: Vec<Value> = all.into_iter().take(limit).collect();
        let mut out = json!({
          "kind": kind,
          "startedAt": raw.get("startedAt").cloned().unwrap_or(Value::Null),
          "total": total,
          "truncated": truncated,
          "entries": capped,
        });
        if let Some(live) = raw.get("live").and_then(Value::as_bool) {
          out["live"] = Value::Bool(live);
        }
        Ok(out)
      }
      .await,
    )
  }

  #[tool(
    description = "Control a live browser session: navigate, go_back, go_forward, reload, open a new_tab, select_page, close_tab, or update runtime emulation (device, viewport, color_scheme, locale, timezone, geolocation, clear_geolocation, user_agent).",
    output_schema = session_command_result(),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn control_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ControlSession>,
  ) -> CallToolResult {
    plain(
      async {
        let body = build_session_command(&p)?;
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/sessions/{}/command", p.id),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Export a live or ended recording session as runnable code (`ferridriver`, `playwright`, `rust`, or `gherkin`).",
    output_schema = output("SessionExport"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn export_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ExportSession>,
  ) -> CallToolResult {
    plain(
      async {
        let format = match p.format.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
          None => None,
          Some(raw) => {
            let lower = raw.to_ascii_lowercase();
            if !matches!(lower.as_str(), "ferridriver" | "playwright" | "rust" | "gherkin") {
              return Err(Failure {
                field: Some("format".to_owned()),
                ..Failure::new("invalid", "format must be ferridriver, playwright, rust, or gherkin")
              });
            }
            Some(lower)
          },
        };
        let base = self.in_project(&parts, &p.project).await?;
        let path = with_query(format!("{base}/sessions/{}/export", p.id), &[("format", format)]);
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "A fresh connect URL for a `cdp` or `mcp` session, when the one create_session returned has expired: its endpoint with a token good for this session alone until `expiresAt`, never past the session's end.",
    output_schema = output("ConnectUrl"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn connect_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ConnectSession>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/sessions/{}/connect", p.id),
            Some(json!({ "ttlSeconds": p.ttl_seconds })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Move a browser session's time limit later by `seconds`, within the plan's longest session; refused past it with how much is left.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn extend_session(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ExtendSession>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/sessions/{}/extend", p.id),
            Some(json!({ "seconds": p.seconds })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Ask a person to do something in a browser session you cannot, such as a sign-in with a one-time code or a CAPTCHA, and wait for them. The instructions show on the session's page in the web app (`liveUrl`, give it to the person) with Done and Give up. Answers `done`, `gave_up`, `ended` (the session ended first) or, past `timeout_seconds`, `pending`: call again with `request_id` to keep waiting.",
    output_schema = output("PersonRequest"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn request_human(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RequestHuman>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let request = match (&p.request_id, &p.instructions) {
          (Some(request), _) => request.clone(),
          (None, Some(instructions)) => {
            let asked = self
              .call(
                &parts,
                Method::POST,
                &format!("{base}/sessions/{}/human", p.id),
                Some(json!({ "instructions": instructions })),
              )
              .await?;
            asked["id"].as_str().unwrap_or_default().to_owned()
          },
          (None, None) => {
            return Err(Failure::new(
              "invalid",
              "say what the person is to do in `instructions`, or name a pending `request_id`",
            ));
          },
        };
        let budget = p
          .timeout_seconds
          .unwrap_or(DEFAULT_HUMAN_WAIT_SECONDS)
          .clamp(1, MAX_HUMAN_WAIT_SECONDS);
        self
          .wait_for(
            &parts,
            &format!("{base}/sessions/{}/human/{request}", p.id),
            budget,
            |answer| answer["answer"] != "pending",
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The incidents inbox: incidents of every project the credentials reach, or of the projects named, newest first. Each carries its projectSlug for get_incident.",
    output_schema = output_items("Incident"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_org_incidents(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListOrgIncidents>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut pairs: Vec<(&str, Option<&str>)> = vec![("status", p.status.as_deref()), ("q", p.search.as_deref())];
        pairs.extend(p.projects.iter().map(|project| ("project", Some(project.as_str()))));
        let path = format!("/api/v1/orgs/{org}/incidents{}", query(&pairs));
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "The organization's alert channels: each one's kind, a summary without credentials, its health (healthy, failing, untested or off) with its latest delivery, and how many routes, escalation policies and open incidents use it. Channels are the organization's and change in its Alerts.",
    output_schema = output_items("Channel"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_channels(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let channels = self.every(&parts, &format!("/api/v1/orgs/{org}/channels")).await?;
        Ok(items(channels))
      }
      .await,
    )
  }

  #[tool(
    description = "The organization's escalation policies: each one's steps (minutes after the step before, and the channels, schedules and members each pages), how many times it repeats while nobody acknowledges, its acknowledgement timeout, and how many routes send to it.",
    output_schema = output_items("EscalationPolicy"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_escalation_policies(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let policies = self
          .every(&parts, &format!("/api/v1/orgs/{org}/escalation-policies"))
          .await?;
        Ok(items(policies))
      }
      .await,
    )
  }

  #[tool(
    description = "Who is on call: each of the organization's on-call schedules with whoever is on call now and until when, who takes over next, and whether the week ahead has a gap with nobody on call.",
    output_schema = output_items("Schedule"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn who_is_on_call(&self, Extension(parts): Extension<http::request::Parts>) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let schedules = self.every(&parts, &format!("/api/v1/orgs/{org}/schedules")).await?;
        Ok(items(schedules))
      }
      .await,
    )
  }

  #[tool(
    description = "Put someone on call in a schedule for a while, over every layer: to take cover for a shift, or hand one over. A member in the schedule's rotations may put themselves; admins may put anyone.",
    output_schema = output("ScheduleDetail"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_override(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateOverride>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let schedules = self.every(&parts, &format!("/api/v1/orgs/{org}/schedules")).await?;
        let schedule = schedules
          .as_array()
          .into_iter()
          .flatten()
          .find(|s| s["id"] == p.schedule.as_str() || s["name"] == p.schedule.as_str())
          .and_then(|s| s["id"].as_str().map(str::to_owned))
          .ok_or_else(|| Failure {
            field: Some("schedule".to_owned()),
            ..Failure::new("invalid", format!("no schedule is named {}", p.schedule))
          })?;
        let detail = self
          .call(
            &parts,
            Method::GET,
            &format!("/api/v1/orgs/{org}/schedules/{schedule}"),
            None,
          )
          .await?;
        let wanted = p.member.trim().to_lowercase();
        let user = detail["layers"]
          .as_array()
          .into_iter()
          .flatten()
          .flat_map(|layer| layer["members"].as_array().into_iter().flatten())
          .find(|m| m["name"].as_str().is_some_and(|name| name.to_lowercase() == wanted))
          .map(|m| m["userId"].clone())
          .ok_or_else(|| Failure {
            field: Some("member".to_owned()),
            ..Failure::new(
              "invalid",
              format!("nobody named {} is in the schedule's rotations", p.member),
            )
          })?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("/api/v1/orgs/{org}/schedules/{schedule}/overrides"),
            Some(json!({ "userId": user, "startsAt": p.starts_at, "endsAt": p.ends_at })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "The delivery log, newest first: every message sent to a channel or to the organization's admins, with its status (queued, retrying, delivered, failed, not_sent), what the far end answered, and the incident it was about. Narrow it by project, status or channel.",
    output_schema = output_items("Delivery"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_deliveries(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListDeliveries>,
  ) -> CallToolResult {
    plain(
      async {
        let org = self.org(&parts).await?;
        let mut pairs: Vec<(&str, Option<&str>)> = vec![("channel", p.channel.as_deref())];
        pairs.extend(p.projects.iter().map(|project| ("project", Some(project.as_str()))));
        pairs.extend(p.status.iter().map(|status| ("status", Some(status.as_str()))));
        let path = format!("/api/v1/orgs/{org}/deliveries{}", query(&pairs));
        let page = self.call(&parts, Method::GET, &path, None).await?;
        Ok(items(page["items"].clone()))
      }
      .await,
    )
  }

  #[tool(
    description = "Who an incident is paging and what reached them: each route's escalation (the policy as it was when the incident opened, the step and round it is at, whom it pages next and when, or held by a mute or maintenance) and every delivery about the incident with its status.",
    output_schema = output("Paging"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_incident_paging(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/incidents/{}/paging", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Where a project's incidents and tunnel alerts are announced: its own alert routes, then the organization's (projectId null), which cover every project and change only in the organization's Alerts. Each says what it covers (covers, severities, subject) and names its channel or policy as targetName; every route that covers an incident pages, and the organization's fallback route takes what none covers. A route with a key is managed by the project's deploy file.",
    output_schema = output_items("Route"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_alert_routes(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let routes = self.every(&parts, &format!("{base}/alert-routes")).await?;
        Ok(items(routes))
      }
      .await,
    )
  }

  #[tool(
    description = "Add an alert route to a project: its incidents (every check's, those with some tags, or one check's, of some severities) go to a channel or start an escalation policy, both named as the organization names them; or, with subject infrastructure, its tunnels' alerts go to a channel. Needs a project admin.",
    output_schema = output("Route"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_alert_route(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RouteFields>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = self.route_body(&parts, &p).await?;
        self
          .call(&parts, Method::POST, &format!("{base}/alert-routes"), Some(body))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Replace one of a project's alert routes: where it sends and what it covers. The organization's routes are changed in the organization's Alerts.",
    output_schema = output("Route"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_alert_route(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateRoute>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.route.project).await?;
        let body = self.route_body(&parts, &p.route).await?;
        self
          .call(
            &parts,
            Method::PUT,
            &format!("{base}/alert-routes/{}", p.id),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Remove one of a project's alert routes; its channel or policy stops hearing about what it covered.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn delete_alert_route(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/alert-routes/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }

  #[tool(
    description = "A project's maintenance windows, then the organization's (projectId null), which silence every project and change only on the organization's page. During one, checks run and record but alert nobody.",
    output_schema = output_items("MaintenanceWindow"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_maintenance_windows(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let windows = self.every(&parts, &format!("{base}/maintenance")).await?;
        Ok(items(windows))
      }
      .await,
    )
  }

  #[tool(
    description = "Schedule a maintenance window in a project, once or repeating daily or weekly, over every check in it, its checks with some tags, or the checks named. Needs a project admin.",
    output_schema = output("MaintenanceWindow"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_maintenance_window(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<WindowFields>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/maintenance"),
            Some(window_body(&p)),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Replace one of a project's maintenance windows.",
    output_schema = output("MaintenanceWindow"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn update_maintenance_window(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<UpdateWindow>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.window.project).await?;
        self
          .call(
            &parts,
            Method::PUT,
            &format!("{base}/maintenance/{}", p.id),
            Some(window_body(&p.window)),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Remove one of a project's maintenance windows; alerts resume at once if it was active.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn delete_maintenance_window(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/maintenance/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }

  #[tool(
    description = "List a project's Service Level Objectives (SLOs), newest first.",
    output_schema = output_items("Slo"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_slos(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let page = self.call(&parts, Method::GET, &format!("{base}/slos"), None).await?;
        Ok(items(page))
      }
      .await,
    )
  }

  #[tool(
    description = "Inspect one project SLO together with its live multi-window burn-rate evaluation, remaining error budget, exhaustion ETA, and alert states.",
    output_schema = output("SloStatus"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn get_slo(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/slos/{}/status", p.id), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Create a Service Level Objective (SLO) over checks in a project with Google SRE multi-window burn-rate defaults.",
    output_schema = output("Slo"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_slo(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateSlo>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = serde_json::Map::new();
        body.insert("name".to_owned(), json!(p.name));
        if let Some(description) = p.description {
          body.insert("description".to_owned(), json!(description));
        }
        body.insert("checkIds".to_owned(), json!(p.check_ids));
        if let Some(sli_kind) = p.sli_kind {
          body.insert("sliKind".to_owned(), json!(sli_kind));
        }
        if let Some(latency_threshold_ms) = p.latency_threshold_ms {
          body.insert("latencyThresholdMs".to_owned(), json!(latency_threshold_ms));
        }
        body.insert("targetPct".to_owned(), json!(p.target_pct));
        if let Some(window_days) = p.window_days {
          body.insert("windowDays".to_owned(), json!(window_days));
        }
        if let Some(min_runs_for_alert) = p.min_runs_for_alert {
          body.insert("minRunsForAlert".to_owned(), json!(min_runs_for_alert));
        }
        if let Some(enabled) = p.enabled {
          body.insert("enabled".to_owned(), json!(enabled));
        }
        self
          .call(&parts, Method::POST, &format!("{base}/slos"), Some(Value::Object(body)))
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Delete a project Service Level Objective (SLO).",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn delete_slo(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/slos/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }

  #[tool(
    description = "List a project's recorded change events (deployments, config changes, feature-flag toggles, incident markers), newest first, optionally filtered by time range, kind, or environment.",
    output_schema = output_shape(json!({
      "type": "object",
      "required": ["items"],
      "properties": {
        "items": { "type": "array", "items": { "$ref": "#/components/schemas/ChangeEvent" } },
        "nextCursor": { "type": ["string", "null"] },
      },
    })),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_change_events(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListChangeEvents>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let path = with_query(
          format!("{base}/change-events"),
          &[
            ("since", p.since),
            ("until", p.until),
            ("kind", p.kind),
            ("environment", p.environment),
            ("limit", p.limit.map(|n| n.to_string())),
          ],
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Record a project change event (deployment, config change, feature-flag toggle, or incident marker) for timeline correlation.",
    output_schema = output("ChangeEvent"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_change_event(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateChangeEvent>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut body = serde_json::Map::new();
        if let Some(kind) = p.kind {
          body.insert("kind".to_owned(), json!(kind));
        }
        body.insert("title".to_owned(), json!(p.title));
        if let Some(version) = p.version {
          body.insert("version".to_owned(), json!(version));
        }
        if let Some(environment) = p.environment {
          body.insert("environment".to_owned(), json!(environment));
        }
        if let Some(commit_sha) = p.commit_sha {
          body.insert("commitSha".to_owned(), json!(commit_sha));
        }
        if let Some(url) = p.url {
          body.insert("url".to_owned(), json!(url));
        }
        body.insert(
          "source".to_owned(),
          json!(
            p.source
              .as_deref()
              .map(str::trim)
              .filter(|s| !s.is_empty())
              .unwrap_or("mcp")
          ),
        );
        let mut metadata = p.metadata.unwrap_or_default();
        if let Some(summary) = p.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          metadata.entry("summary".to_owned()).or_insert_with(|| json!(summary));
        }
        if !metadata.is_empty() {
          body.insert("metadata".to_owned(), Value::Object(metadata));
        }
        if let Some(occurred_at) = p.occurred_at {
          body.insert("occurredAt".to_owned(), json!(occurred_at));
        }
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/change-events"),
            Some(Value::Object(body)),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Delete a project change event.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn delete_change_event(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/change-events/{}", p.id), None)
          .await?;
        Ok(json!({ "deleted": p.id }))
      }
      .await,
    )
  }

  #[tool(
    description = "List a project's RFC 9421 Web Bot Auth Ed25519 signing keys and public key directory URL (private key material is never exposed).",
    output_schema = output("ProjectSigningKeys"),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_bot_auth_keys(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<InProject>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(&parts, Method::GET, &format!("{base}/bot-auth/keys"), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Generate and activate a new RFC 9421 Web Bot Auth Ed25519 signing key for a project, transitioning any currently active key to retiring for the configured overlap grace period. Requires admin scope.",
    output_schema = output("ProjectSigningKey"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn rotate_bot_auth_key(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RotateBotAuthKey>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let body = match p.grace_period_hours {
          Some(hours) => json!({ "gracePeriodHours": hours }),
          None => json!({}),
        };
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/bot-auth/keys/rotate"),
            Some(body),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Immediately revoke a project's Web Bot Auth signing key by JWK thumbprint or UUID, removing it from the public RFC 9421 key directory. Requires admin scope.",
    output_schema = output("ProjectSigningKey"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn revoke_bot_auth_key(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RevokeBotAuthKey>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let encoded = percent_encode_path_segment(p.key_id.trim());
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/bot-auth/keys/{encoded}/revoke"),
            None,
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "List a project's built-in agent runs, newest first, optionally filtered by incident_id; page back with before set to nextCursor.",
    output_schema = output_shape(json!({
      "type": "object",
      "required": ["items"],
      "properties": {
        "items": { "type": "array", "items": { "$ref": "#/components/schemas/AgentRun" } },
        "nextCursor": { "type": ["string", "null"], "description": "Pass as before for the next page; null at the end." },
      },
    })),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn list_agent_runs(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<ListAgentRuns>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let incident = match p.incident_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          Some(raw) => Some(require_uuid("incident_id", raw)?),
          None => None,
        };
        let path = with_query(
          format!("{base}/agent-runs"),
          &[
            ("incident", incident),
            ("limit", p.limit.map(|n| n.to_string())),
            ("before", p.before),
          ],
        );
        self.call(&parts, Method::GET, &path, None).await
      }
      .await,
    )
  }

  #[tool(
    description = "Cancel a queued, running, or paused built-in agent run and stop its browser session.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn cancel_agent_run(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = require_uuid("id", &p.id)?;
        self
          .call(&parts, Method::POST, &format!("{base}/agent-runs/{id}/cancel"), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Reject a pending action proposed by the built-in agent, optionally attaching a note so the agent sees why if it is still running.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn reject_agent_action(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<RejectAgentAction>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let run_id = require_uuid("run_id", &p.run_id)?;
        let action_id = require_uuid("action_id", &p.action_id)?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/agent-runs/{run_id}/actions/{action_id}/reject"),
            Some(json!({ "note": p.note })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Start ferricheck's built-in incident agent on an incident now, whatever the project's automatic incident-agent setting. Follow progress with get_agent_run.",
    output_schema = output("AgentRun"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn start_incident_agent(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = require_uuid("id", &p.id)?;
        self
          .call(&parts, Method::POST, &format!("{base}/incidents/{id}/agent"), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Delete a check and its runs. Refused if a status page component shows it. Changes nothing on the first call and answers with a plan and a confirmation token: show the plan to the user, and only once they approve call again with `confirmation`.",
    output_schema = deleted(),
    annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
  )]
  async fn delete_check(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<DeleteCheck>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = require_uuid("id", &p.id)?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/checks/bulk"),
            Some(json!({
              "ids": [id],
              "action": "delete",
              "confirmation": p.confirmation,
            })),
          )
          .await?;
        Ok(json!({ "deleted": id }))
      }
      .await,
    )
  }

  #[tool(
    description = "Create an empty named browser profile in a project; the first session opened with `profile` signs in and saves its storage state back to it.",
    output_schema = output("BrowserProfile"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn create_browser_profile(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<CreateBrowserProfile>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/browser-profiles"),
            Some(json!({ "name": p.name })),
          )
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Take live-view control of a running browser session (for user-backed credentials). A project admin may also take control over from another driver.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn take_session_control(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = require_uuid("id", &p.id)?;
        self
          .call(&parts, Method::POST, &format!("{base}/sessions/{id}/control"), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Release live-view control of a running browser session so another person or agent can drive it.",
    output_schema = output("BrowserSession"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
  )]
  async fn release_session_control(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<Id>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let id = require_uuid("id", &p.id)?;
        self
          .call(&parts, Method::DELETE, &format!("{base}/sessions/{id}/control"), None)
          .await
      }
      .await,
    )
  }

  #[tool(
    description = "Answer a pending human-in-the-loop request on a browser session (`done` or `gave_up`) so the waiting agent resumes.",
    output_schema = output("PersonRequest"),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
  )]
  async fn answer_session_human_request(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<AnswerSessionHumanRequest>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let session_id = require_uuid("session_id", &p.session_id)?;
        let request_id = require_uuid("request_id", &p.request_id)?;
        let answer_val = p.answer.trim().to_ascii_lowercase();
        if !matches!(answer_val.as_str(), "done" | "gave_up") {
          return Err(Failure {
            field: Some("answer".to_owned()),
            ..Failure::new("invalid", "answer must be done or gave_up")
          });
        }
        self
          .call(
            &parts,
            Method::POST,
            &format!("{base}/sessions/{session_id}/human/{request_id}/answer"),
            Some(json!({ "answer": answer_val })),
          )
          .await
      }
      .await,
    )
  }

  // ── In-band session browser automation tools (`?toolsets=browser`) ──

  #[tool(
    description = "Capture a compact accessibility tree (`aria`) or readable Markdown (`markdown`) snapshot of a live `mcp` browser session in-band without configuring a separate MCP server URL.",
    output_schema = session_snapshot_output(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn session_snapshot(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionSnapshot>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let format = match p.format.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          None => "aria".to_owned(),
          Some(raw) => {
            let lower = raw.to_ascii_lowercase();
            if !matches!(lower.as_str(), "aria" | "markdown") {
              return Err(Failure {
                field: Some("format".to_owned()),
                ..Failure::new("invalid", "format must be aria or markdown")
              });
            }
            lower
          },
        };
        let mut args = serde_json::Map::new();
        args.insert("format".to_owned(), json!(format));
        if let Some(selector) = p.selector.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("selector".to_owned(), json!(selector));
        }
        if let Some(interactive_only) = p.interactive_only {
          args.insert("interactive_only".to_owned(), json!(interactive_only));
        }
        if let Some(depth) = p.depth {
          args.insert("depth".to_owned(), json!(depth));
        }
        if let Some(max_chars) = p.max_chars {
          args.insert("max_chars".to_owned(), json!(max_chars));
        }
        if let Some(track) = p.track.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("track".to_owned(), json!(track));
        }
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "snapshot", Value::Object(args))
          .await?;
        let mut payload = json!({
          "sessionId": p.session_id,
          "format": format,
          "snapshot": out.text,
        });
        if let Some(structured) = out.structured {
          payload["structured"] = structured;
        }
        Ok(payload)
      }
      .await,
    )
  }

  #[tool(
    description = "Run JavaScript with Playwright/ferridriver APIs (`page`, `context`, `request`, `expect`, `args`, `vars`) against a live `mcp` browser session in-band. Top-level `await` and `return <value>` work.",
    output_schema = session_script_output(),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn session_run_script(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionRunScript>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        if p.code.trim().is_empty() {
          return Err(Failure {
            field: Some("code".to_owned()),
            ..Failure::new("invalid", "code must not be empty")
          });
        }
        let mut args = serde_json::Map::new();
        args.insert("source".to_owned(), json!(p.code));
        if let Some(positional) = p.args {
          args.insert("args".to_owned(), json!(positional));
        }
        if let Some(timeout_ms) = p.timeout_ms {
          args.insert("timeout_ms".to_owned(), json!(timeout_ms));
        }
        if let Some(lang) = p.code_language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          let lower = lang.to_ascii_lowercase();
          if !matches!(lower.as_str(), "ts" | "rust" | "gherkin") {
            return Err(Failure {
              field: Some("code_language".to_owned()),
              ..Failure::new("invalid", "code_language must be ts, rust, or gherkin")
            });
          }
          args.insert("code_language".to_owned(), json!(lower));
        }
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "run_script", Value::Object(args))
          .await?;
        let mut payload = json!({
          "sessionId": p.session_id,
          "output": out.text,
        });
        if let Some(structured) = out.structured {
          payload["structured"] = structured;
        }
        let blocks: Vec<ContentBlock> = out
          .images
          .into_iter()
          .map(|(mime, data)| ContentBlock::image(data, mime))
          .collect();
        Ok((payload, blocks))
      }
      .await,
    )
  }

  #[tool(
    description = "Capture a screenshot of a live `mcp` browser session (viewport, full scrollable page, or specific CSS selector) and return it inline as an image content block.",
    output_schema = session_screenshot_output(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn session_screenshot(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionScreenshot>,
  ) -> CallToolResult {
    answer(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut args = serde_json::Map::new();
        if let Some(selector) = p.selector.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("selector".to_owned(), json!(selector));
        }
        if let Some(full_page) = p.full_page {
          args.insert("full_page".to_owned(), json!(full_page));
        }
        if let Some(raw_fmt) = p.format.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          let lower = raw_fmt.to_ascii_lowercase();
          if !matches!(lower.as_str(), "png" | "jpeg" | "jpg" | "webp") {
            return Err(Failure {
              field: Some("format".to_owned()),
              ..Failure::new("invalid", "format must be png, jpeg, or webp")
            });
          }
          args.insert(
            "format".to_owned(),
            json!(if lower == "jpg" { "jpeg" } else { lower.as_str() }),
          );
        }
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "screenshot", Value::Object(args))
          .await?;
        let mime_type = out
          .images
          .first()
          .map_or_else(|| "image/png".to_owned(), |(mime, _)| mime.clone());
        let image_count = out.images.len();
        let mut payload = json!({
          "sessionId": p.session_id,
          "mimeType": mime_type,
          "imageCount": image_count,
        });
        if !out.text.is_empty() {
          payload["text"] = json!(out.text);
        }
        let blocks: Vec<ContentBlock> = out
          .images
          .into_iter()
          .map(|(mime, data)| ContentBlock::image(data, mime))
          .collect();
        Ok((payload, blocks))
      }
      .await,
    )
  }

  #[tool(
    description = "Search the current page of a live `mcp` browser session for text or a regular expression, returning surrounding context per match.",
    output_schema = session_search_output(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn session_search_page(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionSearchPage>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        if p.query.is_empty() {
          return Err(Failure {
            field: Some("query".to_owned()),
            ..Failure::new("invalid", "query must not be empty")
          });
        }
        let mut args = serde_json::Map::new();
        args.insert("pattern".to_owned(), json!(p.query));
        if let Some(regex) = p.regex {
          args.insert("regex".to_owned(), json!(regex));
        }
        if let Some(case_sensitive) = p.case_sensitive {
          args.insert("case_sensitive".to_owned(), json!(case_sensitive));
        }
        if let Some(selector) = p.selector.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("selector".to_owned(), json!(selector));
        }
        if let Some(max_results) = p.max_results {
          args.insert("max_results".to_owned(), json!(max_results));
        }
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "search_page", Value::Object(args))
          .await?;
        let mut payload = json!({
          "sessionId": p.session_id,
          "query": p.query,
          "matches": out.text,
        });
        if let Some(structured) = out.structured {
          payload["structured"] = structured;
        }
        Ok(payload)
      }
      .await,
    )
  }

  #[tool(
    description = "Inspect live browser diagnostics on an `mcp` session: console errors, network summary, and current page URL/title by default, or pass `kind` for specific ferridriver diagnostics (`console`, `network`, `audit`, `accessibility`, `page_quality`, `heap_summary`, `trace_start`, `trace_stop`, `trace_insight`, `coverage_start`, `coverage_stop`).",
    output_schema = session_diagnostics_output(),
    annotations(read_only_hint = false, open_world_hint = false)
  )]
  async fn session_diagnostics(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionDiagnostics>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let session_id = require_uuid("session_id", &p.session_id)?;
        let limit = p.limit.unwrap_or(50).clamp(1, 200);
        let kind = p
          .kind
          .as_deref()
          .map(str::trim)
          .filter(|s| !s.is_empty())
          .map(str::to_ascii_lowercase);
        if matches!(kind.as_deref(), None | Some("summary")) {
          let mut console_args = json!({
            "type": "console",
            "level": p.level.as_deref().unwrap_or("error"),
            "limit": limit,
          });
          let mut network_args = json!({
            "type": "network",
            "summary": true,
            "limit": limit,
          });
          if let Some(filter) = p.filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            console_args["filter"] = json!(filter);
            network_args["filter"] = json!(filter);
          }
          let console = self
            .call_session_mcp(&parts, &base, &session_id, "diagnostics", console_args)
            .await?;
          let network = self
            .call_session_mcp(&parts, &base, &session_id, "diagnostics", network_args)
            .await?;
          let devtools = self
            .call(&parts, Method::GET, &format!("{base}/sessions/{session_id}/devtools"), None)
            .await
            .ok();
          let mut payload = json!({
            "sessionId": session_id,
            "kind": "summary",
            "console": console.structured.unwrap_or_else(|| json!(console.text)),
            "network": network.structured.unwrap_or_else(|| json!(network.text)),
          });
          if let Some(dt) = devtools {
            if let Some(pages) = dt.get("pages").filter(|v| !v.is_null()) {
              payload["pages"] = pages.clone();
            }
            if let Some(emulation) = dt.get("emulation").filter(|v| !v.is_null()) {
              payload["emulation"] = emulation.clone();
            }
          }
          return Ok(payload);
        }
        let kind = kind.unwrap_or_default();
        if !matches!(
          kind.as_str(),
          "console"
            | "console_detail"
            | "network"
            | "network_detail"
            | "trace_start"
            | "trace_stop"
            | "trace_insight"
            | "audit"
            | "accessibility"
            | "page_quality"
            | "heap_summary"
            | "heap_baseline"
            | "heap_diff"
            | "heap_query"
            | "coverage_start"
            | "coverage_stop"
        ) {
          return Err(Failure {
            field: Some("kind".to_owned()),
            ..Failure::new(
              "invalid",
              "unsupported diagnostics kind; use summary, console, network, audit, accessibility, page_quality, heap_summary, trace_start, trace_stop, trace_insight, coverage_start, or coverage_stop",
            )
          });
        }
        let mut args = serde_json::Map::new();
        args.insert("type".to_owned(), json!(kind));
        args.insert("limit".to_owned(), json!(limit));
        if let Some(level) = p.level.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("level".to_owned(), json!(level));
        }
        if let Some(filter) = p.filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("filter".to_owned(), json!(filter));
        }
        if let Some(preset) = p.preset.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("preset".to_owned(), json!(preset));
        }
        if let Some(format) = p.format.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("format".to_owned(), json!(format));
        }
        let out = self
          .call_session_mcp(&parts, &base, &session_id, "diagnostics", Value::Object(args))
          .await?;
        let mut payload = json!({
          "sessionId": session_id,
          "kind": kind,
          "output": out.text,
        });
        if let Some(structured) = out.structured {
          payload["structured"] = structured;
        }
        Ok(payload)
      }
      .await,
    )
  }

  #[tool(
    description = "Discover live WebMCP tools (and 3P developer tools) declared by the current page and its frames in a live `mcp` browser session.",
    output_schema = session_webmcp_tools_output(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn session_webmcp_tools(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionWebMcpTools>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let mut args = serde_json::Map::new();
        if let Some(timeout) = p.timeout_ms {
          args.insert("timeout".to_owned(), json!(timeout));
        }
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "webmcp_tools", Value::Object(args))
          .await?;
        let mut payload = json!({
          "sessionId": p.session_id,
          "output": out.text,
        });
        if let Some(structured) = out.structured {
          payload["structured"] = structured;
        }
        Ok(payload)
      }
      .await,
    )
  }

  #[tool(
    description = "Invoke a WebMCP tool discovered by `session_webmcp_tools` on a live `mcp` browser session. Consequential tools return a confirmation challenge and require `confirmation_token` after user approval.",
    output_schema = session_webmcp_call_output(),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn session_webmcp_call(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionWebMcpCall>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        if p.name.trim().is_empty() {
          return Err(Failure {
            field: Some("name".to_owned()),
            ..Failure::new("invalid", "name must not be empty")
          });
        }
        let mut args = serde_json::Map::new();
        args.insert("name".to_owned(), json!(p.name));
        if let Some(input) = p.arguments {
          args.insert("input".to_owned(), Value::Object(input));
        }
        if let Some(frame) = p.frame.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("frame".to_owned(), json!(frame));
        }
        if let Some(source) = p.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("source".to_owned(), json!(source));
        }
        if let Some(timeout) = p.timeout_ms {
          args.insert("timeout".to_owned(), json!(timeout));
        }
        if let Some(token) = p.confirmation_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          args.insert("confirmation_token".to_owned(), json!(token));
        }
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "webmcp_call", Value::Object(args))
          .await?;
        let mut payload = json!({
          "sessionId": p.session_id,
          "tool": p.name,
          "output": out.text,
        });
        if let Some(structured) = out.structured {
          payload["structured"] = structured;
        }
        Ok(payload)
      }
      .await,
    )
  }

  #[tool(
    description = "Run a Gherkin BDD feature (inline `feature` text or runner `features` globs, with built-in Rust steps and optional JS/TS `steps`) directly on a live `mcp` browser session.",
    output_schema = session_bdd_output(),
    annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = true)
  )]
  async fn session_run_bdd(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionRunBdd>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let args = build_session_bdd_args(&p)?;
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "run_bdd", args)
          .await?;
        let mut payload = json!({
          "sessionId": p.session_id,
          "output": out.text,
        });
        if let Some(structured) = out.structured {
          payload["result"] = structured;
        }
        Ok(payload)
      }
      .await,
    )
  }

  #[tool(
    description = "Stagehand-grade structured page extraction on a live `mcp` browser session: validates the optional JSON `schema`, captures a compact Markdown snapshot (`selector`, `max_chars` default 32000), and returns the snapshot with a validated extraction specification ready for structured JSON output.",
    output_schema = session_extract_output(),
    annotations(read_only_hint = true, open_world_hint = false)
  )]
  async fn session_extract(
    &self,
    Extension(parts): Extension<http::request::Parts>,
    Parameters(p): Parameters<SessionExtract>,
  ) -> CallToolResult {
    plain(
      async {
        let base = self.in_project(&parts, &p.project).await?;
        let instruction = p.instruction.trim();
        if instruction.is_empty() {
          return Err(Failure {
            field: Some("instruction".to_owned()),
            ..Failure::new("invalid", "instruction must not be empty")
          });
        }
        if let Some(schema) = &p.schema {
          validate_extraction_schema(schema)?;
        }
        let max_chars = p.max_chars.unwrap_or(32_000).clamp(500, 64_000);
        let mut snap_args = serde_json::Map::new();
        snap_args.insert("format".to_owned(), json!("markdown"));
        snap_args.insert("max_chars".to_owned(), json!(max_chars));
        if let Some(selector) = p.selector.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          snap_args.insert("selector".to_owned(), json!(selector));
        }
        let out = self
          .call_session_mcp(&parts, &base, &p.session_id, "snapshot", Value::Object(snap_args))
          .await?;
        let extraction_prompt = build_extraction_prompt(instruction, p.schema.as_ref());
        let mut payload = json!({
          "sessionId": p.session_id,
          "instruction": instruction,
          "format": "markdown",
          "maxChars": max_chars,
          "snapshot": out.text,
          "schemaValid": p.schema.is_some(),
          "extractionPrompt": extraction_prompt,
        });
        if let Some(selector) = p.selector.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          payload["selector"] = json!(selector);
        }
        if let Some(schema) = p.schema {
          payload["schema"] = schema;
        }
        Ok(payload)
      }
      .await,
    )
  }
}

fn viewport_json(viewport: &ViewportInput) -> Value {
  json!({ "width": viewport.width, "height": viewport.height })
}

fn geolocation_json(geo: &GeolocationInput) -> Value {
  let mut out = serde_json::Map::new();
  out.insert("latitude".to_owned(), json!(geo.latitude));
  out.insert("longitude".to_owned(), json!(geo.longitude));
  if let Some(accuracy) = geo.accuracy {
    out.insert("accuracy".to_owned(), json!(accuracy));
  }
  Value::Object(out)
}

pub(super) fn build_session_command(p: &ControlSession) -> Result<Value, Failure> {
  let action = p.action.trim().to_ascii_lowercase();
  match action.as_str() {
    "navigate" => {
      let url = p
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| Failure {
          field: Some("url".to_owned()),
          ..Failure::new("invalid", "url is required for navigate")
        })?;
      Ok(json!({ "type": "navigate", "url": url }))
    },
    "go_back" => Ok(json!({ "type": "go_back" })),
    "go_forward" => Ok(json!({ "type": "go_forward" })),
    "reload" => Ok(json!({ "type": "reload" })),
    "new_tab" => {
      let mut out = serde_json::Map::new();
      out.insert("type".to_owned(), json!("new_tab"));
      if let Some(url) = p.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        out.insert("url".to_owned(), json!(url));
      }
      Ok(Value::Object(out))
    },
    "select_page" => {
      let page = p
        .page
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Failure {
          field: Some("page".to_owned()),
          ..Failure::new("invalid", "page is required for select_page")
        })?;
      Ok(json!({ "type": "select_page", "page": page }))
    },
    "close_tab" => {
      let page = p
        .page
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Failure {
          field: Some("page".to_owned()),
          ..Failure::new("invalid", "page is required for close_tab")
        })?;
      Ok(json!({ "type": "close_page", "page": page }))
    },
    "set_emulation" => {
      let mut out = serde_json::Map::new();
      out.insert("type".to_owned(), json!("set_emulation"));
      if let Some(device) = &p.device {
        out.insert("device".to_owned(), json!(device));
      }
      if let Some(viewport) = &p.viewport {
        out.insert("viewport".to_owned(), viewport_json(viewport));
      }
      if let Some(color_scheme) = &p.color_scheme {
        out.insert("colorScheme".to_owned(), json!(color_scheme));
      }
      if let Some(locale) = &p.locale {
        out.insert("locale".to_owned(), json!(locale));
      }
      if let Some(timezone) = &p.timezone {
        out.insert("timezone".to_owned(), json!(timezone));
      }
      if let Some(geolocation) = &p.geolocation {
        out.insert("geolocation".to_owned(), geolocation_json(geolocation));
      }
      if let Some(clear_geolocation) = p.clear_geolocation {
        out.insert("clearGeolocation".to_owned(), json!(clear_geolocation));
      }
      if let Some(user_agent) = &p.user_agent {
        out.insert("userAgent".to_owned(), json!(user_agent));
      }
      Ok(Value::Object(out))
    },
    _ => Err(Failure {
      field: Some("action".to_owned()),
      ..Failure::new(
        "invalid",
        "action must be navigate, go_back, go_forward, reload, new_tab, select_page, close_tab, or set_emulation",
      )
    }),
  }
}

fn is_failed_network_entry(entry: &Value) -> bool {
  let status = entry["status"].as_u64().unwrap_or(0);
  if status == 0 {
    return true;
  }
  if status >= 400 {
    let unprompted_favicon = status == 404
      && entry["url"]
        .as_str()
        .and_then(|raw| url::Url::parse(raw).ok())
        .is_some_and(|parsed| parsed.path() == "/favicon.ico");
    return !unprompted_favicon;
  }
  false
}

/// Ensures `get_run_screenshot` only returns genuine `image/*` artifacts,
/// rejecting non-image blobs such as `trace.zip` or `video.webm`.
pub(super) fn ensure_image_mime(
  artifact_name: &str,
  run_id: &str,
  encoded_name: &str,
  mime_type: &str,
) -> Result<String, Failure> {
  if mime_type.to_ascii_lowercase().starts_with("image/") {
    Ok(mime_type.to_owned())
  } else {
    Err(Failure {
      field: Some("name".to_owned()),
      ..Failure::new(
        "invalid",
        format!(
          "artifact `{artifact_name}` has media type `{mime_type}`, not an image; read it via MCP resource \
           ferricheck://runs/{run_id}/artifacts/{encoded_name} instead"
        ),
      )
    })
  }
}

fn pick_screenshot_artifact(run: &Value) -> Option<String> {
  let screenshots: Vec<&Value> = run["artifacts"]
    .as_array()
    .into_iter()
    .flatten()
    .filter(|artifact| {
      artifact["kind"].as_str() == Some("screenshot")
        || artifact["contentType"]
          .as_str()
          .is_some_and(|ct| ct.starts_with("image/"))
    })
    .collect();
  screenshots
    .iter()
    .find(|artifact| {
      artifact["name"].as_str().is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("fail") || lower.contains("error") || lower.contains("screenshot")
      })
    })
    .or_else(|| screenshots.first())
    .and_then(|artifact| artifact["name"].as_str().map(str::to_owned))
}

fn require_uuid(field: &str, raw: &str) -> Result<String, Failure> {
  let trimmed = raw.trim();
  trimmed
    .parse::<uuid::Uuid>()
    .map(|id| id.to_string())
    .map_err(|_| Failure {
      field: Some(field.to_owned()),
      ..Failure::new("invalid", format!("{field} must be a valid UUID"))
    })
}

pub(super) fn build_session_bdd_args(p: &SessionRunBdd) -> Result<Value, Failure> {
  let feature = p.feature.as_deref().map(str::trim).filter(|s| !s.is_empty());
  let has_features = p.features.as_ref().is_some_and(|f| !f.is_empty());
  match (feature, has_features) {
    (Some(_), true) => {
      return Err(Failure {
        field: Some("feature".to_owned()),
        ..Failure::new(
          "invalid",
          "provide either feature (inline Gherkin) or features (file globs), not both",
        )
      });
    },
    (None, false) => {
      return Err(Failure {
        field: Some("feature".to_owned()),
        ..Failure::new("invalid", "provide feature (inline Gherkin) or features (file globs)")
      });
    },
    _ => {},
  }
  let mut args = serde_json::Map::new();
  if let Some(gherkin) = feature {
    args.insert("gherkin".to_owned(), json!(gherkin));
  }
  if let Some(features) = &p.features
    && !features.is_empty()
  {
    args.insert("features".to_owned(), json!(features));
  }
  if let Some(steps) = &p.steps
    && !steps.is_empty()
  {
    args.insert("steps".to_owned(), json!(steps));
  }
  if let Some(tags) = p.tags.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    args.insert("tags".to_owned(), json!(tags));
  }
  if let Some(grep) = p.grep.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    args.insert("grep".to_owned(), json!(grep));
  }
  if let Some(dry_run) = p.dry_run {
    args.insert("dry_run".to_owned(), json!(dry_run));
  }
  if let Some(fail_fast) = p.fail_fast {
    args.insert("fail_fast".to_owned(), json!(fail_fast));
  }
  if let Some(strict) = p.strict {
    args.insert("strict".to_owned(), json!(strict));
  }
  if let Some(timeout) = p.step_timeout_ms {
    args.insert("step_timeout".to_owned(), json!(timeout));
  }
  if let Some(world_parameters) = &p.world_parameters {
    args.insert("world_parameters".to_owned(), world_parameters.clone());
  }
  Ok(Value::Object(args))
}

const MAX_EXTRACTION_SCHEMA_BYTES: usize = 64 * 1024;
const MAX_EXTRACTION_SCHEMA_DEPTH: usize = 32;

pub(super) fn validate_extraction_schema(schema: &Value) -> Result<(), Failure> {
  let serialized_len = serde_json::to_string(schema).map_or(usize::MAX, |s| s.len());
  if serialized_len > MAX_EXTRACTION_SCHEMA_BYTES {
    return Err(Failure {
      field: Some("schema".to_owned()),
      ..Failure::new("invalid", "schema must be at most 64 KiB")
    });
  }
  validate_schema_node(schema, 0).map_err(|msg| Failure {
    field: Some("schema".to_owned()),
    ..Failure::new("invalid", msg)
  })
}

fn validate_schema_node(node: &Value, depth: usize) -> Result<(), String> {
  if depth > MAX_EXTRACTION_SCHEMA_DEPTH {
    return Err("schema nesting exceeds maximum depth of 32".to_owned());
  }
  let Some(obj) = node.as_object() else {
    return Err("schema must be a JSON Schema object".to_owned());
  };
  if let Some(ty) = obj.get("type") {
    let valid_type_name = |name: &str| {
      matches!(
        name,
        "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
      )
    };
    match ty {
      Value::String(name) if valid_type_name(name) => {},
      Value::Array(names)
        if !names.is_empty() && names.iter().all(|item| item.as_str().is_some_and(valid_type_name)) => {},
      _ => return Err("invalid JSON Schema `type` keyword".to_owned()),
    }
  }
  if let Some(required) = obj.get("required")
    && !required
      .as_array()
      .is_some_and(|items| items.iter().all(Value::is_string))
  {
    return Err("JSON Schema `required` must be an array of strings".to_owned());
  }
  if let Some(enum_vals) = obj.get("enum")
    && enum_vals.as_array().is_none_or(Vec::is_empty)
  {
    return Err("JSON Schema `enum` must be a non-empty array".to_owned());
  }
  for map_key in ["properties", "$defs", "definitions"] {
    if let Some(sub) = obj.get(map_key) {
      let Some(map) = sub.as_object() else {
        return Err(format!("JSON Schema `{map_key}` must be an object"));
      };
      for child in map.values() {
        validate_schema_node(child, depth + 1)?;
      }
    }
  }
  if let Some(items) = obj.get("items") {
    match items {
      Value::Bool(_) => {},
      Value::Object(_) => validate_schema_node(items, depth + 1)?,
      Value::Array(list) => {
        for child in list {
          validate_schema_node(child, depth + 1)?;
        }
      },
      _ => return Err("JSON Schema `items` must be a schema object, boolean, or array".to_owned()),
    }
  }
  if let Some(additional) = obj.get("additionalProperties") {
    match additional {
      Value::Bool(_) => {},
      Value::Object(_) => validate_schema_node(additional, depth + 1)?,
      _ => return Err("JSON Schema `additionalProperties` must be a boolean or schema object".to_owned()),
    }
  }
  for comb in ["anyOf", "oneOf", "allOf"] {
    if let Some(list) = obj.get(comb) {
      let Some(arr) = list.as_array().filter(|a| !a.is_empty()) else {
        return Err(format!("JSON Schema `{comb}` must be a non-empty array"));
      };
      for child in arr {
        validate_schema_node(child, depth + 1)?;
      }
    }
  }
  Ok(())
}

fn build_extraction_prompt(instruction: &str, schema: Option<&Value>) -> String {
  match schema {
    Some(schema) => format!(
      "Extract the requested data from the captured page Markdown snapshot below.\n\
       Instruction: {instruction}\n\
       Return ONLY valid JSON conforming strictly to this JSON Schema:\n{schema}"
    ),
    None => format!(
      "Extract the requested data from the captured page Markdown snapshot below as concise structured JSON.\n\
       Instruction: {instruction}"
    ),
  }
}

fn session_snapshot_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "format", "snapshot"],
    "properties": {
      "sessionId": { "type": "string" },
      "format": { "type": "string", "enum": ["aria", "markdown"] },
      "snapshot": { "type": "string" },
      "structured": { "type": ["object", "null"] },
    },
  }))
}

fn session_script_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "output"],
    "properties": {
      "sessionId": { "type": "string" },
      "output": { "type": "string" },
      "structured": { "type": ["object", "null"] },
    },
  }))
}

fn session_screenshot_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "mimeType", "imageCount"],
    "properties": {
      "sessionId": { "type": "string" },
      "mimeType": { "type": "string" },
      "imageCount": { "type": "integer" },
      "text": { "type": "string" },
    },
  }))
}

fn session_search_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "query", "matches"],
    "properties": {
      "sessionId": { "type": "string" },
      "query": { "type": "string" },
      "matches": { "type": "string" },
      "structured": { "type": ["object", "null"] },
    },
  }))
}

fn session_diagnostics_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "kind"],
    "properties": {
      "sessionId": { "type": "string" },
      "kind": { "type": "string" },
      "console": {},
      "network": {},
      "pages": { "type": ["object", "null"] },
      "emulation": { "type": ["object", "null"] },
      "output": { "type": "string" },
      "structured": { "type": ["object", "null"] },
    },
  }))
}

fn session_webmcp_tools_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "output"],
    "properties": {
      "sessionId": { "type": "string" },
      "output": { "type": "string" },
      "structured": { "type": ["object", "null"] },
    },
  }))
}

fn session_webmcp_call_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "tool", "output"],
    "properties": {
      "sessionId": { "type": "string" },
      "tool": { "type": "string" },
      "output": { "type": "string" },
      "structured": { "type": ["object", "null"] },
    },
  }))
}

fn session_bdd_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "output"],
    "properties": {
      "sessionId": { "type": "string" },
      "output": { "type": "string" },
      "result": { "type": ["object", "null"] },
    },
  }))
}

fn session_extract_output() -> std::sync::Arc<rmcp::model::JsonObject> {
  output_shape(json!({
    "type": "object",
    "required": ["sessionId", "instruction", "format", "maxChars", "snapshot", "schemaValid", "extractionPrompt"],
    "properties": {
      "sessionId": { "type": "string" },
      "instruction": { "type": "string" },
      "selector": { "type": ["string", "null"] },
      "format": { "type": "string" },
      "maxChars": { "type": "integer" },
      "snapshot": { "type": "string" },
      "schema": { "type": ["object", "null"] },
      "schemaValid": { "type": "boolean" },
      "extractionPrompt": { "type": "string" },
    },
  }))
}

/// The logical toolset a tool belongs to, used by `?toolsets=` filtering.
pub(super) fn toolset_of(name: &str) -> Option<&'static str> {
  match name {
    "list_checks" | "get_check" | "get_check_history" | "get_check_values" | "create_check" | "update_check"
    | "delete_check" | "pause_check" | "resume_check" | "mute_check" | "test_check" | "run_check"
    | "trigger_checks" | "move_checks" | "deploy" => Some("checks"),
    "list_runs" | "get_run" | "get_run_context" | "get_run_network" | "get_run_screenshot" | "diagnose_run"
    | "get_job" | "wait_for_job" | "get_batch" | "wait_for_batch" | "create_share_link" | "list_share_links"
    | "revoke_share_link" => Some("runs"),
    "list_incidents"
    | "list_org_incidents"
    | "get_incident"
    | "open_incident"
    | "update_incident"
    | "acknowledge_incident"
    | "resolve_incident"
    | "comment_on_incident"
    | "start_incident_agent"
    | "get_incident_paging"
    | "get_postmortem"
    | "write_postmortem"
    | "list_follow_ups"
    | "add_follow_up" => Some("incidents"),
    "create_session"
    | "list_sessions"
    | "get_session"
    | "get_session_evidence"
    | "control_session"
    | "take_session_control"
    | "release_session_control"
    | "export_session"
    | "connect_session"
    | "extend_session"
    | "end_session"
    | "request_human"
    | "answer_session_human_request"
    | "list_browser_files"
    | "list_browser_profiles"
    | "create_browser_profile"
    | "clear_browser_profile"
    | "list_agent_runs"
    | "start_agent_run"
    | "get_agent_run"
    | "cancel_agent_run"
    | "approve_agent_action"
    | "reject_agent_action" => Some("sessions"),
    "session_snapshot"
    | "session_run_script"
    | "session_screenshot"
    | "session_search_page"
    | "session_diagnostics"
    | "session_webmcp_tools"
    | "session_webmcp_call"
    | "session_run_bdd"
    | "session_extract" => Some("browser"),
    "start_suite_run" | "run_suite_files" | "list_suite_runs" | "get_suite_run" | "wait_for_suite_run"
    | "list_failing_tests" | "list_suites" | "list_suite_tests" | "mute_test" | "unmute_test" => Some("suites"),
    "list_channels"
    | "list_escalation_policies"
    | "who_is_on_call"
    | "create_override"
    | "list_deliveries"
    | "list_alert_routes"
    | "create_alert_route"
    | "update_alert_route"
    | "delete_alert_route"
    | "list_maintenance_windows"
    | "create_maintenance_window"
    | "update_maintenance_window"
    | "delete_maintenance_window" => Some("alerting"),
    "list_status_pages" | "get_status_page" | "publish_incident" | "post_status_update" => Some("status"),
    "list_variables" | "set_variable" | "delete_variable" | "list_environments" | "create_environment"
    | "rename_environment" | "delete_environment" => Some("secrets"),
    "list_organizations" | "list_projects" | "get_project" | "get_project_setup" | "create_project"
    | "list_locations" | "list_tunnels" | "get_tunnel" => Some("projects"),
    "list_visual_changes" | "review_visual_changes" | "merge_visual_baselines" => Some("visual"),
    "list_slos" | "get_slo" | "create_slo" | "delete_slo" => Some("slos"),
    "list_change_events" | "create_change_event" | "delete_change_event" => Some("change_events"),
    "list_bot_auth_keys" | "rotate_bot_auth_key" | "revoke_bot_auth_key" => Some("bot_auth"),
    _ => None,
  }
}

/// Expands a comma-separated `?toolsets=` query parameter into the set of
/// allowed logical toolsets.
///
/// - Returns `None` when no non-empty tokens were supplied or when `"all"` is
///   present (unfiltered).
/// - Returns `Some(Vec::new())` when non-empty tokens were supplied but none
///   were recognized (fail-closed rather than silently exposing all tools).
pub(super) fn parse_toolsets(raw: &str) -> Option<Vec<&'static str>> {
  let mut saw_token = false;
  let mut selected: Vec<&'static str> = Vec::new();
  for token in raw.split(',').map(|item| item.trim().to_ascii_lowercase()) {
    if token.is_empty() {
      continue;
    }
    saw_token = true;
    match token.as_str() {
      "all" => return None,
      "triage" => selected.extend(["checks", "runs", "incidents", "sessions", "browser"]),
      "authoring" => selected.extend(["checks", "runs", "sessions", "browser", "secrets"]),
      "ci" => selected.extend(["runs", "suites", "visual"]),
      "checks" => selected.push("checks"),
      "runs" => selected.push("runs"),
      "incidents" => selected.push("incidents"),
      "sessions" => selected.push("sessions"),
      "browser" => selected.push("browser"),
      "suites" => selected.push("suites"),
      "alerting" => selected.push("alerting"),
      "status" => selected.push("status"),
      "secrets" => selected.push("secrets"),
      "projects" => selected.push("projects"),
      "visual" => selected.push("visual"),
      "slos" => selected.push("slos"),
      "change_events" | "change-events" => selected.push("change_events"),
      "bot_auth" | "bot-auth" => selected.push("bot_auth"),
      _ => {},
    }
  }
  if !saw_token {
    return None;
  }
  selected.sort_unstable();
  selected.dedup();
  Some(selected)
}
