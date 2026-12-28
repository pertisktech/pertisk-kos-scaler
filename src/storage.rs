use anyhow::{Context, Result, bail};
use k8s_openapi::api::core::v1::{PersistentVolume, PersistentVolumeClaim, Pod};
use kube::{
    Api, Client,
    api::{DeleteParams, ListParams, Patch, PatchParams},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{env, fs, path::Path, time::Duration};
use tracing::{info, warn};

const REMOUNT: &str = "pertisk.io/storage-remount-from";
const ATTEMPTS: &str = "pertisk.io/storage-remount-attempts";
const SAVED_STATE: &str = "pertisk.io/storage-saved-state";

fn s<'a>(v: &'a Value, path: &str) -> &'a str {
    v.pointer(path).and_then(Value::as_str).unwrap_or("")
}

fn matches_claim(pv: &Value, pvc: &Value) -> bool {
    if !pv["metadata"]["deletionTimestamp"].is_null()
        || matches!(s(pv, "/status/phase"), "Released" | "Failed")
    {
        return false;
    }
    let requested = s(pvc, "/spec/volumeName");
    if !requested.is_empty() && requested != s(pv, "/metadata/name") {
        return false;
    }
    let r = &pv["spec"]["claimRef"];
    if r.is_null() {
        return !requested.is_empty();
    }
    s(r, "/namespace") == s(pvc, "/metadata/namespace")
        && s(r, "/name") == s(pvc, "/metadata/name")
        && (s(r, "/uid").is_empty() || s(r, "/uid") == s(pvc, "/metadata/uid"))
}

async fn get<K>(api: &Api<K>, name: &str) -> Result<Value>
where
    K: kube::Resource<DynamicType = ()> + Clone + DeserializeOwned + Serialize + std::fmt::Debug,
{
    Ok(serde_json::to_value(api.get(name).await?)?)
}

async fn patch<K>(api: &Api<K>, name: &str, body: Value) -> Result<Value>
where
    K: kube::Resource<DynamicType = ()> + Clone + DeserializeOwned + Serialize + std::fmt::Debug,
{
    Ok(serde_json::to_value(
        api.patch(name, &PatchParams::default(), &Patch::Merge(body))
            .await?,
    )?)
}

async fn mark_bound<K>(api: &Api<K>, name: &str, status: Value) -> Result<()>
where
    K: kube::Resource<DynamicType = ()> + Clone + DeserializeOwned + Serialize + std::fmt::Debug,
{
    let body = json!({"status": status});
    match api
        .patch_status(name, &PatchParams::default(), &Patch::Merge(&body))
        .await
    {
        Ok(_) => {}
        Err(error) => warn!(%error, name, "status subresource patch failed; trying main resource"),
    }
    let current = get(api, name).await?;
    if s(&current, "/status/phase") != "Bound" {
        patch(api, name, body).await?;
    }
    if s(&get(api, name).await?, "/status/phase") != "Bound" {
        bail!("failed to mark {name} as Bound");
    }
    Ok(())
}

fn nfs_mounted(mounts: &str, dir: &str) -> bool {
    let mut mounted = false;
    for line in mounts.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() >= 3 {
            let target = fields[1]
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\134", "\\");
            if target == dir {
                mounted = matches!(fields[2], "nfs" | "nfs4");
            }
        }
    }
    mounted
}

fn annotation(v: &Value, key: &str) -> String {
    v["metadata"]["annotations"][key]
        .as_str()
        .unwrap_or("")
        .to_owned()
}

