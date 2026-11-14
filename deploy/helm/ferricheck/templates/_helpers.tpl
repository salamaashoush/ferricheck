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
