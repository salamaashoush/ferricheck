//! The pod a job runs in on Kubernetes, as the manifest `kubectl create`
//! takes, and the network policy a runner checks is in place before it
//! starts one.
//!
//! The pod is the container `spec` describes for Docker, made of what
//! Kubernetes has for each part: the `RuntimeClass` (gVisor or Kata) is the
//! isolation boundary; the job's directories are host paths, so the pod
//! runs on the runner's own node; and the bridge's pipe is a connection
//! the runner opens to the pod, since a pod cannot be given no network.
//! A network policy denies the pod every connection of its own and admits
//! only the runner's.

use std::path::Path;
use std::time::Duration;

use ferricheck_core::sandbox::{BRIDGE_PORT, PROGRAM, TOKEN_ENV};
use serde_json::{Value, json};

use super::spec::{Limits, Mount, SCRATCH, SpecError, check_user};

/// The label every job pod carries and the network policy selects.
pub const ROLE_LABEL: &str = "ferricheck.role";
pub const ROLE: &str = "sandbox-job";
/// The container in the pod that `kubectl exec` runs in.
pub const CONTAINER: &str = "job";

/// The runner's own pod, which owns its jobs' pods: deleting it deletes
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
  pub name: String,
  pub uid: String,
}

/// Everything that decides a job's pod.
#[derive(Debug, Clone)]
pub struct PodSpec<'a> {
  pub name: &'a str,
  pub namespace: &'a str,
  pub image: &'a str,
  pub user: &'a str,
  pub limits: Limits,
  pub mounts: &'a [Mount],
  pub listen: u16,
  pub deadline: Duration,
  pub labels: &'a [(&'a str, String)],
  pub runtime_class: &'a str,
  /// The node the runner runs on, where the job's directories are.
  pub node: &'a str,
  pub owner: Option<&'a Owner>,
  /// A profile under the kubelet's seccomp directory in place of the
  /// runtime's default one.
  pub seccomp: Option<&'a Path>,
  pub token: &'a str,
}