/// Complete binding on Pertisk KOS clusters that create persistent volumes
/// without updating the PV and PVC binding state.
/// Returns true when this pod is being replaced and startup must stop.
pub async fn ensure_bound(client: &Client, state_dir: &str) -> Result<bool> {
    let Ok(claim) = env::var("PERTISK_KOS_SCALER_STATE_PVC") else {
        return Ok(false);
    };
    if claim.is_empty() {
        return Ok(false);
    }
    let namespace = env::var("PERTISK_KOS_SCALER_NAMESPACE")
        .unwrap_or_else(|_| client.default_namespace().to_owned());
    let pod_name = env::var("PERTISK_KOS_SCALER_POD_NAME").context("missing pod name")?;
    let pvcs: Api<PersistentVolumeClaim> = Api::namespaced(client.clone(), &namespace);
    let pvs: Api<PersistentVolume> = Api::all(client.clone());
    let pods: Api<Pod> = Api::namespaced(client.clone(), &namespace);
    let pod = get(&pods, &pod_name).await?;
    let pod_uid = s(&pod, "/metadata/uid").to_owned();

    let mut found = None;
    for attempt in 0..30 {
        let pvc = get(&pvcs, &claim).await?;
        let requested = s(&pvc, "/spec/volumeName");
        let pv = if !requested.is_empty() {
            pvs.get_opt(requested)
                .await?
                .map(serde_json::to_value)
                .transpose()?
                .filter(|pv| matches_claim(pv, &pvc))
        } else {
            let mut candidate = None;
            for pv in pvs.list(&ListParams::default()).await?.items {
                let pv = serde_json::to_value(pv)?;
                if matches_claim(&pv, &pvc) {
                    candidate = Some(pv);
                    break;
                }
            }
            candidate
        };
        if let Some(pv) = pv {
            found = Some((pvc, pv));
            break;
        }
        if attempt == 0 {
            info!(%claim, "waiting for persistent volume provisioning");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let Some((mut pvc, mut pv)) = found else {
        bail!("no persistent volume found for claim {namespace}/{claim}");
    };
    let pv_name = s(&pv, "/metadata/name").to_owned();

    let bound = |pvc: &Value, pv: &Value| {
        s(pvc, "/status/phase") == "Bound"
            && s(pv, "/status/phase") == "Bound"
            && s(pvc, "/spec/volumeName") == s(pv, "/metadata/name")
    };

    if !bound(&pvc, &pv) {
        // Give the cluster controller a chance to bind the volume itself.
        tokio::time::sleep(Duration::from_secs(3)).await;
        pvc = get(&pvcs, &claim).await?;
        pv = get(&pvs, &pv_name).await?;
        if !matches_claim(&pv, &pvc) {
            bail!("persistent volume {pv_name} no longer matches claim {namespace}/{claim}");
        }
    }

    if !bound(&pvc, &pv) {
        let pvc_class = s(&pvc, "/spec/storageClassName");
        let pv_class = s(&pv, "/spec/storageClassName");
        if pvc_class != pv_class {
            bail!("persistent volume {pv_name} and claim {claim} use different storage classes");
        }
        let mut annotations = serde_json::Map::new();
        if annotation(&pv, REMOUNT).is_empty() {
            annotations.insert(REMOUNT.into(), json!(pod_uid));
        }
        let mut pv_metadata = json!({"annotations": annotations});
        if !s(&pv, "/metadata/resourceVersion").is_empty() {
            pv_metadata["resourceVersion"] = pv["metadata"]["resourceVersion"].clone();
        }
        patch(
            &pvs,
            &pv_name,
            json!({
                "metadata": pv_metadata,
                "spec": {"claimRef": {
                    "apiVersion": "v1",
                    "kind": "PersistentVolumeClaim",
                    "namespace": namespace,
                    "name": claim,
                    "uid": pvc["metadata"]["uid"]
                }}
            }),
        )
        .await?;
        mark_bound(&pvs, &pv_name, json!({"phase": "Bound"})).await?;
        patch(
            &pvcs,
            &claim,
            json!({
                "metadata": {"annotations": {
                    "pv.kubernetes.io/bind-completed": "yes",
                    "pv.kubernetes.io/bound-by-controller": "yes"
                }},
                "spec": {"volumeName": pv_name}
            }),
        )
        .await?;
        mark_bound(
            &pvcs,
            &claim,
            json!({
                "phase": "Bound",
                "accessModes": pvc["spec"]["accessModes"],
                "capacity": pv["spec"]["capacity"]
            }),
        )
        .await?;
        info!(%claim, pv = %pv_name, "bound persistent volume to state claim");
        pv = get(&pvs, &pv_name).await?;
    }

    let pending_from = annotation(&pv, REMOUNT);
    let is_nfs = pv["spec"]["nfs"].is_object();
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let needs_remount = if is_nfs {
        !nfs_mounted(&mounts, state_dir)
    } else {
        !pending_from.is_empty() && pending_from == pod_uid
    };
    let state_path = crate::state::state_file(state_dir);

    if needs_remount {
        let attempts: u32 = annotation(&pv, ATTEMPTS).parse().unwrap_or(0);
        if attempts >= 2 {
            bail!(
                "persistent volume {pv_name} is bound but is not mounted at {state_dir}; check the storage backend"
            );
        }
        let mut annotations = serde_json::Map::new();
        annotations.insert(REMOUNT.into(), json!(pod_uid));
        annotations.insert(ATTEMPTS.into(), json!((attempts + 1).to_string()));
        if Path::new(&state_path).is_file() {
            let saved = fs::read_to_string(&state_path).context("reading local scaler state")?;
            if saved.len() > 200_000 {
                bail!("local scaler state is too large to migrate automatically to {pv_name}");
            }
            annotations.insert(SAVED_STATE.into(), json!(saved));
        }
        patch(
            &pvs,
            &pv_name,
            json!({"metadata": {"annotations": annotations}}),
        )
        .await?;
        info!(%pod_name, pv = %pv_name, "recreating pod to mount persistent volume");
        pods.delete(&pod_name, &DeleteParams::default()).await?;
        // Wait for the controller to replace this pod.
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    let saved = annotation(&pv, SAVED_STATE);
    if !saved.is_empty() && !state_path.exists() {
        let tmp = state_path.with_extension("json.migrate");
        fs::write(&tmp, saved.as_bytes()).context("restoring scaler state")?;
        fs::rename(&tmp, &state_path).context("restoring scaler state")?;
        info!(path = %state_path.display(), "restored scaler state to persistent volume");
    }
    if !pending_from.is_empty() || !annotation(&pv, ATTEMPTS).is_empty() || !saved.is_empty() {
        patch(
            &pvs,
            &pv_name,
            json!({"metadata": {"annotations": {
                (REMOUNT): null,
                (ATTEMPTS): null,
                (SAVED_STATE): null
            }}}),
        )
        .await?;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim() -> Value {
        json!({"metadata": {"name": "state", "namespace": "scaler", "uid": "one"}, "spec": {}})
    }

    #[test]
    fn selects_only_volumes_reserved_for_the_claim() {
        let pvc = claim();
        let mut pv = json!({
            "metadata": {"name": "pv"},
            "spec": {"claimRef": {"name": "state", "namespace": "scaler", "uid": "one"}}
        });
        assert!(matches_claim(&pv, &pvc));
        pv["spec"]["claimRef"]["uid"] = json!("old");
        assert!(!matches_claim(&pv, &pvc));
        pv["spec"]["claimRef"]["uid"] = json!("one");
        pv["spec"]["claimRef"]["namespace"] = json!("other");
        assert!(!matches_claim(&pv, &pvc));
        pv["spec"]["claimRef"] = Value::Null;
        assert!(!matches_claim(&pv, &pvc));
    }

    #[test]
    fn detects_nfs_mount_for_state_directory() {
        let dir = "/var/lib/pertisk-kos-scaler";
        assert!(!nfs_mounted(
            "/dev/sda6 /var/lib/pertisk-kos-scaler ext4 rw 0 0\n",
            dir
        ));
        assert!(nfs_mounted(
            "server:/nfs /var/lib/pertisk-kos-scaler nfs4 rw 0 0\n",
            dir
        ));
        assert!(!nfs_mounted("server:/nfs /other nfs4 rw 0 0\n", dir));
    }
}
