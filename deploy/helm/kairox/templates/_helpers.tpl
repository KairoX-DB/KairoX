{{/* Chart name. */}}
{{- define "kairox.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* <release>-kairox, unless the release name already contains it. */}}
{{- define "kairox.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "kairox.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "kairox.selectorLabels" -}}
app.kubernetes.io/name: {{ include "kairox.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{- define "kairox.labels" -}}
helm.sh/chart: {{ include "kairox.chart" . }}
{{ include "kairox.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: kairox
{{- end -}}

{{/* Headless Service for node-to-node discovery and gRPC. */}}
{{- define "kairox.clusterService" -}}
{{- printf "%s-cluster" (include "kairox.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "kairox.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "kairox.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{- define "kairox.clusterSecretName" -}}
{{- default (printf "%s-cluster" (include "kairox.fullname" .)) .Values.cluster.secret.existingSecret -}}
{{- end -}}

{{- define "kairox.image" -}}
{{- printf "%s:%s" .Values.image.repository (default .Chart.AppVersion .Values.image.tag) -}}
{{- end -}}

{{/* Roles this release runs. */}}
{{- define "kairox.roles" -}}
{{- if eq .Values.mode "all" -}}all{{- else -}}ingest,query,coordinator{{- end -}}
{{- end -}}

{{/*
kairox.toml for one role. Call with (dict "root" $ "role" "ingest").
*/}}
{{- define "kairox.config" -}}
{{- $v := .root.Values -}}
{{- $role := .role -}}
# Rendered by the kairox Helm chart for role {{ $role }}.
[node]
role = {{ $role | quote }}
data_dir = "/var/lib/kairox"

[http]
listen = "0.0.0.0:8080"
{{- if $v.httpTls.enabled }}
tls = { cert_file = "/etc/kairox/tls/http/tls.crt", key_file = "/etc/kairox/tls/http/tls.key" }
{{- end }}

[storage]
{{- if $v.cassandra.contactPoints }}
backend = "cassandra"

[storage.cassandra]
contact_points = {{ $v.cassandra.contactPoints | toJson }}
keyspace = {{ $v.cassandra.keyspace | quote }}
security_keyspace = {{ $v.cassandra.securityKeyspace | quote }}
write_datacenter = {{ $v.cassandra.writeDatacenter | quote }}
{{- with $v.cassandra.readDatacenter }}
read_datacenter = {{ . | quote }}
{{- end }}
create_schema = {{ $v.cassandra.createSchema }}
{{- with $v.cassandra.username }}
username = {{ . | quote }}
{{- end }}
{{- if $v.cassandra.replication }}
replication = { {{- $first := true }}{{ range $dc, $n := $v.cassandra.replication }}{{ if not $first }},{{ end }} {{ $dc }} = {{ $n }}{{ $first = false }}{{ end }} }
{{- end }}
{{- if $v.cassandra.tls.enabled }}

[storage.cassandra.tls]
ca_file = "/etc/kairox/tls/cassandra/ca.crt"
{{- if $v.cassandra.tls.clientCertificate }}
cert_file = "/etc/kairox/tls/cassandra/tls.crt"
key_file = "/etc/kairox/tls/cassandra/tls.key"
{{- end }}
verify_hostname = {{ $v.cassandra.tls.verifyHostname }}
{{- end }}
{{- else }}
backend = "memory"
{{- end }}

[wal]
max_bytes = {{ $v.wal.maxBytes | int64 }}
segment_bytes = {{ $v.wal.segmentBytes | int64 }}
sync = {{ $v.wal.sync | quote }}

[jobs]
{{- /* Schedules and roll-ups run on coordinators and all nodes; with the cluster on, only on the one holding the leader lease. */}}
run_schedules = {{ or (eq $role "coordinator") (eq $role "all") }}
run_rollups = {{ or (eq $role "coordinator") (eq $role "all") }}
{{- with $v.jobs.storage }}
storage = {{ . | quote }}
{{- end }}

[security]
access_mode = {{ $v.security.accessMode | quote }}
{{- if and $v.kafka.enabled (or (eq $role "ingest") (eq $role "all")) }}

[kafka]
enabled = true
brokers = {{ $v.kafka.brokers | toJson }}
topic = {{ $v.kafka.topic | quote }}
mode = {{ $v.kafka.mode | quote }}
consumer_group = {{ printf "%s" (include "kairox.fullname" .root) | quote }}
consumer_count = {{ ternary $v.all.replicas $v.ingest.replicas (eq $role "all") }}
# consumer_index comes from the pod name (KAIROX_KAFKA_CONSUMER_INDEX).
partitions = {{ $v.kafka.partitions }}
replication_factor = {{ $v.kafka.replicationFactor }}
compression = {{ $v.kafka.compression | quote }}
{{- end }}
{{- if $v.cluster.enabled }}

# Cluster membership (ADR 0016).
# node_id, secret, rpc_advertise and http_advertise come from KAIROX_* env.
[cluster]
enabled = true
cluster_id = {{ $v.cluster.clusterId | quote }}
rpc_listen = {{ printf "0.0.0.0:%v" $v.cluster.rpcPort | quote }}
discovery = { method = "kubernetes", namespace = {{ .root.Release.Namespace | quote }}, service = {{ include "kairox.clusterService" .root | quote }}, port = {{ $v.cluster.rpcPort }} }
{{- if $v.cluster.tls.enabled }}

[cluster.tls]
ca_file = "/etc/kairox/tls/cluster/ca.crt"
cert_file = "/etc/kairox/tls/cluster/tls.crt"
key_file = "/etc/kairox/tls/cluster/tls.key"
server_name = {{ $v.cluster.tls.serverName | quote }}
{{- end }}
{{- end }}
{{- with $v.extraConfig }}

{{ . }}
{{- end }}
{{- end -}}

{{/*
Pod template for one role. Call with (dict "root" $ "role" "ingest" "w" .Values.ingest "persistent" true).
*/}}
{{- define "kairox.podTemplate" -}}
{{- $v := .root.Values -}}
{{- $role := .role -}}
{{- $w := .w -}}
{{- $scheme := ternary "HTTPS" "HTTP" $v.httpTls.enabled -}}
metadata:
  labels:
    {{- include "kairox.selectorLabels" .root | nindent 4 }}
    app.kubernetes.io/component: {{ $role }}
    {{- with $v.podLabels }}
    {{- toYaml . | nindent 4 }}
    {{- end }}
  annotations:
    checksum/config: {{ include "kairox.config" . | sha256sum }}
    {{- with $v.podAnnotations }}
    {{- toYaml . | nindent 4 }}
    {{- end }}
spec:
  serviceAccountName: {{ include "kairox.serviceAccountName" .root }}
  automountServiceAccountToken: false
  {{- with $v.imagePullSecrets }}
  imagePullSecrets:
    {{- toYaml . | nindent 4 }}
  {{- end }}
  securityContext:
    {{- toYaml $v.podSecurityContext | nindent 4 }}
  terminationGracePeriodSeconds: {{ $v.terminationGracePeriodSeconds }}
  containers:
    - name: kairox
      image: {{ include "kairox.image" .root }}
      imagePullPolicy: {{ $v.image.pullPolicy }}
      args: ["--config", "/etc/kairox/kairox.toml"]
      securityContext:
        {{- toYaml $v.securityContext | nindent 8 }}
      ports:
        - name: http
          containerPort: 8080
          protocol: TCP
        {{- if $v.cluster.enabled }}
        - name: cluster-rpc
          containerPort: {{ $v.cluster.rpcPort }}
          protocol: TCP
        {{- end }}
      env:
        - name: POD_NAME
          valueFrom: {fieldRef: {fieldPath: metadata.name}}
        - name: POD_IP
          valueFrom: {fieldRef: {fieldPath: status.podIP}}
        - name: KAIROX_NODE_ID
          value: "$(POD_NAME)"
        {{- if and $v.kafka.enabled (or (eq $role "ingest") (eq $role "all")) }}
        - name: KAIROX_KAFKA_CONSUMER_INDEX
          value: "$(POD_NAME)"
        {{- end }}
        {{- if $v.cassandra.passwordSecret }}
        - name: KAIROX_CASSANDRA_PASSWORD
          valueFrom:
            secretKeyRef: {name: {{ $v.cassandra.passwordSecret }}, key: {{ $v.cassandra.passwordKey }}}
        {{- end }}
        {{- if $v.cluster.enabled }}
        - name: KAIROX_CLUSTER_SECRET
          valueFrom:
            secretKeyRef: {name: {{ include "kairox.clusterSecretName" .root }}, key: {{ $v.cluster.secret.key }}}
        - name: KAIROX_CLUSTER_RPC_ADVERTISE
          value: "$(POD_IP):{{ $v.cluster.rpcPort }}"
        - name: KAIROX_CLUSTER_HTTP_ADVERTISE
          value: "$(POD_IP):8080"
        {{- end }}
        {{- with $v.extraEnv }}
        {{- toYaml . | nindent 8 }}
        {{- end }}
      startupProbe:
        httpGet: {path: {{ $v.probes.livenessPath }}, port: http, scheme: {{ $scheme }}}
        periodSeconds: {{ $v.probes.startup.periodSeconds }}
        failureThreshold: {{ $v.probes.startup.failureThreshold }}
      readinessProbe:
        httpGet: {path: {{ $v.probes.readinessPath }}, port: http, scheme: {{ $scheme }}}
        periodSeconds: {{ $v.probes.readiness.periodSeconds }}
        failureThreshold: {{ $v.probes.readiness.failureThreshold }}
      livenessProbe:
        httpGet: {path: {{ $v.probes.livenessPath }}, port: http, scheme: {{ $scheme }}}
        periodSeconds: {{ $v.probes.liveness.periodSeconds }}
        failureThreshold: {{ $v.probes.liveness.failureThreshold }}
      resources:
        {{- toYaml $w.resources | nindent 8 }}
      volumeMounts:
        - name: config
          mountPath: /etc/kairox/kairox.toml
          subPath: kairox.toml
          readOnly: true
        - name: data
          mountPath: /var/lib/kairox
        - name: tmp
          mountPath: /tmp
        {{- if $v.httpTls.enabled }}
        - name: tls-http
          mountPath: /etc/kairox/tls/http
          readOnly: true
        {{- end }}
        {{- if $v.cassandra.tls.enabled }}
        - name: tls-cassandra
          mountPath: /etc/kairox/tls/cassandra
          readOnly: true
        {{- end }}
        {{- if and $v.cluster.enabled $v.cluster.tls.enabled }}
        - name: tls-cluster
          mountPath: /etc/kairox/tls/cluster
          readOnly: true
        {{- end }}
  volumes:
    - name: config
      configMap:
        name: {{ include "kairox.fullname" .root }}-{{ $role }}
    - name: tmp
      emptyDir: {}
    {{- if not .persistent }}
    - name: data
      emptyDir: {}
    {{- end }}
    {{- if $v.httpTls.enabled }}
    - name: tls-http
      secret: {secretName: {{ required "httpTls.secretName is required" $v.httpTls.secretName }}, defaultMode: 0440}
    {{- end }}
    {{- if $v.cassandra.tls.enabled }}
    - name: tls-cassandra
      secret: {secretName: {{ required "cassandra.tls.secretName is required" $v.cassandra.tls.secretName }}, defaultMode: 0440}
    {{- end }}
    {{- if and $v.cluster.enabled $v.cluster.tls.enabled }}
    - name: tls-cluster
      secret: {secretName: {{ required "cluster.tls.secretName is required" $v.cluster.tls.secretName }}, defaultMode: 0440}
    {{- end }}
  {{- with $w.nodeSelector }}
  nodeSelector:
    {{- toYaml . | nindent 4 }}
  {{- end }}
  {{- with $w.tolerations }}
  tolerations:
    {{- toYaml . | nindent 4 }}
  {{- end }}
  {{- if $w.affinity }}
  affinity:
    {{- toYaml $w.affinity | nindent 4 }}
  {{- else }}
  affinity:
    podAntiAffinity:
      preferredDuringSchedulingIgnoredDuringExecution:
        - weight: 100
          podAffinityTerm:
            topologyKey: kubernetes.io/hostname
            labelSelector:
              matchLabels:
                {{- include "kairox.selectorLabels" .root | nindent 16 }}
                app.kubernetes.io/component: {{ $role }}
  {{- end }}
{{- end -}}

{{/* volumeClaimTemplates for a StatefulSet role. */}}
{{- define "kairox.dataClaim" -}}
volumeClaimTemplates:
  - metadata:
      name: data
      labels:
        {{- include "kairox.selectorLabels" .root | nindent 8 }}
        app.kubernetes.io/component: {{ .role }}
    spec:
      accessModes: ["ReadWriteOnce"]
      {{- with .w.persistence.storageClass }}
      storageClassName: {{ . | quote }}
      {{- end }}
      resources:
        requests:
          storage: {{ .w.persistence.size }}
{{- end -}}
