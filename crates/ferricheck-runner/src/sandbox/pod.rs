//! The pod a job runs in on Kubernetes, as the manifest `kubectl create`
//! takes, and the network policy a runner checks is in place before it
//! starts one.
//!
//! The pod is the container `spec` describes for Docker, made of what
//! Kubernetes has for each part: the `RuntimeClass` (gVisor or Kata) is the
//! isolation boundary; the job's work directories default to bounded
//! `emptyDir` volumes (satisfying the Kubernetes `restricted` Pod Security
//! Standard without node pinning) or optional `hostPath` volumes on the
//! runner's own node; and the bridge's pipe is a connection the runner opens
//! to the pod, since a pod cannot be given no network. A network policy
//! denies the pod every connection of its own and admits only the runner's.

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
/// Environment variable choosing how job work directories are backed on
/// Kubernetes (`emptyDir` by default, or `hostPath`).
pub const VOLUME_MODE_ENV: &str = "FERRICHECK_SANDBOX_VOLUME_MODE";

/// How job work directories are backed in a Kubernetes job pod.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VolumeMode {
  /// Bounded `emptyDir` volumes with `sizeLimit` matching the job's disk
  /// budget. Satisfies Kubernetes `restricted` Pod Security Standard and
  /// allows scheduling across any node.
  #[default]
  EmptyDir,
  /// Node-local `hostPath` volumes shared with the runner pod on the same
  /// node. Requires `privileged` Pod Security admission on the jobs
  /// namespace.
  HostPath,
}

impl VolumeMode {
  /// Parses a volume mode name (`emptyDir` / `empty-dir` or `hostPath` / `host-path`).
  #[must_use]
  pub fn parse(raw: &str) -> Option<Self> {
    match raw.trim().to_ascii_lowercase().as_str() {
      "emptydir" | "empty-dir" | "empty_dir" => Some(Self::EmptyDir),
      "hostpath" | "host-path" | "host_path" => Some(Self::HostPath),
      _ => None,
    }
  }

  /// Reads [`VOLUME_MODE_ENV`], defaulting cleanly to [`Self::EmptyDir`].
  #[must_use]
  pub fn from_env() -> Self {
    std::env::var(VOLUME_MODE_ENV)
      .ok()
      .and_then(|value| Self::parse(&value))
      .unwrap_or_default()
  }
}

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
  /// The node the runner runs on, used for node affinity in [`VolumeMode::HostPath`].
  pub node: &'a str,
  pub owner: Option<&'a Owner>,
  /// A profile under the kubelet's seccomp directory in place of the
  /// runtime's default one.
  pub seccomp: Option<&'a Path>,
  pub token: &'a str,
}

/// Builds a job pod manifest using the volume mode configured in
/// [`VOLUME_MODE_ENV`] (defaulting to [`VolumeMode::EmptyDir`]).
pub fn manifest(spec: &PodSpec<'_>) -> Result<Value, SpecError> {
  manifest_with_volume_mode(spec, VolumeMode::from_env())
}

/// Builds the pod's `volumes` and container `volumeMounts` lists for the given
/// [`VolumeMode`].
fn volumes_and_mounts(
  spec_mounts: &[Mount],
  limits: Limits,
  volume_mode: VolumeMode,
) -> Result<(Vec<Value>, Vec<Value>), SpecError> {
  let disk_limit = format!("{}Mi", limits.disk_mb);
  let mut volumes = vec![
    json!({ "name": "scratch", "emptyDir": { "sizeLimit": disk_limit } }),
    json!({ "name": "shm", "emptyDir": { "medium": "Memory", "sizeLimit": format!("{}Mi", limits.shm_mb()) } }),
  ];
  let mut mounts = vec![
    json!({ "name": "scratch", "mountPath": SCRATCH }),
    json!({ "name": "shm", "mountPath": "/dev/shm" }),
  ];
  for (index, mount) in spec_mounts.iter().enumerate() {
    let path = super::spec::mount_path(mount)?;
    let name = format!("job-{index}");
    let volume = match volume_mode {
      VolumeMode::EmptyDir => json!({ "name": name, "emptyDir": { "sizeLimit": disk_limit } }),
      VolumeMode::HostPath => json!({ "name": name, "hostPath": { "path": path, "type": "Directory" } }),
    };
    volumes.push(volume);
    mounts.push(json!({ "name": name, "mountPath": path, "readOnly": !mount.writable }));
  }
  Ok((volumes, mounts))
}

