//! What the runner does to a session's browser with a ferridriver script
//! connected to it over CDP: start it signed in from a storage state, and
//! read its storage state back. Each script runs as the session's own
//! processes do, in its sandbox when it has one, against the browser's
//! default context, which a CDP client connecting later is handed too.

use std::time::Duration;

use serde::Deserialize;
use uuid::Uuid;

use crate::exec::Context;
use crate::exec::browser::{command, first_lines, job_dir, run_child};
use crate::secrets::Secrets;

const SCRIPT_TIME: Duration = Duration::from_secs(60);
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

const SET_STATE: &str = r"
const browser = await chromium().connectOverCDP(args[0]);
await browser.contexts()[0].setStorageState(args[1]);
return true;
";
/// Where the state is written for the script to read: a file, so no value
/// of it reaches a command line.
const STATE_FILE: &str = "starting-state.json";

const GET_STATE: &str = r"
const browser = await chromium().connectOverCDP(args[0]);
return await browser.contexts()[0].storageState();
";

#[derive(Deserialize)]
struct RunOutput {
  status: String,
  #[serde(default)]
  value: serde_json::Value,
  #[serde(default)]
  error: serde_json::Value,
}

/// Runs `source` with `args` against the browser at `browser`, a `DevTools`
/// endpoint as the session's processes reach it, and answers its value.
async fn run(ctx: &Context, job: Uuid, name: &str, source: &str, args: &[&str]) -> anyhow::Result<serde_json::Value> {
  let dir = job_dir(ctx, job);
  tokio::fs::create_dir_all(&dir).await?;
  let file = format!("{name}.js");
  tokio::fs::write(dir.join(&file), source).await?;
  let mut script = command(ctx, &dir, &Secrets::default());
  script.args(["run", "--no-inherit", "--json", &file, "--"]).args(args);
  let finished = run_child(script, SCRIPT_TIME, MAX_OUTPUT)
    .await
    .map_err(|(_, error)| anyhow::anyhow!("could not run ferridriver: {error}"))?;
  let _ = tokio::fs::remove_file(dir.join(&file)).await;
  match serde_json::from_str::<RunOutput>(&finished.stdout) {
    Ok(output) if output.status == "ok" => Ok(output.value),
    Ok(output) => anyhow::bail!("{}", output.error["message"].as_str().unwrap_or("the script failed")),
    Err(_) => anyhow::bail!("ferridriver run failed:\n{}", first_lines(&finished.stderr, 20)),
  }
}

/// Signs the browser in from `state`, before any page opens.
pub(crate) async fn set_state(
  ctx: &Context,
  job: Uuid,
  browser: &str,
  state: &serde_json::Value,
) -> anyhow::Result<()> {
  let dir = job_dir(ctx, job);
  tokio::fs::create_dir_all(&dir).await?;
  let file = dir.join(STATE_FILE);
  tokio::fs::write(&file, state.to_string()).await?;
  let set = run(ctx, job, "set-state", SET_STATE, &[browser, &format!("./{STATE_FILE}")]).await;
  let _ = tokio::fs::remove_file(&file).await;
  set
    .map(|_| ())
    .map_err(|error| anyhow::anyhow!("could not start from the browser file: {error:#}"))
}

/// The browser's storage state as it stands: cookies and local storage.
pub(crate) async fn get_state(ctx: &Context, job: Uuid, browser: &str) -> anyhow::Result<serde_json::Value> {
  run(ctx, job, "get-state", GET_STATE, &[browser]).await
}
