{{- define "ferricheck.fullname" -}}
{{- if contains .Chart.Name .Release.Name -}}
{{- .Release.Name | trunc 50 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name .Chart.Name | trunc 50 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "ferricheck.labels" -}}
app.kubernetes.io/name: ferricheck
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version }}
{{- end -}}

{{- define "ferricheck.selector" -}}
app.kubernetes.io/name: ferricheck
app.kubernetes.io/instance: {{ .root.Release.Name }}
app.kubernetes.io/component: {{ .component }}
{{- end -}}

{{- define "ferricheck.image" -}}
{{- $tag := .image.tag | default .root.Chart.AppVersion -}}
{{- if .image.digest -}}
{{ .image.repository }}@{{ .image.digest }}
{{- else -}}
{{ .image.repository }}:{{ $tag }}
{{- end -}}
{{- end -}}

{{- define "ferricheck.secretName" -}}
{{- .Values.secrets.existingSecret | default (printf "%s-keys" (include "ferricheck.fullname" .)) -}}
{{- end -}}

{{- define "ferricheck.secretEnv" -}}
- name: {{ .name }}
  valueFrom:
    secretKeyRef:
      name: {{ include "ferricheck.secretName" .root }}
      key: {{ index .root.Values.secrets.keys .key }}
      optional: {{ .optional | default false }}
{{- end -}}

{{/*
The control plane's FERRICHECK_EMAIL. It refuses to start without an SMTP
URL unless email is off, so a release that could only crash loop fails here
instead; an existingSecret's key is checked by the kubelet, which holds the
pods until the key is there.
*/}}
{{- define "ferricheck.edition" -}}
{{- $edition := .Values.edition | default "self-hosted" -}}
{{- if not (has $edition (list "self-hosted" "cloud")) -}}
{{- fail (printf "edition must be self-hosted or cloud, not %q" (toString $edition)) -}}
{{- end -}}
{{- $edition -}}
{{- end -}}

{{- define "ferricheck.email" -}}
{{- $email := .Values.email -}}
{{- if not (has $email (list "required" "off")) -}}
{{- fail (printf "email must be required or off, not %q" (toString $email)) -}}
{{- end -}}
{{- if and (eq $email "required") (not .Values.secrets.existingSecret) (not .Values.secrets.smtpUrl) -}}
{{- fail "secrets.smtpUrl is required: without it no verification, invitation, password reset or alert email can be sent. Set it (or the smtp-url key of secrets.existingSecret), or set email=off to run without email" -}}
{{- end -}}
{{- $email -}}
{{- end -}}

{{/* What every control plane process and the migration Job read. */}}
{{- define "ferricheck.controlPlaneEnv" -}}
{{ include "ferricheck.secretEnv" (dict "root" . "name" "DATABASE_URL" "key" "databaseUrl") }}
{{ include "ferricheck.secretEnv" (dict "root" . "name" "FERRICHECK_SECRET_KEY" "key" "secretKey") }}
{{ include "ferricheck.secretEnv" (dict "root" . "name" "FERRICHECK_SECRET_KEYS_PREVIOUS" "key" "secretKeysPrevious" "optional" true) }}
{{- end -}}

{{/* Storage URL: defaults to file://<mountPath> when persistence is enabled and storage.url is empty. */}}
{{- define "ferricheck.storageUrl" -}}
{{- if .Values.storage.url -}}
{{ .Values.storage.url }}
{{- else if .Values.storage.persistence.enabled -}}
file://{{ .Values.storage.persistence.mountPath }}
{{- else -}}
s3://ferricheck/artifacts
{{- end -}}
{{- end -}}

{{/* Formats either a comma-separated string or a YAML list as CSV. */}}
{{- define "ferricheck.csv" -}}
{{- if kindIs "slice" . -}}
{{ join "," . }}
{{- else if . -}}
{{ . }}
{{- end -}}
{{- end -}}

{{/* Multi-provider BYOK AI configuration for the control plane. */}}
{{- define "ferricheck.aiEnv" -}}
{{- with .Values.ai }}
{{- with .provider }}
- { name: FERRICHECK_AI_PROVIDER, value: {{ . | quote }} }
{{- end }}
{{- with .baseUrl }}
- { name: FERRICHECK_AI_BASE_URL, value: {{ . | quote }} }
{{- end }}
{{- with .model }}
- { name: FERRICHECK_AI_MODEL, value: {{ . | quote }} }
{{- end }}
{{- with .agentModel }}
- { name: FERRICHECK_AI_AGENT_MODEL, value: {{ . | quote }} }
{{- end }}
{{- with .triageModel }}
- { name: FERRICHECK_AI_TRIAGE_MODEL, value: {{ . | quote }} }
{{- end }}
{{- with .bedrockRegion }}
- { name: FERRICHECK_BEDROCK_REGION, value: {{ . | quote }} }
{{- end }}
{{- with .awsRegion }}
- { name: FERRICHECK_AWS_REGION, value: {{ . | quote }} }
{{- end }}
{{- end }}
{{- end -}}

{{/* OpenTelemetry OTLP export settings shared by controlPlane and gateway. */}}
{{- define "ferricheck.otelEnv" -}}
{{- with .Values.otel.endpoint }}
- { name: OTEL_EXPORTER_OTLP_ENDPOINT, value: {{ . | quote }} }
{{- end }}
{{- if or .Values.otel.headers .Values.secrets.existingSecret }}
{{ include "ferricheck.secretEnv" (dict "root" . "name" "OTEL_EXPORTER_OTLP_HEADERS" "key" "otelHeaders" "optional" true) }}
{{- end }}
{{- end -}}

{{/* Granular SSRF egress policy shared by controlPlane and gateway. */}}
{{- define "ferricheck.egressEnv" -}}
{{- with .Values.egress }}
- { name: FERRICHECK_ALLOW_PRIVATE_EGRESS, value: {{ .allowPrivate | default false | quote }} }
{{- with (include "ferricheck.csv" .allowCidrs) }}
- { name: FERRICHECK_EGRESS_ALLOW_CIDRS, value: {{ . | quote }} }
{{- end }}
{{- with (include "ferricheck.csv" .allowHosts) }}
- { name: FERRICHECK_EGRESS_ALLOW_HOSTS, value: {{ . | quote }} }
{{- end }}
{{- with (include "ferricheck.csv" .denyCidrs) }}
- { name: FERRICHECK_EGRESS_DENY_CIDRS, value: {{ . | quote }} }
{{- end }}
- { name: FERRICHECK_EGRESS_ALLOW_METADATA, value: {{ .allowMetadata | default false | quote }} }
{{- end }}
{{- end -}}
