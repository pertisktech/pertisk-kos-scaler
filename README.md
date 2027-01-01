# Pertisk KOS Scaler

Rust Kubernetes worker-node autoscaler for clusters provisioned by `pertisk-mgmt`.

The controller reads unschedulable pending pods and requested CPU/memory from
the Kubernetes API. It adds workers through Pertisk's management API:

```text
Kubernetes scheduling pressure → pertisk-kos-scaler → pertisk-mgmt → hypervisor worker VMs
```

This is node autoscaling. It complements, rather than replaces, Kubernetes HPA.

## Current behavior

- Enforces `workerPool.minSize` and `maxSize`.
- Scales up from unschedulable pending pods or requested CPU/memory utilization.
- Applies independent scale-up and scale-down cooldowns.
- Uses `POST /api/clusters/{clusterId}/nodes` to provision workers (batched ≤16).
- Scale-down cordons the candidate, then drains with the Eviction API so
  PodDisruptionBudgets are honored, waiting up to `drainTimeout` before removal.
- Recovers in-flight drains from node annotations and persisted state after restart.
- Uses `DELETE /api/clusters/{clusterId}/nodes/{nodeId}` to remove the drained worker.
- Pauses while Pertisk lifecycle jobs (`add_node` / `remove_node` / `upgrade_cluster`)
  are `queued` or `running`.

## Prerequisites

1. A reachable `pertisk-mgmt` API.
2. Management auth as an **admin** or **operator** account.

   For long-running installs, use username/password so pertisk-kos-scaler can refresh
   JWTs when they expire (default mgmt TTL is 24h):

   ```bash
   export PERTISK_MGMT_USERNAME='admin'
   export PERTISK_MGMT_PASSWORD='...'
   ```

   Or provide a one-shot JWT (expires; requires refresh unless credentials are also set):

   ```bash
   export PERTISK_MGMT_TOKEN='...'   # or PERTISK_TOKEN
   ```

3. Kubernetes API access through in-cluster configuration or `KUBECONFIG`.
4. A one-to-one match between the Kubernetes node name and the Pertisk management
   node name. This is required to safely map a drained node to its management ID.

## Run locally

```bash
cp config.example.yaml config.yaml
# Edit mgmtEndpoint and clusterId.
export PERTISK_MGMT_USERNAME='admin'
export PERTISK_MGMT_PASSWORD='...'
# Optional locally. Helm injects these from a Secret.
export PERTISK_KOS_SCALER_AUTH_USERNAME='admin'
export PERTISK_KOS_SCALER_AUTH_PASSWORD='...'
cargo run -- --config ./config.yaml --kubeconfig /path/to/kubeconfig
```

The dashboard and probes listen on `[::]:8080` by default (IPv4 and IPv6).
When `PERTISK_KOS_SCALER_AUTH_USERNAME` and `PERTISK_KOS_SCALER_AUTH_PASSWORD`
are set, `/` and `/api/status` require a session cookie from `POST /login` or
`POST /api/login`.
Leave those variables unset for unauthenticated local runs.

In cluster, those values come from Secret `<release>-auth`. If `auth.password`
was empty at install, the chart copied `mgmt.username` and `mgmt.password`.
The README examples that use `admin`/`admin` are placeholders; use the Secret
values for the live dashboard.

Read the live dashboard username and password:

```bash
kubectl --kubeconfig /Users/nat/.kube/lab-ha-13900hx.yaml -n pertisk-kos-scaler \
  get secret pertisk-kos-scaler-auth \
  -o jsonpath='{.data.username}{"\n"}{.data.password}{"\n"}' | while read v; do echo "$v" | base64 -d; echo; done
```

For another cluster or release, point `--kubeconfig` at that kubeconfig and
replace the namespace and Secret name (`<release>-auth`).

- `GET /login` dashboard sign-in page
- `POST /login` and `POST /api/login` username/password form
- `GET /api/login` redirects to `/login`
- `GET /` operational dashboard
- `GET /api/status` JSON snapshot
- `POST /logout` clear the session
- `GET /healthz` liveness
- `GET /readyz` readiness after Kubernetes and management auth succeed

## Publish image and chart

```bash
make help
make docker VERSION=1.2.7
make docker-push VERSION=1.2.7
make package-helm VERSION=1.2.7
make release VERSION=1.2.7
```

`make docker` loads a single-platform image locally. `make docker-push` publishes
a multi-arch manifest (`linux/amd64` + `linux/arm64`) tagged with `VERSION`,
`vVERSION`, and `latest`. The image build compiles on the native builder
platform and cross-compiles the other arch, so CI does not run rustc under QEMU.
Pushes go through the Docker engine client because Harbor rejects BuildKit blob
uploads with `digest_invalid`.
`make release` pushes that image, then packages the Helm chart to
`helm/dist/pertisk-kos-scaler-<VERSION>.tgz`.

Upload the chart when `HELM_CHART_TOKEN` or `HELM_USER`/`HELM_PASSWORD` is set:

```bash
make release-helm VERSION=1.2.7
```

Push a `X.Y.Z` tag to run the GitHub Release workflow (tests, multi-arch image,
chart package, chart repo upload, GitHub Release with the chart tarball):

```bash
make create-tag TAG=1.2.7
```

Install from the chart repo:

```bash
helm repo add pertisk https://charts.tools.thaidevops.co
helm repo update
helm upgrade --install pertisk-kos-scaler pertisk/pertisk-kos-scaler \
  --version 1.2.7 -n pertisk-kos-scaler --create-namespace \
  --set mgmt.username=admin \
  --set mgmt.password=admin
```

Chart page: https://charts.tools.thaidevops.co/charts/pertisk-kos-scaler

Or install from the packaged chart:

```bash
helm upgrade --install pertisk-kos-scaler ./helm/dist/pertisk-kos-scaler-1.2.7.tgz \
  --namespace pertisk-kos-scaler --create-namespace \
  --set mgmt.username=admin \
  --set mgmt.password=admin
```


Or a short-lived JWT only (will stop working after mgmt JWT TTL). Dashboard login
still needs a password:

```bash
helm upgrade --install pertisk-kos-scaler ./helm/pertisk-kos-scaler \
  --namespace pertisk-kos-scaler --create-namespace \
  --set mgmt.token="$PERTISK_MGMT_TOKEN" \
  --set auth.username=admin \
  --set auth.password="$PERTISK_KOS_SCALER_AUTH_PASSWORD"
```

Or point at an existing management secret with `username`/`password` keys, and
set dashboard credentials separately:

```bash
helm upgrade --install pertisk-kos-scaler ./helm/pertisk-kos-scaler \
  --namespace pertisk-kos-scaler --create-namespace \
  --set mgmt.existingSecret=pertisk-mgmt-credentials \
  --set auth.username=admin \
  --set auth.password="$PERTISK_KOS_SCALER_AUTH_PASSWORD"
```

Dedicated dashboard credentials:

```bash
helm upgrade --install pertisk-kos-scaler ./helm/pertisk-kos-scaler \
  --namespace pertisk-kos-scaler --create-namespace \
  --set mgmt.username=admin \
  --set mgmt.password=admin \
  --set auth.username=scaler \
  --set auth.password="$PERTISK_KOS_SCALER_AUTH_PASSWORD"
```

The chart runs a single replica, stores `config.yaml` in a Secret, injects
dashboard login from a Secret, mounts a PVC at `stateDir` for event history, and
exposes the dashboard on a ClusterIP Service. Ingress is opt-in.

If `auth.username` / `auth.password` are empty, the chart reuses
`mgmt.username` / `mgmt.password`. Use `auth.existingSecret` or
`configSecret.existingSecret` to supply those Secrets yourself. Set
`auth.enabled=false` only when the dashboard is not reachable.

After install, read the dashboard credentials from Secret `<release>-auth`:

```bash
kubectl --kubeconfig /Users/nat/.kube/lab-ha-13900hx.yaml -n pertisk-kos-scaler \
  get secret pertisk-kos-scaler-auth \
  -o jsonpath='{.data.username}{"\n"}{.data.password}{"\n"}' | while read v; do echo "$v" | base64 -d; echo; done
```

Keep `workerPool.minSize` at the idle floor you want. Raising `minSize` makes the
scaler add workers until that count is reached; lowering it lets scale-down resume.
The container user is uid `100` / gid `101`. The chart matches those IDs and
chowns the state volume so cooldown and drain history survive restarts.

RBAC grants node cordon/uncordon, pod list, and `pods/eviction` create so drains
respect PodDisruptionBudgets.

## Persistent storage

By default, the chart creates a PVC and the `nfs-client` StorageClass provisions
its volume. The chart adds the StorageClass provisioner annotations directly to
the PVC so provisioning also works on Pertisk KOS clusters whose controller does
not add those annotations. Set `statePersistence.provisioner` to override the
detected provisioner. The NFS provisioner must use the directory actually
exported by the NFS server.

With `statePersistence.autoBind: true`, the scaler completes binding if the
cluster controller leaves the PV and PVC unbound. If the pod started before the
volume was mounted, the scaler saves any local state, recreates its pod, and
restores that state on the persistent volume. This requires `rbac.create: true`.
Set `statePersistence.autoBind: false` to leave binding entirely to the cluster.

To have Helm create both a static PV and its PVC, enable
`statePersistence.persistentVolume`:

```yaml
statePersistence:
  enabled: true
  storageClassName: nfs-client
  size: 1Gi
  persistentVolume:
    enabled: true
    type: nfs
    reclaimPolicy: Retain
    nfs:
      server: 10.1.1.148
      path: /home/storages/nfs/pertisk-kos-scaler
```

Create the dedicated NFS directory before installing, then pass this file with
`-f`. The PV and PVC use the same storage class, which allows an existing unbound
PVC to bind to the new PV. If an existing PVC is already bound to another volume,
keep that volume or migrate the data before switching.

For a node-local volume, set `type: hostPath` and configure
`hostPath.path` and `hostPath.node`. The chart schedules the scaler on that node.
Use `statePersistence.existingClaim` to mount a PVC that you manage yourself.

## Configuration

See [`config.example.yaml`](./config.example.yaml). Hardware fields under
`workerPool` are optional and map directly to Pertisk's `memory`, `cores`, and
`disk_gb` node-create overrides.

Helm writes that YAML into Secret `<release>-config` (`configSecret.key`,
default `config.yaml`) and mounts it at `/etc/pertisk-kos-scaler/config.yaml`.
Dashboard credentials live in Secret `<release>-auth` and are injected as
`PERTISK_KOS_SCALER_AUTH_USERNAME`, `PERTISK_KOS_SCALER_AUTH_PASSWORD`, and
`PERTISK_KOS_SCALER_AUTH_SECRET`.