/// Builds a job pod manifest with an explicit [`VolumeMode`].
pub fn manifest_with_volume_mode(spec: &PodSpec<'_>, volume_mode: VolumeMode) -> Result<Value, SpecError> {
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
  let (volumes, mounts) = volumes_and_mounts(spec.mounts, limits, volume_mode)?;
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
  let mut pod_spec = json!({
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
    "securityContext": {
      "runAsNonRoot": true,
      "runAsUser": uid,
      "runAsGroup": gid,
      "fsGroup": gid,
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
        "runAsNonRoot": true,
        "allowPrivilegeEscalation": false,
        "readOnlyRootFilesystem": true,
        "capabilities": { "drop": ["ALL"] },
      },
      "volumeMounts": mounts,
    }],
    "volumes": volumes,
  });
  if volume_mode == VolumeMode::HostPath {
    pod_spec["affinity"] = json!({
      "nodeAffinity": {
        "requiredDuringSchedulingIgnoredDuringExecution": {
          "nodeSelectorTerms": [{
            "matchFields": [{ "key": "metadata.name", "operator": "In", "values": [spec.node] }],
          }],
        },
      },
    });
  }
  Ok(json!({
    "apiVersion": "v1",
    "kind": "Pod",
    "metadata": metadata,
    "spec": pod_spec,
  }))
}

/// Volume source keys permitted under the Kubernetes `restricted` Pod Security Standard.
const RESTRICTED_VOLUME_TYPES: &[&str] = &[
  "configMap",
  "csi",
  "downwardAPI",
  "emptyDir",
  "ephemeral",
  "persistentVolumeClaim",
  "projected",
  "secret",
];

fn check_container_pss(container: &Value, prefix: &str, pod_non_root: bool, violations: &mut Vec<String>) {
  let sc = &container["securityContext"];
  if sc["privileged"] == Value::Bool(true) {
    violations.push(format!("{prefix}.securityContext.privileged must not be true"));
  }
  if sc["allowPrivilegeEscalation"] != Value::Bool(false) {
    violations.push(format!(
      "{prefix}.securityContext.allowPrivilegeEscalation must be false"
    ));
  }
  if sc["readOnlyRootFilesystem"] != Value::Bool(true) {
    violations.push(format!("{prefix}.securityContext.readOnlyRootFilesystem must be true"));
  }
  match sc["runAsNonRoot"].as_bool() {
    Some(false) => violations.push(format!("{prefix}.securityContext.runAsNonRoot must not be false")),
    None if !pod_non_root => {
      violations.push(format!("{prefix}.securityContext.runAsNonRoot must be true"));
    },
    _ => {},
  }
  if sc["runAsUser"].as_u64() == Some(0) {
    violations.push(format!("{prefix}.securityContext.runAsUser must not be 0"));
  }
  let drops_all = sc["capabilities"]["drop"]
    .as_array()
    .is_some_and(|caps| caps.iter().any(|cap| cap.as_str() == Some("ALL")));
  if !drops_all {
    violations.push(format!("{prefix}.securityContext.capabilities.drop must include ALL"));
  }
  if let Some(added) = sc["capabilities"]["add"].as_array() {
    for cap in added {
      if cap.as_str() != Some("NET_BIND_SERVICE") {
        violations.push(format!(
          "{prefix}.securityContext.capabilities.add contains disallowed capability {cap}"
        ));
      }
    }
  }
  if let Some(seccomp_type) = sc["seccompProfile"]["type"].as_str()
    && !matches!(seccomp_type, "RuntimeDefault" | "Localhost")
  {
    violations.push(format!(
      "{prefix}.securityContext.seccompProfile.type must be RuntimeDefault or Localhost"
    ));
  }
  if let Some(ports) = container["ports"].as_array() {
    for (port_idx, port) in ports.iter().enumerate() {
      if port["hostPort"].as_u64().is_some_and(|hp| hp != 0) {
        violations.push(format!("{prefix}.ports[{port_idx}].hostPort must be unset or 0"));
      }
    }
  }
}