pub fn manifest(spec: &PodSpec<'_>) -> Result<Value, SpecError> {
  let (uid, gid) = check_user(spec.user)?;
  let limits = spec.limits;
  let mut labels = serde_json::Map::new();
  labels.insert(ROLE_LABEL.to_owned(), ROLE.into());
  for (name, value) in spec.labels {
    labels.insert((*name).to_owned(), value.clone().into());
  }
  let mut metadata = json!({ "name": spec.name, "namespace": spec.namespace, "labels": labels });
  if let Some(owner) = spec.owner {
    metadata["ownerReferences"] = json!([{ "apiVersion": "v1", "kind": "Pod", "name": owner.name, "uid": owner.uid }]);
  }
  let mut volumes = vec![
    json!({ "name": "scratch", "emptyDir": { "sizeLimit": format!("{}Mi", limits.disk_mb) } }),
    json!({ "name": "shm", "emptyDir": { "medium": "Memory", "sizeLimit": format!("{}Mi", limits.shm_mb()) } }),
  ];
  let mut mounts = vec![
    json!({ "name": "scratch", "mountPath": SCRATCH }),
    json!({ "name": "shm", "mountPath": "/dev/shm" }),
  ];
  for (index, mount) in spec.mounts.iter().enumerate() {
    let path = super::spec::mount_path(mount)?;
    let name = format!("job-{index}");
    volumes.push(json!({ "name": name, "hostPath": { "path": path, "type": "Directory" } }));
    mounts.push(json!({ "name": name, "mountPath": path, "readOnly": !mount.writable }));
  }
  let seccomp = match spec.seccomp {
    Some(profile) => json!({ "type": "Localhost", "localhostProfile": profile.display().to_string() }),
    None => json!({ "type": "RuntimeDefault" }),
  };
  let resources = json!({
    "cpu": format!("{}", limits.cpus),
    "memory": format!("{}Mi", limits.memory_mb),
    "ephemeral-storage": format!("{}Mi", limits.disk_mb),
  });
  let mut env: Vec<Value> = [
    ("HOME", SCRATCH.to_owned()),
    ("TMPDIR", SCRATCH.to_owned()),
    ("XDG_CACHE_HOME", format!("{SCRATCH}/.cache")),
    ("XDG_CONFIG_HOME", format!("{SCRATCH}/.config")),
  ]
  .into_iter()
  .map(|(name, value)| json!({ "name": name, "value": value }))
  .collect();
  env.push(json!({ "name": TOKEN_ENV, "value": spec.token }));
  let deadline = spec.deadline.as_secs().max(1);
  Ok(json!({
    "apiVersion": "v1",
    "kind": "Pod",
    "metadata": metadata,
    "spec": {
      "runtimeClassName": spec.runtime_class,
      "restartPolicy": "Never",
      "activeDeadlineSeconds": deadline,
      "terminationGracePeriodSeconds": 1,
      "automountServiceAccountToken": false,
      "enableServiceLinks": false,
      "hostNetwork": false,
      "hostPID": false,
      "hostIPC": false,
      // Names are resolved by the job's egress proxy; the pod asks no one.
      "dnsPolicy": "None",
      "dnsConfig": { "nameservers": ["127.0.0.1"] },
      "affinity": { "nodeAffinity": { "requiredDuringSchedulingIgnoredDuringExecution": {
        "nodeSelectorTerms": [{ "matchFields": [{ "key": "metadata.name", "operator": "In", "values": [spec.node] }] }],
      } } },
      "securityContext": {
        "runAsNonRoot": true,
        "runAsUser": uid,
        "runAsGroup": gid,
        "seccompProfile": seccomp,
      },
      "containers": [{
        "name": CONTAINER,
        "image": spec.image,
        "imagePullPolicy": "IfNotPresent",
        "command": [
          PROGRAM, "bridge",
          "--listen", format!("127.0.0.1:{}", spec.listen),
          "--accept", format!("0.0.0.0:{BRIDGE_PORT}"),
          "--deadline", deadline.to_string(),
        ],
        "env": env,
        "ports": [{ "name": "bridge", "containerPort": BRIDGE_PORT }],
        "resources": { "requests": resources, "limits": resources },
        "securityContext": {
          "privileged": false,
          "allowPrivilegeEscalation": false,
          "readOnlyRootFilesystem": true,
          "capabilities": { "drop": ["ALL"] },
        },
        "volumeMounts": mounts,
      }],
      "volumes": volumes,
    },
  }))
}

/// Why a network policy does not isolate the job pods, if it does not: it
/// must select them, deny them every connection of their own, and admit
/// connections only on the bridge's port.
pub fn isolates(policy: &Value) -> Result<(), String> {
  let spec = &policy["spec"];
  if spec["podSelector"]["matchLabels"][ROLE_LABEL] != ROLE {
    return Err(format!("it does not select pods labelled {ROLE_LABEL}={ROLE}"));
  }
  let types: Vec<&str> = spec["policyTypes"]
    .as_array()
    .map(|types| types.iter().filter_map(Value::as_str).collect())
    .unwrap_or_default();
  if !types.contains(&"Egress") || !types.contains(&"Ingress") {
    return Err("its policyTypes must name both Ingress and Egress".to_owned());
  }
  if spec["egress"].as_array().is_some_and(|rules| !rules.is_empty()) {
    return Err("it allows job pods connections of their own; its egress must be empty".to_owned());
  }
  let ingress = spec["ingress"].as_array().map(Vec::as_slice).unwrap_or_default();
  for rule in ingress {
    let ports = rule["ports"].as_array().map(Vec::as_slice).unwrap_or_default();
    let only_bridge = !ports.is_empty()
      && ports
        .iter()
        .all(|port| port["port"] == BRIDGE_PORT || port["port"] == "bridge");
    if !only_bridge {
      return Err(format!(
        "an ingress rule admits more than the bridge's port {BRIDGE_PORT}"
      ));
    }
    if rule["from"].as_array().is_none_or(Vec::is_empty) {
      return Err("an ingress rule admits connections from anywhere".to_owned());
    }
  }
  Ok(())
}

