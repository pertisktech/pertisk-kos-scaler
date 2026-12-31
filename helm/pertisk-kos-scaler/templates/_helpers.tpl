{{/*
Expand the name of the chart.
*/}}
{{- define "pertisk-kos-scaler.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "pertisk-kos-scaler.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "pertisk-kos-scaler.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels
*/}}
{{- define "pertisk-kos-scaler.labels" -}}
helm.sh/chart: {{ include "pertisk-kos-scaler.chart" . }}
{{ include "pertisk-kos-scaler.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels
*/}}
{{- define "pertisk-kos-scaler.selectorLabels" -}}
app.kubernetes.io/name: {{ include "pertisk-kos-scaler.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
Create the name of the service account to use
*/}}
{{- define "pertisk-kos-scaler.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "pertisk-kos-scaler.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
Get the secret name containing Pertisk management credentials
*/}}
{{- define "pertisk-kos-scaler.secretName" -}}
{{- if .Values.mgmt.existingSecret }}
{{- .Values.mgmt.existingSecret }}
{{- else }}
{{- include "pertisk-kos-scaler.fullname" . }}-credentials
{{- end }}
{{- end }}

{{/*
Get the secret name containing scaler config.yaml
*/}}
{{- define "pertisk-kos-scaler.configSecretName" -}}
{{- $cfg := .Values.configSecret | default dict }}
{{- if $cfg.existingSecret }}
{{- $cfg.existingSecret }}
{{- else }}
{{- include "pertisk-kos-scaler.fullname" . }}-config
{{- end }}
{{- end }}

{{/*
Get the secret name containing dashboard login credentials
*/}}
{{- define "pertisk-kos-scaler.authSecretName" -}}
{{- $auth := .Values.auth | default dict }}
{{- if $auth.existingSecret }}
{{- $auth.existingSecret }}
{{- else }}
{{- include "pertisk-kos-scaler.fullname" . }}-auth
{{- end }}
{{- end }}

{{/*
Cluster-unique name of the static PersistentVolume
*/}}
{{- define "pertisk-kos-scaler.persistentVolumeName" -}}
{{- $pv := .Values.statePersistence.persistentVolume | default dict }}
{{- if $pv.name }}
{{- $pv.name }}
{{- else }}
{{- $name := printf "%s-%s-state" .Release.Namespace (include "pertisk-kos-scaler.fullname" .) }}
{{- if gt (len $name) 63 }}
{{- printf "%s-%s" ($name | trunc 54 | trimSuffix "-") (sha256sum $name | trunc 8) }}
{{- else }}
{{- $name }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Container image tag. Chart upgrades follow appVersion so a leftover
values image.tag (for example 1.2.4) cannot pin the Deployment forever.
Set image.pinTag=true to keep an explicit image.tag override.
*/}}
{{- define "pertisk-kos-scaler.imageTag" -}}
{{- $tag := .Chart.AppVersion | default .Values.image.tag -}}
{{- if .Values.image.pinTag -}}
{{- $tag = required "image.tag is required when image.pinTag is true" .Values.image.tag -}}
{{- end -}}
{{- $tag -}}
{{- end }}

{{/*
Whether the scaler should complete binding of its chart-managed state volume
*/}}
{{- define "pertisk-kos-scaler.autoBindStorage" -}}
{{- $p := .Values.statePersistence }}
{{- $auto := true }}
{{- if hasKey $p "autoBind" }}
{{- $auto = $p.autoBind }}
{{- end }}
{{- if and $p.enabled (not $p.existingClaim) .Values.rbac.create $auto }}true{{ else }}false{{ end }}
{{- end }}