/// Verifies that a serialized Kubernetes Pod manifest satisfies the
/// `restricted` Pod Security Standard (plus `readOnlyRootFilesystem: true`
/// and `automountServiceAccountToken: false`).
pub fn check_restricted_pss(pod: &Value) -> Result<(), Vec<String>> {
  let mut violations = Vec::new();
  let spec = &pod["spec"];

  for host_flag in ["hostNetwork", "hostPID", "hostIPC", "hostUsers"] {
    if spec[host_flag] == Value::Bool(true) {
      violations.push(format!("spec.{host_flag} must not be true"));
    }
  }
  if spec["automountServiceAccountToken"] != Value::Bool(false) {
    violations.push("spec.automountServiceAccountToken must be false".to_owned());
  }

  let pod_sc = &spec["securityContext"];
  let pod_non_root = pod_sc["runAsNonRoot"] == Value::Bool(true);
  if pod_sc["runAsUser"].as_u64() == Some(0) {
    violations.push("spec.securityContext.runAsUser must not be 0".to_owned());
  }
  if !matches!(
    pod_sc["seccompProfile"]["type"].as_str(),
    Some("RuntimeDefault" | "Localhost")
  ) {
    violations.push("spec.securityContext.seccompProfile.type must be RuntimeDefault or Localhost".to_owned());
  }

  if let Some(volumes) = spec["volumes"].as_array() {
    for (index, volume) in volumes.iter().enumerate() {
      let Some(obj) = volume.as_object() else {
        violations.push(format!("spec.volumes[{index}] is not an object"));
        continue;
      };
      let sources: Vec<&str> = obj.keys().map(String::as_str).filter(|key| *key != "name").collect();
      if sources.is_empty() {
        violations.push(format!("spec.volumes[{index}] has no volume source"));
      }
      for source in sources {
        if !RESTRICTED_VOLUME_TYPES.contains(&source) {
          violations.push(format!("spec.volumes[{index}] uses disallowed volume type '{source}'"));
        }
      }
    }
  }

  for list_name in ["containers", "initContainers", "ephemeralContainers"] {
    let Some(containers) = spec[list_name].as_array() else {
      continue;
    };
    for (index, container) in containers.iter().enumerate() {
      check_container_pss(
        container,
        &format!("spec.{list_name}[{index}]"),
        pod_non_root,
        &mut violations,
      );
    }
  }

  if violations.is_empty() { Ok(()) } else { Err(violations) }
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
    .map_or_default(|types| types.iter().filter_map(Value::as_str).collect());
  if !types.contains(&"Egress") || !types.contains(&"Ingress") {
    return Err("its policyTypes must name both Ingress and Egress".to_owned());
  }
  if spec["egress"].as_array().is_some_and(|rules| !rules.is_empty()) {
    return Err("it allows job pods connections of their own; its egress must be empty".to_owned());
  }
  let ingress = spec["ingress"].as_array().map_or_default(Vec::as_slice);
  for rule in ingress {
    let ports = rule["ports"].as_array().map_or_default(Vec::as_slice);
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

  fn pod_with_mode(mounts: &[Mount], owner: Option<&Owner>, seccomp: Option<&Path>, mode: VolumeMode) -> Value {
    let labels = [("ferricheck.job", "0192".to_owned())];
    manifest_with_volume_mode(
      &PodSpec {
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
      },
      mode,
    )
    .unwrap()
  }

  fn pod(mounts: &[Mount], owner: Option<&Owner>, seccomp: Option<&Path>) -> Value {
    pod_with_mode(mounts, owner, seccomp, VolumeMode::EmptyDir)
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
    assert_eq!(spec["securityContext"]["runAsGroup"], 10001);
    assert_eq!(spec["securityContext"]["fsGroup"], 10001);
    assert_eq!(spec["securityContext"]["seccompProfile"]["type"], "RuntimeDefault");
    let container = &spec["containers"][0];
    assert_eq!(container["securityContext"]["privileged"], false);
    assert_eq!(container["securityContext"]["runAsNonRoot"], true);
    assert_eq!(container["securityContext"]["allowPrivilegeEscalation"], false);
    assert_eq!(container["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(container["securityContext"]["capabilities"]["drop"], json!(["ALL"]));
    assert_eq!(
      pod["metadata"]["labels"][ROLE_LABEL], ROLE,
      "what the network policy selects"
    );
    assert_eq!(pod["metadata"]["labels"]["ferricheck.job"], "0192");
    assert!(pod["metadata"].get("ownerReferences").is_none());
    assert_eq!(check_restricted_pss(&pod), Ok(()));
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
  fn job_directories_default_to_bounded_empty_dir_for_restricted_pss() {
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
      json!({ "name": "job-0", "emptyDir": { "sizeLimit": "1024Mi" } })
    );
    assert_eq!(
      volumes[3],
      json!({ "name": "job-1", "emptyDir": { "sizeLimit": "1024Mi" } })
    );
    assert!(
      volumes.iter().all(|v| v.get("hostPath").is_none()),
      "emptyDir mode never emits hostPath volumes"
    );
    let mounted = pod["spec"]["containers"][0]["volumeMounts"].as_array().unwrap();
    assert_eq!(
      mounted[2],
      json!({ "name": "job-0", "mountPath": "/var/lib/ferricheck/runner-0/0192", "readOnly": false })
    );
    assert_eq!(
      mounted[3],
      json!({ "name": "job-1", "mountPath": "/var/lib/ferricheck/runner-0/suites/trees/ab12", "readOnly": true })
    );
    assert!(
      pod["spec"].get("affinity").is_none(),
      "emptyDir mode does not pin the job pod to a single node"
    );
    assert_eq!(check_restricted_pss(&pod), Ok(()));
    let relative = [Mount {
      path: "relative".into(),
      writable: true,
    }];
    let refused = manifest_with_volume_mode(
      &PodSpec {
        mounts: &relative,
        ..base_spec()
      },
      VolumeMode::EmptyDir,
    );
    assert!(matches!(refused, Err(SpecError::Path(_))));
  }

  #[test]
  fn job_directories_are_host_paths_on_the_runner_s_node_in_host_path_mode() {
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
    let pod = pod_with_mode(&mounts, None, None, VolumeMode::HostPath);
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
    let violations = check_restricted_pss(&pod).unwrap_err();
    assert!(
      violations.iter().any(|v| v.contains("hostPath")),
      "expected hostPath PSS violation, got {violations:?}"
    );
    let relative = [Mount {
      path: "relative".into(),
      writable: true,
    }];
    let refused = manifest_with_volume_mode(
      &PodSpec {
        mounts: &relative,
        ..base_spec()
      },
      VolumeMode::HostPath,
    );
    assert!(matches!(refused, Err(SpecError::Path(_))));
  }

  #[test]
  fn restricted_pss_check_rejects_every_hardening_regression() {
    let mounts = [Mount {
      path: "/var/lib/ferricheck/runner-0/0192".into(),
      writable: true,
    }];
    let valid = pod(&mounts, None, None);
    assert_eq!(check_restricted_pss(&valid), Ok(()));

    let mut escalated = valid.clone();
    escalated["spec"]["containers"][0]["securityContext"]["allowPrivilegeEscalation"] = json!(true);
    assert!(check_restricted_pss(&escalated).is_err());

    let mut no_drop_all = valid.clone();
    no_drop_all["spec"]["containers"][0]["securityContext"]["capabilities"]["drop"] = json!(["NET_RAW"]);
    assert!(check_restricted_pss(&no_drop_all).is_err());

    let mut added_cap = valid.clone();
    added_cap["spec"]["containers"][0]["securityContext"]["capabilities"]["add"] = json!(["SYS_ADMIN"]);
    assert!(check_restricted_pss(&added_cap).is_err());

    let mut root_user = valid.clone();
    root_user["spec"]["securityContext"]["runAsNonRoot"] = json!(false);
    root_user["spec"]["containers"][0]["securityContext"]["runAsNonRoot"] = json!(false);
    assert!(check_restricted_pss(&root_user).is_err());

    let mut unconfined_seccomp = valid.clone();
    unconfined_seccomp["spec"]["securityContext"]["seccompProfile"]["type"] = json!("Unconfined");
    assert!(check_restricted_pss(&unconfined_seccomp).is_err());

    let mut writable_rootfs = valid.clone();
    writable_rootfs["spec"]["containers"][0]["securityContext"]["readOnlyRootFilesystem"] = json!(false);
    assert!(check_restricted_pss(&writable_rootfs).is_err());

    let mut host_net = valid.clone();
    host_net["spec"]["hostNetwork"] = json!(true);
    assert!(check_restricted_pss(&host_net).is_err());
  }

  #[test]
  fn volume_mode_parses_known_spellings_and_defaults_to_empty_dir() {
    assert_eq!(VolumeMode::default(), VolumeMode::EmptyDir);
    for raw in ["emptyDir", "empty-dir", "empty_dir", "EMPTYDIR", " emptyDir "] {
      assert_eq!(VolumeMode::parse(raw), Some(VolumeMode::EmptyDir), "{raw}");
    }
    for raw in ["hostPath", "host-path", "host_path", "HOSTPATH"] {
      assert_eq!(VolumeMode::parse(raw), Some(VolumeMode::HostPath), "{raw}");
    }
    assert_eq!(VolumeMode::parse("pvc"), None);
    assert_eq!(VolumeMode::parse(""), None);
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
