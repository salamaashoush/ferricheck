//! The job's proxy credentials for a served browser. A session's browser
//! leaves through the job's egress proxy, which wants the job's own
//! credentials, and Chromium asks for them on every page: the session's
//! own, and those of contexts its clients create, which no client of the
//! session knows the credentials for. A `DevTools` connection of the
//! runner's own attaches to every target as it starts, before it can send
//! a request, and answers the proxy's challenges; every other request it
//! intercepts goes on untouched.

use std::collections::HashSet;

use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::egress::Settings;

/// Challenges remembered so each is answered once: a proxy refusing the
/// credentials asks again, and is then refused rather than asked forever.
const REMEMBERED: usize = 10_000;
/// Commands waiting for the browser; the reader waits when it is full.
const QUEUE: usize = 1024;

/// Answers proxy challenges for the browser until dropped.
pub(crate) struct Credentials(tokio::task::JoinHandle<()>);

impl Drop for Credentials {
  fn drop(&mut self) {
    self.0.abort();
  }
}

fn auto_attach() -> Value {
  json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true })
}

/// Connects to the browser at `endpoint` and arms every target, present
/// and future, with the proxy's credentials. Returns once the browser has
/// agreed to hold new targets until they are armed.
pub(crate) async fn arm(endpoint: &str, local: &reqwest::Client, egress: &Settings) -> anyhow::Result<Credentials> {
  let http = endpoint.replacen("ws://", "http://", 1);
  let socket = ferricheck_core::recording::websocket(local.get(http)).await?;
  let (mut sink, mut stream) = socket.split();
  let attach = json!({ "id": 0, "method": "Target.setAutoAttach", "params": auto_attach() });
  sink.send(Message::Text(attach.to_string().into())).await?;
  let (writer, mut outgoing) = mpsc::channel::<Value>(QUEUE);
  let mut early = Vec::new();
  loop {
    match stream.next().await {
      Some(Ok(Message::Text(text))) => {
        let message: Value = serde_json::from_str(&text).unwrap_or_default();
        if message["id"] == 0 {
          if let Some(error) = message.get("error") {
            anyhow::bail!("the browser refused to attach to its targets: {error}");
          }
          break;
        }
        // Targets already open attach before the answer does.
        early.push(message);
      },
      Some(Ok(_)) => {},
      Some(Err(error)) => return Err(error.into()),
      None => anyhow::bail!("the browser closed its DevTools connection"),
    }
  }
  let answers = Answers {
    writer,
    next: 0,
    answered: HashSet::new(),
    username: egress.username.clone(),
    password: egress.password.clone(),
  };
  let task = tokio::spawn(async move {
    let send = async move {
      while let Some(message) = outgoing.recv().await {
        if sink.send(Message::Text(message.to_string().into())).await.is_err() {
          return;
        }
      }
    };
    let read = async move {
      let mut answers = answers;
      for message in early {
        answers.handle(&message).await;
      }
      while let Some(Ok(message)) = stream.next().await {
        if let Message::Text(text) = message
          && let Ok(message) = serde_json::from_str::<Value>(&text)
        {
          answers.handle(&message).await;
        }
      }
    };
    tokio::select! {
      () = send => {},
      () = read => {},
    }
  });
  Ok(Credentials(task))
}

struct Answers {
  writer: mpsc::Sender<Value>,
  next: u64,
  answered: HashSet<String>,
  username: String,
  password: String,
}

impl Answers {
  async fn command(&mut self, session: &str, method: &str, params: Value) {
    self.next += 1;
    let message = json!({ "id": self.next, "sessionId": session, "method": method, "params": params });
    let _ = self.writer.send(message).await;
  }

  async fn handle(&mut self, message: &Value) {
    let session = message["sessionId"].as_str().unwrap_or_default().to_owned();
    let params = &message["params"];
    match message["method"].as_str() {
      Some("Target.attachedToTarget") => {
        let Some(attached) = params["sessionId"].as_str() else {
          return;
        };
        // In order on one session: interception is on before the target
        // runs, and the targets it starts are held the same way.
        let fetch = json!({ "handleAuthRequests": true, "patterns": [{ "urlPattern": "*" }] });
        self.command(attached, "Fetch.enable", fetch).await;
        self.command(attached, "Target.setAutoAttach", auto_attach()).await;
        self
          .command(attached, "Runtime.runIfWaitingForDebugger", json!({}))
          .await;
      },
      Some("Fetch.requestPaused") => {
        let request = json!({ "requestId": params["requestId"] });
        self.command(&session, "Fetch.continueRequest", request).await;
      },
      Some("Fetch.authRequired") => {
        let request = params["requestId"].as_str().unwrap_or_default().to_owned();
        let response = if params["authChallenge"]["source"] != "Proxy" {
          json!({ "response": "Default" })
        } else if self.answered.contains(&request) {
          json!({ "response": "CancelAuth" })
        } else {
          if self.answered.len() >= REMEMBERED {
            self.answered.clear();
          }
          self.answered.insert(request.clone());
          json!({ "response": "ProvideCredentials", "username": self.username, "password": self.password })
        };
        let answer = json!({ "requestId": request, "authChallengeResponse": response });
        self.command(&session, "Fetch.continueWithAuth", answer).await;
      },
      _ => {},
    }
  }
}
