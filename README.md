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
cargo run -- --config ./config.yaml --kubeconfig /path/to/kubeconfig
```

The dashboard and probes listen on `0.0.0.0:8080` by default:

- `GET /` operational dashboard
- `GET /api/status` JSON snapshot
- `GET /healthz` liveness
- `GET /readyz` readiness after Kubernetes and management auth succeed

## Publish image

```bash
make help
make build TAG=0.1.0
make release TAG=0.1.0
```

`make build` loads a single-platform image locally (`linux/amd64` by default).
`make release` pushes a multi-arch image, then packages the Helm chart:

```bash
make release TAG=0.1.0 VERSION=0.1.0
# writes helm/dist/pertisk-kos-scaler-0.1.0.tgz
```

Install from the packaged chart or the local tree:

```bash
helm upgrade --install pertisk-kos-scaler ./helm/dist/pertisk-kos-scaler-0.1.0.tgz \
  --namespace pertisk-kos-scaler --create-namespace \
  --set image.tag=0.1.0 \
  --set mgmt.username=admin \
  --set mgmt.password=admin
```

Or a short-lived JWT only (will stop working after mgmt JWT TTL):

```bash
helm upgrade --install pertisk-kos-scaler ./helm/pertisk-kos-scaler \
  --namespace pertisk-kos-scaler --create-namespace \
  --set mgmt.token="$PERTISK_MGMT_TOKEN"
```

Or point at an existing secret with `username`/`password` keys:

```bash
helm upgrade --install pertisk-kos-scaler ./helm/pertisk-kos-scaler \
  --namespace pertisk-kos-scaler --create-namespace \
  --set mgmt.existingSecret=pertisk-mgmt-credentials
```

The chart runs a single replica, mounts a PVC at `stateDir` for event history, and
exposes the dashboard on a ClusterIP Service. Ingress is opt-in.

Keep `workerPool.minSize` at the idle floor you want. Raising `minSize` makes the
scaler add workers until that count is reached; lowering it lets scale-down resume.
The container user is uid `100` / gid `101`. The chart matches those IDs and
chowns the state volume so cooldown and drain history survive restarts.

RBAC grants node cordon/uncordon, pod list, and `pods/eviction` create so drains
respect PodDisruptionBudgets.

## Configuration

See [`config.example.yaml`](./config.example.yaml). Hardware fields under
`workerPool` are optional and map directly to Pertisk's `memory`, `cores`, and
`disk_gb` node-create overrides.
