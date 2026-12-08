# ferricheck Helm Chart

Production Kubernetes Helm chart (`kubeVersion >= 1.29`) for deploying the ferricheck control plane, optional browser session gateway, web app, sandboxed runners, outbound tunnel agents, and Prometheus/Grafana observability.

## Quick Start

Create a Secret containing your operator key and Postgres 18 connection string (recommended so secrets outlive Helm releases):

```bash
kubectl create secret generic ferricheck-secrets \
  --from-literal=secret-key="$(openssl rand -base64 32)" \
  --from-literal=database-url="postgres://ferricheck:PASSWORD@postgres:5432/ferricheck" \
  --from-literal=smtp-url="smtp://user:pass@smtp.example.com:587?tls=required"
```

Install the chart from this directory:

```bash
helm upgrade --install ferricheck ./deploy/helm/ferricheck \
  --namespace ferricheck --create-namespace \
  --set publicUrl=https://ferricheck.example.com \
  --set secrets.existingSecret=ferricheck-secrets \
  --set ingress.enabled=true \
  --set ingress.host=ferricheck.example.com
```

For quick single-node evaluation without external S3 or SMTP, enable the embedded runner and PVC storage:

```bash
helm upgrade --install ferricheck ./deploy/helm/ferricheck \
  --namespace ferricheck --create-namespace \
  --set publicUrl=http://localhost:3000 \
  --set email=off \
  --set controlPlane.replicas=1 \
  --set controlPlane.embeddedRunner.enabled=true \
  --set storage.url="" \
  --set storage.persistence.enabled=true \
  --set secrets.existingSecret=ferricheck-secrets
```

## Key Configuration Areas ([`values.yaml`](values.yaml))

- **Control Plane & Migrations (`controlPlane`, `migrations`)** — defaults to 2 slim `ghcr.io/salamaashoush/ferricheck-server` replicas (`FERRICHECK_EDITION=self-hosted` by default) with a PodDisruptionBudget and a pre-install/pre-upgrade `ferricheck-server migrate` Job. Enabling `controlPlane.embeddedRunner.enabled=true` uses the all-in-one `ghcr.io/salamaashoush/ferricheck-selfhost` image.
- **Session Gateway (`gateway`)** — optional dedicated `ferricheck-server gateway` deployment isolating live CDP/MCP/recording traffic from API replicas.
- **Sandboxed Runners (`runner`, `runner.sandbox`)** — runs slim `ghcr.io/salamaashoush/ferricheck-runner` pods (`ferricheck-runner run`) that spawn one isolated job pod per browser check/suite/session (`ghcr.io/salamaashoush/ferricheck-job`) in a dedicated `<fullname>-sandbox` namespace enforced under Kubernetes `restricted` Pod Security (`volumeMode: emptyDir`), `NetworkPolicy`, and a gVisor (`runsc`) or Kata `RuntimeClass`. Supports KEDA autoscaling (`runner.autoscaling`).
- **Tunnel Agents (`tunnel`)** — outbound-only `ghcr.io/salamaashoush/ferricheck-tunnel` (`ferricheck-tunnel`) deployment for monitoring cluster-internal services.
- **Multi-Provider BYOK AI (`ai`)** — Anthropic, OpenAI-compatible (Ollama/vLLM), or Amazon Bedrock (via dedicated `FERRICHECK_BEDROCK_*` / `AWS_BEARER_TOKEN_BEDROCK` credentials, decoupled from S3 `AWS_*` storage credentials).
- **Outbound SSRF Policy (`egress`)** — granular CIDR/host allowlists and denylists for webhooks, channels, secret stores, and OIDC providers.
- **Observability (`otel`, `monitoring`)** — OTLP trace export, Prometheus `ServiceMonitor`, `PrometheusRule` ([`files/prometheus-rules.yaml`](files/prometheus-rules.yaml)), and Grafana dashboard sidecar ConfigMap ([`files/grafana-dashboard.json`](files/grafana-dashboard.json)).

## Validate Locally

```bash
helm lint deploy/helm/ferricheck
helm template ferricheck deploy/helm/ferricheck -f deploy/helm/ferricheck/ci/default-values.yaml
```