/// What a pod's status says about it starting: its address once it runs,
/// or why it never will.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
  Running(String),
  Waiting,
  Failed(String),
}

#[must_use]
pub fn started(pod: &Value) -> Started {
  let status = &pod["status"];
  let container = status["containerStatuses"]
    .as_array()
    .and_then(|statuses| statuses.iter().find(|status| status["name"] == CONTAINER));
  if let Some(waiting) = container.map(|status| &status["state"]["waiting"])
    && let Some(reason) = waiting["reason"].as_str()
    && matches!(
      reason,
      "ErrImagePull" | "ImagePullBackOff" | "InvalidImageName" | "CreateContainerConfigError" | "CreateContainerError"
    )
  {
    let message = waiting["message"].as_str().unwrap_or_default();
    return Started::Failed(format!("{reason}: {message}").trim_end_matches([':', ' ']).to_owned());
  }
  match status["phase"].as_str() {
    Some("Running") => match status["podIP"].as_str() {
      Some(ip) if !ip.is_empty() => Started::Running(ip.to_owned()),
      _ => Started::Waiting,
    },
    Some(phase @ ("Failed" | "Succeeded")) => {
      let reason = status["reason"]
        .as_str()
        .or_else(|| status["message"].as_str())
        .unwrap_or(phase);
      Started::Failed(format!("the pod ended before it started: {reason}"))
    },
    _ => {
      let unschedulable = status["conditions"].as_array().and_then(|conditions| {
        conditions
          .iter()
          .find(|condition| condition["type"] == "PodScheduled" && condition["status"] == "False")
      });
      match unschedulable.and_then(|condition| condition["message"].as_str()) {
        Some(message) if unschedulable.is_some_and(|condition| condition["reason"] == "Unschedulable") => {
          Started::Failed(format!("the pod cannot be scheduled on the runner's node: {message}"))
        },
        _ => Started::Waiting,
      }
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const LIMITS: Limits = Limits {
    cpus: 1.5,
    memory_mb: 2048,
    pids: 512,
    disk_mb: 1024,
  };

  fn pod(mounts: &[Mount], owner: Option<&Owner>, seccomp: Option<&Path>) -> Value {
    let labels = [("ferricheck.job", "0192".to_owned())];
    manifest(&PodSpec {
      name: "ferricheck-job-0192",
      namespace: "runners",
      image: "registry.example.com/ferricheck-job@sha256:0123",
      user: "10001:10001",
      limits: LIMITS,
      mounts,
      listen: 41_234,
      deadline: Duration::from_secs(95),
      labels: &labels,
      runtime_class: "gvisor",
      node: "node-a",
      owner,
      seccomp,
      token: "t0ken",
    })
    .unwrap()
  }

  #[test]
  fn the_pod_runs_in_its_runtime_class_without_privilege_or_credentials() {
    let pod = pod(&[], None, None);
    let spec = &pod["spec"];
    assert_eq!(spec["runtimeClassName"], "gvisor");
    assert_eq!(spec["automountServiceAccountToken"], false);
    assert_eq!(spec["enableServiceLinks"], false);
    for host in ["hostNetwork", "hostPID", "hostIPC"] {
      assert_eq!(spec[host], false, "{host}");
    }
    assert_eq!(spec["restartPolicy"], "Never");
    assert_eq!(spec["securityContext"]["runAsNonRoot"], true);
    assert_eq!(spec["securityContext"]["runAsUser"], 10001);
    assert_eq!(spec["securityContext"]["seccompProfile"]["type"], "RuntimeDefault");
    let container = &spec["containers"][0];
    assert_eq!(container["securityContext"]["privileged"], false);
    assert_eq!(container["securityContext"]["allowPrivilegeEscalation"], false);
    assert_eq!(container["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(container["securityContext"]["capabilities"]["drop"], json!(["ALL"]));
    assert_eq!(
      pod["metadata"]["labels"][ROLE_LABEL], ROLE,
      "what the network policy selects"
    );
    assert_eq!(pod["metadata"]["labels"]["ferricheck.job"], "0192");
    assert!(pod["metadata"].get("ownerReferences").is_none());
  }

  #[test]
  fn the_pod_is_held_to_the_job_s_limits_and_deadline() {
    let pod = pod(&[], None, None);
    let container = &pod["spec"]["containers"][0];
    let wanted = json!({ "cpu": "1.5", "memory": "2048Mi", "ephemeral-storage": "1024Mi" });
    assert_eq!(container["resources"]["limits"], wanted);
    assert_eq!(
      container["resources"]["requests"], wanted,
      "guaranteed, so never evicted first"
    );
    assert_eq!(pod["spec"]["activeDeadlineSeconds"], 95);
    assert_eq!(
      pod["spec"]["volumes"][0],
      json!({ "name": "scratch", "emptyDir": { "sizeLimit": "1024Mi" } })
    );
    assert_eq!(
      pod["spec"]["volumes"][1],
      json!({ "name": "shm", "emptyDir": { "medium": "Memory", "sizeLimit": "512Mi" } })
    );
    let command: Vec<&str> = container["command"]
      .as_array()
      .unwrap()
      .iter()
      .map(|arg| arg.as_str().unwrap())
      .collect();
    assert_eq!(
      command,
      [
        PROGRAM,
        "bridge",
        "--listen",
        "127.0.0.1:41234",
        "--accept",
        "0.0.0.0:7070",
        "--deadline",
        "95"
      ]
    );
    assert!(
      container["env"]
        .as_array()
        .unwrap()
        .contains(&json!({ "name": TOKEN_ENV, "value": "t0ken" }))
    );
  }

  #[test]
  fn job_directories_are_host_paths_on_the_runner_s_node() {
    let mounts = [
      Mount {
        path: "/var/lib/ferricheck/runner-0/0192".into(),
        writable: true,
      },
      Mount {
        path: "/var/lib/ferricheck/runner-0/suites/trees/ab12".into(),
        writable: false,
      },
    ];
    let pod = pod(&mounts, None, None);
    let volumes = pod["spec"]["volumes"].as_array().unwrap();
    assert_eq!(
      volumes[2],
      json!({ "name": "job-0", "hostPath": { "path": "/var/lib/ferricheck/runner-0/0192", "type": "Directory" } })
    );
    let mounted = pod["spec"]["containers"][0]["volumeMounts"].as_array().unwrap();
    assert_eq!(
      mounted[3],
      json!({ "name": "job-1", "mountPath": "/var/lib/ferricheck/runner-0/suites/trees/ab12", "readOnly": true })
    );
    assert_eq!(
      pod["spec"]["affinity"]["nodeAffinity"]["requiredDuringSchedulingIgnoredDuringExecution"]["nodeSelectorTerms"][0]
        ["matchFields"][0],
      json!({ "key": "metadata.name", "operator": "In", "values": ["node-a"] })
    );
    let relative = [Mount {
      path: "relative".into(),
      writable: true,
    }];
    let refused = manifest(&PodSpec {
      mounts: &relative,
      ..base_spec()
    });
    assert!(matches!(refused, Err(SpecError::Path(_))));
  }

  fn base_spec() -> PodSpec<'static> {
    PodSpec {
      name: "p",
      namespace: "n",
      image: "i",
      user: "1:1",
      limits: LIMITS,
      mounts: &[],
      listen: 1,
      deadline: Duration::from_secs(1),
      labels: &[],
      runtime_class: "kata",
      node: "n",
      owner: None,
      seccomp: None,
      token: "t",
    }
  }

  #[test]
  fn the_runner_s_pod_owns_its_jobs_and_a_seccomp_profile_is_the_kubelet_s() {
    let owner = Owner {
      name: "ferricheck-runner-7d9".into(),
      uid: "4a3c".into(),
    };
    let pod = pod(&[], Some(&owner), Some(Path::new("ferricheck/job.json")));
    assert_eq!(
      pod["metadata"]["ownerReferences"],
      json!([{ "apiVersion": "v1", "kind": "Pod", "name": "ferricheck-runner-7d9", "uid": "4a3c" }])
    );
    assert_eq!(
      pod["spec"]["securityContext"]["seccompProfile"],
      json!({ "type": "Localhost", "localhostProfile": "ferricheck/job.json" })
    );
    for (user, refused) in [("0:0", SpecError::Root), ("x", SpecError::User("x".into()))] {
      assert_eq!(
        manifest(&PodSpec { user, ..base_spec() }).unwrap_err(),
        refused,
        "{user}"
      );
    }
  }

  fn policy(egress: &Value, ingress: &Value) -> Value {
    json!({ "spec": {
      "podSelector": { "matchLabels": { ROLE_LABEL: ROLE } },
      "policyTypes": ["Ingress", "Egress"],
      "egress": egress,
      "ingress": ingress,
    } })
  }

  #[test]
  fn only_a_policy_that_shuts_the_pods_in_is_accepted() {
    let runner =
      json!([{ "from": [{ "podSelector": { "matchLabels": { "app": "runner" } } }], "ports": [{ "port": 7070 }] }]);
    assert_eq!(isolates(&policy(&json!([]), &runner)), Ok(()));
    assert_eq!(
      isolates(&policy(&Value::Null, &Value::Null)),
      Ok(()),
      "admitting nothing is fine"
    );
    assert!(isolates(&policy(&json!([{ "to": [] }]), &runner)).is_err());
    let anyone = json!([{ "ports": [{ "port": 7070 }] }]);
    assert!(isolates(&policy(&json!([]), &anyone)).is_err());
    let any_port = json!([{ "from": [{ "podSelector": {} }] }]);
    assert!(isolates(&policy(&json!([]), &any_port)).is_err());
    let mut ingress_only = policy(&json!([]), &runner);
    ingress_only["spec"]["policyTypes"] = json!(["Ingress"]);
    assert!(isolates(&ingress_only).is_err(), "egress is not restricted");
    let mut elsewhere = policy(&json!([]), &json!([]));
    elsewhere["spec"]["podSelector"] = json!({ "matchLabels": { "app": "web" } });
    assert!(isolates(&elsewhere).is_err());
  }

  #[test]
  fn a_pod_starting_says_where_it_listens_or_why_it_cannot() {
    let running = json!({ "status": { "phase": "Running", "podIP": "10.1.2.3" } });
    assert_eq!(started(&running), Started::Running("10.1.2.3".into()));
    assert_eq!(started(&json!({ "status": { "phase": "Pending" } })), Started::Waiting);
    let pulling = json!({ "status": { "phase": "Pending", "containerStatuses": [{ "name": "job",
      "state": { "waiting": { "reason": "ImagePullBackOff", "message": "pull access denied" } } }] } });
    assert_eq!(
      started(&pulling),
      Started::Failed("ImagePullBackOff: pull access denied".into())
    );
    let full = json!({ "status": { "phase": "Pending", "conditions": [{ "type": "PodScheduled", "status": "False",
      "reason": "Unschedulable", "message": "0/3 nodes are available: 1 Insufficient memory." }] } });
    assert_eq!(
      started(&full),
      Started::Failed(
        "the pod cannot be scheduled on the runner's node: 0/3 nodes are available: 1 Insufficient memory.".into()
      )
    );
    let ended = json!({ "status": { "phase": "Failed", "reason": "DeadlineExceeded" } });
    assert_eq!(
      started(&ended),
      Started::Failed("the pod ended before it started: DeadlineExceeded".into())
    );
  }
}
