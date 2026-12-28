use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use regex::Regex;
use reqwest::{Certificate, Client};
use serde_json::{json, Value};

const SA_TOKEN_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/token";
const SA_CA_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt";

pub fn slugify_k8s(input: &str, max_len: usize) -> String {
    let re = Regex::new(r"[^a-z0-9-]+").unwrap();
    let multi = Regex::new(r"-{2,}").unwrap();
    let lowered = input.to_lowercase();
    let cleaned = re.replace_all(&lowered, "-");
    let collapsed = multi.replace_all(&cleaned, "-");
    let trimmed = collapsed.trim_matches('-');
    let cut: String = trimmed.chars().take(max_len).collect();
    let final_s = cut.trim_matches('-');
    if final_s.is_empty() {
        "app".to_string()
    } else {
        final_s.to_string()
    }
}

pub struct K8sClient {
    api_base: String,
    http: Client,
    probe_http: Client,
}

impl K8sClient {
    pub fn new() -> Self {
        let host = std::env::var("KUBERNETES_SERVICE_HOST").unwrap_or_default();
        let port = std::env::var("KUBERNETES_SERVICE_PORT").unwrap_or_else(|_| "443".to_string());
        let api_base = if host.is_empty() {
            String::new()
        } else {
            format!("https://{host}:{port}")
        };

        let mut builder = Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(5));
        if let Ok(ca_bytes) = std::fs::read(SA_CA_PATH) {
            if let Ok(cert) = Certificate::from_pem(&ca_bytes) {
                builder = builder.add_root_certificate(cert);
            }
        }
        let http = builder.build().expect("k8s http client");
        let probe_http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(3))
            .build()
            .expect("probe http client");
        Self {
            api_base,
            http,
            probe_http,
        }
    }

    pub fn is_in_cluster(&self) -> bool {
        !self.api_base.is_empty() && Path::new(SA_TOKEN_PATH).exists()
    }

    fn token(&self) -> Result<String> {
        if !self.is_in_cluster() {
            return Err(anyhow!("Not running inside Kubernetes cluster"));
        }
        Ok(std::fs::read_to_string(SA_TOKEN_PATH)?.trim().to_string())
    }

    async fn req_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        allow_404: bool,
    ) -> Result<Option<Value>> {
        let token = self.token()?;
        let url = format!("{}{path}", self.api_base);
        let mut req = self.http.request(method.clone(), &url).bearer_auth(&token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let st = resp.status();
        if allow_404 && st.as_u16() == 404 {
            return Ok(None);
        }
        let txt = resp.text().await?;
        if !st.is_success() {
            return Err(anyhow!(
                "K8s {method} {path} HTTP {st}: {}",
                txt.chars().take(300).collect::<String>()
            ));
        }
        if txt.trim().is_empty() {
            return Ok(Some(json!({})));
        }
        Ok(Some(serde_json::from_str(&txt)?))
    }

    pub async fn health(&self) -> Value {
        if !self.is_in_cluster() {
            return json!({"ok": false, "mode": "outside_cluster"});
        }
        let t = Instant::now();
        match self
            .req_json(reqwest::Method::GET, "/version", None, false)
            .await
        {
            Ok(Some(v)) => json!({
                "ok": true,
                "git_version": v["gitVersion"],
                "latency_ms": t.elapsed().as_millis()
            }),
            Ok(None) => json!({"ok": false}),
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        }
    }

    pub async fn ensure_namespace(&self, ns: &str) -> Result<()> {
        if self
            .req_json(
                reqwest::Method::GET,
                &format!("/api/v1/namespaces/{ns}"),
                None,
                true,
            )
            .await?
            .is_some()
        {
            return Ok(());
        }
        self.req_json(
            reqwest::Method::POST,
            "/api/v1/namespaces",
            Some(json!({
                "apiVersion": "v1",
                "kind": "Namespace",
                "metadata": {"name": ns, "labels": {"managed-by": "shipwright"}}
            })),
            false,
        )
        .await?;
        Ok(())
    }

    pub async fn upsert_configmap(
        &self,
        ns: &str,
        name: &str,
        data: Value,
        app_label: &str,
    ) -> Result<()> {
        let mut body = json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": name, "namespace": ns, "labels": {"app": app_label, "managed-by": "shipwright"}},
            "data": data
        });
        let path = format!("/api/v1/namespaces/{ns}/configmaps/{name}");
        let existing = self
            .req_json(reqwest::Method::GET, &path, None, true)
            .await?;
        if existing.is_none() {
            self.req_json(
                reqwest::Method::POST,
                &format!("/api/v1/namespaces/{ns}/configmaps"),
                Some(body),
                false,
            )
            .await?;
        } else if let Some(existing) = existing {
            body["metadata"]["resourceVersion"] = existing["metadata"]["resourceVersion"].clone();
            self.req_json(reqwest::Method::PUT, &path, Some(body), false)
                .await?;
        }
        Ok(())
    }

    /// Resolve mutable tags before approval, without starting an unapproved workload.
    /// Private registries may supply a pinned image directly. Only explicitly configured
    /// registries are queried, and Kubernetes credentials are never used here.
    pub async fn pin_image(&self, image: &str) -> Result<String> {
        fn digest_ok(d: &str) -> bool {
            d.strip_prefix("sha256:")
                .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        }
        if let Some((repo, digest)) = image.split_once('@') {
            anyhow::ensure!(
                !repo.is_empty() && digest_ok(digest),
                "invalid image digest"
            );
            return Ok(image.to_owned());
        }
        let (name, tag) = image
            .rsplit_once(':')
            .filter(|(_, t)| !t.contains('/'))
            .unwrap_or((image, "latest"));
        let (host, repo) = name
            .split_once('/')
            .filter(|(h, _)| h.contains('.') || h.contains(':') || *h == "localhost")
            .unwrap_or(("docker.io", name));
        let hub = matches!(
            host,
            "docker.io" | "registry-1.docker.io" | "index.docker.io"
        );
        let registry = if hub { "registry-1.docker.io" } else { host };
        let repo = if hub && !repo.contains('/') {
            format!("library/{repo}")
        } else {
            repo.to_owned()
        };
        anyhow::ensure!(
            hub || std::env::var("SHIPWRIGHT_OCI_REGISTRIES")
                .unwrap_or_default()
                .split(',')
                .any(|h| h.trim() == host),
            "use an immutable image@sha256 digest for this registry"
        );
        anyhow::ensure!(
            registry
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
                && repo
                    .split('/')
                    .chain(std::iter::once(tag))
                    .all(|v| !matches!(v, "" | "." | "..")
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))),
            "invalid registry reference"
        );
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        let mut request=client.head(format!("https://{registry}/v2/{repo}/manifests/{tag}"))
            .header("Accept","application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json");
        if hub {
            let token: Value = client
                .get("https://auth.docker.io/token")
                .query(&[
                    ("service", "registry.docker.io"),
                    ("scope", &format!("repository:{repo}:pull")),
                ])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            request = request.bearer_auth(
                token["token"]
                    .as_str()
                    .ok_or_else(|| anyhow!("anonymous pull unavailable"))?,
            );
        }
        let resp = request.send().await?.error_for_status()?;
        let hash = resp
            .headers()
            .get("docker-content-digest")
            .and_then(|h| h.to_str().ok())
            .filter(|h| digest_ok(h))
            .ok_or_else(|| anyhow!("registry did not confirm an immutable image digest"))?;
        Ok(format!("{name}@{hash}"))
    }

    pub async fn verify_service(&self, ns: &str, name: &str, port: i64) -> Result<()> {
        let srv = self
            .req_json(
                reqwest::Method::GET,
                &format!("/api/v1/namespaces/{ns}/services/{name}"),
                None,
                false,
            )
            .await?
            .ok_or_else(|| anyhow!("service missing"))?;
        anyhow::ensure!(
            srv["spec"]["selector"]["app"] == name
                && srv["spec"]["selector"]["managed-by"] == "shipwright"
                && srv["spec"]["ports"].as_array().is_some_and(|ports| ports
                    .iter()
                    .any(|e| e["port"] == 80 && e["targetPort"] == port)),
            "service selector or target port mismatch"
        );
        Ok(())
    }

    pub async fn upsert_service(
        &self,
        ns: &str,
        name: &str,
        env_label: &str,
        port: i64,
    ) -> Result<()> {
        self.service_for(ns, name, env_label, port, name).await
    }
    async fn service_for(
        &self,
        ns: &str,
        name: &str,
        env_label: &str,
        port: i64,
        selector: &str,
    ) -> Result<()> {
        let path = format!("/api/v1/namespaces/{ns}/services/{name}");
        let existing = self
            .req_json(reqwest::Method::GET, &path, None, true)
            .await?;
        let mut body = json!({
            "apiVersion": "v1",
            "kind": "Service",
            "metadata": {"name": name, "namespace": ns, "labels": {"managed-by": "shipwright", "app": name, "shipwright-env": env_label}},
            "spec": {
                "type": "ClusterIP",
                "selector": {"app": selector, "managed-by": "shipwright"},
                "ports": [{"name": "http", "port": 80, "targetPort": port, "protocol": "TCP"}]
            }
        });
        if let Some(ex) = existing {
            body["metadata"]["resourceVersion"] = ex["metadata"]["resourceVersion"].clone();
            body["spec"]["clusterIP"] = ex["spec"]["clusterIP"].clone();
            self.req_json(reqwest::Method::PUT, &path, Some(body), false)
                .await?;
        } else {
            self.req_json(
                reqwest::Method::POST,
                &format!("/api/v1/namespaces/{ns}/services"),
                Some(body),
                false,
            )
            .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_deployment(
        &self,
        ns: &str,
        name: &str,
        env_label: &str,
        image: &str,
        port: i64,
        health_path: &str,
        commit_sha: &str,
        revision: i64,
        configmap_name: Option<&str>,
        command: Option<Vec<&str>>,
        project_path: &str,
    ) -> Result<()> {
        let mut container = json!({
            "name": "app",
            "image": image,
            "imagePullPolicy": "Always",
            "ports": [{"containerPort": port, "protocol": "TCP"}],
            "env": [
                {"name": "PORT", "value": port.to_string()},
                {"name": "SHIPWRIGHT_COMMIT_SHA", "value": commit_sha},
                {"name": "SHIPWRIGHT_ENV", "value": env_label},
                {"name": "SHIPWRIGHT_PROJECT", "value": project_path}
            ],
            "resources": {
                "requests": {"cpu": "50m", "memory": "64Mi"},
                "limits": {"cpu": "300m", "memory": "256Mi"}
            },
            "readinessProbe": {
                "httpGet": {"path": if health_path.is_empty() { "/" } else { health_path }, "port": port},
                "initialDelaySeconds": 2,
                "periodSeconds": 3,
                "failureThreshold": 10
            },
            "livenessProbe": {
                "httpGet": {"path": if health_path.is_empty() { "/" } else { health_path }, "port": port},
                "initialDelaySeconds": 5,
                "periodSeconds": 10
            }
        });
        if let Some(cmd) = command {
            container["command"] = json!(cmd);
        }
        let mut volumes = vec![];
        if let Some(cm) = configmap_name {
            container["volumeMounts"] = json!([{"name": "app-code", "mountPath": "/app"}]);
            volumes.push(json!({"name": "app-code", "configMap": {"name": cm}}));
        }

        let annotations = json!({
            "shipwright.io/commit-sha": commit_sha,
            "shipwright.io/revision": revision.to_string(),
            "shipwright.io/configmap": configmap_name.unwrap_or("")
        });
        let labels = json!({"app": name, "shipwright-env": env_label, "managed-by": "shipwright"});
        let mut body = json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": name, "namespace": ns, "labels": labels, "annotations": annotations},
            "spec": {
                "replicas": 1,
                "revisionHistoryLimit": 5,
                "selector": {"matchLabels": {"app": name, "shipwright-env": env_label}},
                "template": {
                    "metadata": {"labels": labels, "annotations": annotations},
                    "spec": {"automountServiceAccountToken":false,"containers": [container], "volumes": volumes}
                }
            }
        });
        let path = format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}");
        let existing = self
            .req_json(reqwest::Method::GET, &path, None, true)
            .await?;
        if existing.is_none() {
            self.req_json(
                reqwest::Method::POST,
                &format!("/apis/apps/v1/namespaces/{ns}/deployments"),
                Some(body),
                false,
            )
            .await?;
        } else if let Some(existing) = existing {
            body["metadata"]["resourceVersion"] = existing["metadata"]["resourceVersion"].clone();
            self.req_json(reqwest::Method::PUT, &path, Some(body), false)
                .await?;
        }
        Ok(())
    }

    pub async fn traffic(
        &self,
        ns: &str,
        name: &str,
        env: &str,
        dep: &str,
        port: i64,
        weight: Option<i64>,
    ) -> Result<()> {
        let stable = format!("{dep}-s");
        let gateway = format!("{dep}-r");
        let Some(w) = weight else {
            self.upsert_service(ns, name, env, port).await?;
            tokio::time::sleep(Duration::from_secs(3)).await;
            self.delete_deployment_only(ns, &gateway).await?;
            self.req_json(
                reqwest::Method::DELETE,
                &format!("/api/v1/namespaces/{ns}/services/{stable}"),
                None,
                true,
            )
            .await?;
            return self.delete_deployment_and_service(ns, dep).await;
        };
        let image = std::env::var("SHIPWRIGHT_ROUTER_IMAGE")?;
        self.service_for(ns, &stable, env, port, name).await?;
        self.upsert_service(ns, dep, env, port).await?;
        let labels = json!({"app":gateway,"managed-by":"shipwright","shipwright-track":"router"});
        let body = json!({"apiVersion":"apps/v1","kind":"Deployment","metadata":{"name":gateway,"namespace":ns,"labels":labels},
"spec":{"replicas":1,"selector":{"matchLabels":labels},"template":{"metadata":{"labels":labels},"spec":{"automountServiceAccountToken":false,
"securityContext":{"runAsNonRoot":true,"runAsUser":10001,"seccompProfile":{"type":"RuntimeDefault"}},
"containers":[{"name":"router","image":image,"imagePullPolicy":"IfNotPresent","args":["traffic",format!("http://{stable}"),format!("http://{dep}"),w.to_string()],
"securityContext":{"allowPrivilegeEscalation":false,"readOnlyRootFilesystem":true,"capabilities":{"drop":["ALL"]}},
"readinessProbe":{"tcpSocket":{"port":8080},"periodSeconds":2},"resources":{"requests":{"cpu":"20m","memory":"32Mi"},"limits":{"cpu":"500m","memory":"256Mi"}}}]}}}});
        self.req_json(
            reqwest::Method::POST,
            &format!("/apis/apps/v1/namespaces/{ns}/deployments"),
            Some(body),
            false,
        )
        .await?;
        anyhow::ensure!(
            self.wait_deployment_ready(ns, &gateway, 90).await["ready"] == true,
            "router unavailable"
        );
        self.service_for(ns, name, env, 8080, &gateway).await
    }
    pub async fn wait_deployment_ready(&self, ns: &str, name: &str, timeout_secs: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        let path = format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}");
        let mut last = json!({"ready": false});
        while Instant::now() < deadline {
            if let Ok(Some(dep)) = self.req_json(reqwest::Method::GET, &path, None, true).await {
                let gen = dep["metadata"]["generation"].as_i64().unwrap_or(0);
                let obs = dep["status"]["observedGeneration"].as_i64().unwrap_or(0);
                let total = dep["status"]["replicas"].as_i64().unwrap_or(0);
                let ready = dep["status"]["readyReplicas"].as_i64().unwrap_or(0);
                let updated = dep["status"]["updatedReplicas"].as_i64().unwrap_or(0);
                let avail = dep["status"]["availableReplicas"].as_i64().unwrap_or(0);
                let desired = dep["spec"]["replicas"].as_i64().unwrap_or(1);
                let is_ready = gen > 0
                    && obs >= gen
                    && desired > 0
                    && total == desired
                    && ready == desired
                    && updated == desired
                    && avail == desired;
                last = json!({
                    "ready": is_ready,
                    "replicas": total,
                    "ready_replicas": ready,
                    "updated_replicas": updated,
                    "available_replicas": avail,
                    "commit_sha":dep["spec"]["template"]["metadata"]["annotations"]["shipwright.io/commit-sha"],
                    "generation": gen
                });
                if is_ready {
                    return last;
                }
            }
            tokio::time::sleep(Duration::from_millis(1200)).await;
        }
        last
    }

    pub async fn get_pods_and_logs(&self, ns: &str, app_label: &str) -> Value {
        let path = format!("/api/v1/namespaces/{ns}/pods?labelSelector=app%3D{app_label}");
        let pods_val = self
            .req_json(reqwest::Method::GET, &path, None, true)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let items = pods_val["items"].as_array().cloned().unwrap_or_default();
        let mut pods_out = Vec::new();
        for p in items.iter().take(5) {
            let c_stats = p["status"]["containerStatuses"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let restarts: i64 = c_stats
                .iter()
                .map(|c| c["restartCount"].as_i64().unwrap_or(0))
                .sum();
            let ready = !c_stats.is_empty()
                && c_stats
                    .iter()
                    .all(|c| c["ready"].as_bool().unwrap_or(false));
            pods_out.push(json!({
                "name": p["metadata"]["name"],
                "phase": p["status"]["phase"],
                "ready": ready,
                "restarts": restarts,
                "pod_ip": p["status"]["podIP"],
                "commit_sha": p["metadata"]["annotations"]["shipwright.io/commit-sha"]
            }));
        }
        let mut logs_tail = String::new();
        if let Some(pod_name) = pods_out.first().and_then(|p| p["name"].as_str()) {
            if let Ok(token) = self.token() {
                let log_url = format!(
                    "{}/api/v1/namespaces/{ns}/pods/{pod_name}/log?tailLines=40",
                    self.api_base
                );
                if let Ok(r) = self.http.get(&log_url).bearer_auth(&token).send().await {
                    if r.status().is_success() {
                        logs_tail = r.text().await.unwrap_or_default();
                    }
                }
            }
        }
        let tail_cut: String = logs_tail
            .chars()
            .rev()
            .take(2500)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        json!({"pods": pods_out, "logs_tail": tail_cut})
    }

    /// Verify the intended track directly. A shared Service could answer from its sibling.
    pub async fn verify_target(
        &self,
        ns: &str,
        app: &str,
        sha: &str,
        port: i64,
        hp: &str,
        canary: bool,
    ) -> Result<String> {
        let path = format!(
            "/api/v1/namespaces/{ns}/pods?labelSelector=app%3D{app}%2Cmanaged-by%3Dshipwright"
        );
        let list = self
            .req_json(reqwest::Method::GET, &path, None, false)
            .await?
            .ok_or_else(|| anyhow!("missing pod list"))?;
        let mut digest = None;
        for pod in list["items"]
            .as_array()
            .ok_or_else(|| anyhow!("invalid pod list"))?
        {
            let meta = &pod["metadata"];
            if !meta["deletionTimestamp"].is_null()
                || (meta["labels"]["shipwright-track"] == "canary") != canary
            {
                continue;
            }
            anyhow::ensure!(
                meta["annotations"]["shipwright.io/commit-sha"] == sha,
                "unexpected pod revision"
            );
            let status = pod["status"]["containerStatuses"]
                .as_array()
                .and_then(|cs| cs.iter().find(|c| c["name"] == "app"))
                .ok_or_else(|| anyhow!("missing app container"))?;
            anyhow::ensure!(status["ready"] == true, "target pod is not ready");
            let ip = pod["status"]["podIP"]
                .as_str()
                .ok_or_else(|| anyhow!("pod IP not allocated"))?
                .parse::<std::net::IpAddr>()?;
            let url = format!(
                "http://{}{hp}",
                std::net::SocketAddr::new(ip, port.try_into()?)
            );
            anyhow::ensure!(
                self.probe_http.get(url).send().await?.status().is_success(),
                "target pod probe failed"
            );
            let image = status["imageID"]
                .as_str()
                .unwrap_or("")
                .rsplit("://")
                .next()
                .unwrap_or("");
            let (_, hash) = image.split_once("@sha256:").ok_or_else(|| {
                anyhow!("runtime did not supply an immutable pullable image digest")
            })?;
            anyhow::ensure!(
                hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
                "invalid image digest"
            );
            if let Some(expected) = &digest {
                anyhow::ensure!(expected == image, "pods have different digests")
            }
            digest = Some(image.to_string());
        }
        digest.ok_or_else(|| anyhow!("no live target pod"))
    }

    pub async fn probe_service_http(
        &self,
        ns: &str,
        service_name: &str,
        health_path: &str,
    ) -> Value {
        let base = format!("http://{service_name}.{ns}.svc.cluster.local");
        let hp = if health_path.is_empty() {
            "/health".to_string()
        } else if health_path.starts_with('/') {
            health_path.to_string()
        } else {
            format!("/{health_path}")
        };
        let mut checks = Vec::new();
        let mut ok = false;
        for target in [hp.as_str(), "/"] {
            let t = Instant::now();
            match self.probe_http.get(format!("{base}{target}")).send().await {
                Ok(r) => {
                    let code = r.status().as_u16();
                    let body = r.text().await.unwrap_or_default();
                    let passed = (200..300).contains(&code);
                    if checks.is_empty() {
                        ok = passed;
                    }
                    checks.push(json!({
                        "path": target,
                        "status_code": code,
                        "latency_ms": t.elapsed().as_millis(),
                        "ok": passed,
                        "body_preview": body.chars().take(240).collect::<String>()
                    }));
                }
                Err(e) => {
                    checks.push(json!({"path": target, "ok": false, "error": e.to_string()}));
                }
            }
        }
        json!({"ok": ok, "service_url": base, "checks": checks})
    }

    async fn wait_absent(&self, path: &str) -> Result<()> {
        for _ in 0..40 {
            if self
                .req_json(reqwest::Method::GET, path, None, true)
                .await?
                .is_none()
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(anyhow!("resource deletion still pending"))
    }

    pub async fn preview_absent(&self, ns: &str, name: &str) -> Result<bool> {
        for path in [
            format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}"),
            format!("/api/v1/namespaces/{ns}/services/{name}"),
        ] {
            if self
                .req_json(reqwest::Method::GET, &path, None, true)
                .await?
                .is_some()
            {
                return Ok(false);
            }
        }
        let path = format!("/api/v1/namespaces/{ns}/pods?labelSelector=app%3D{name}");
        let pods = self
            .req_json(reqwest::Method::GET, &path, None, false)
            .await?;
        Ok(pods.is_some_and(|list| {
            list["items"]
                .as_array()
                .is_some_and(|items| items.is_empty())
        }))
    }

    pub async fn delete_deployment_and_service(&self, ns: &str, name: &str) -> Result<()> {
        let _ = self
            .req_json(
                reqwest::Method::DELETE,
                &format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}"),
                None,
                true,
            )
            .await?;
        let _ = self
            .req_json(
                reqwest::Method::DELETE,
                &format!("/api/v1/namespaces/{ns}/services/{name}"),
                None,
                true,
            )
            .await?;
        self.wait_absent(&format!("/api/v1/namespaces/{ns}/services/{name}"))
            .await?;
        self.wait_absent(&format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}"))
            .await
    }

    pub async fn delete_deployment_only(&self, ns: &str, name: &str) -> Result<()> {
        let _ = self
            .req_json(
                reqwest::Method::DELETE,
                &format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}"),
                None,
                true,
            )
            .await?;
        self.wait_absent(&format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}"))
            .await
    }

    pub async fn scale_deployment(&self, ns: &str, name: &str, replicas: i64) -> Result<()> {
        let path = format!("/apis/apps/v1/namespaces/{ns}/deployments/{name}");
        if let Some(mut dep) = self
            .req_json(reqwest::Method::GET, &path, None, false)
            .await?
        {
            dep["spec"]["replicas"] = json!(replicas.max(1));
            self.req_json(reqwest::Method::PUT, &path, Some(dep), false)
                .await?;
        }
        Ok(())
    }

    /// The candidate has a private Service. Only the router selects both versions.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_canary_deployment(
        &self,
        ns: &str,
        canary_name: &str,
        service_app_label: &str,
        env_label: &str,
        image: &str,
        port: i64,
        health_path: &str,
        commit_sha: &str,
        replicas: i64,
        configmap_name: Option<&str>,
        command: Option<Vec<&str>>,
        project_path: &str,
    ) -> Result<()> {
        let mut container = json!({
            "name": "app",
            "image": image,
            "imagePullPolicy": "Always",
            "ports": [{"containerPort": port, "protocol": "TCP"}],
            "env": [
                {"name": "PORT", "value": port.to_string()},
                {"name": "SHIPWRIGHT_COMMIT_SHA", "value": commit_sha},
                {"name": "SHIPWRIGHT_ENV", "value": format!("{env_label}-canary")},
                {"name": "SHIPWRIGHT_PROJECT", "value": project_path}
            ],
            "resources": {
                "requests": {"cpu": "50m", "memory": "64Mi"},
                "limits": {"cpu": "300m", "memory": "256Mi"}
            },
            "readinessProbe": {
                "httpGet": {"path": if health_path.is_empty() { "/" } else { health_path }, "port": port},
                "initialDelaySeconds": 2,
                "periodSeconds": 3,
                "failureThreshold": 10
            }
        });
        if let Some(cmd) = command {
            container["command"] = json!(cmd);
        }
        let mut volumes = vec![];
        if let Some(cm) = configmap_name {
            container["volumeMounts"] = json!([{"name": "app-code", "mountPath": "/app"}]);
            volumes.push(json!({"name": "app-code", "configMap": {"name": cm}}));
        }

        let selector_labels = json!({
            "app": service_app_label,
            "shipwright-track": "canary"
        });
        let pod_labels = json!({
            "app": service_app_label,
            "shipwright-env": format!("{env_label}-canary"),
            "shipwright-track": "canary",
            "managed-by": "shipwright"
        });
        let annotations = json!({
            "shipwright.io/commit-sha": commit_sha,
            "shipwright.io/track": "canary",
            "shipwright.io/configmap": configmap_name.unwrap_or("")
        });
        let mut body = json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": canary_name, "namespace": ns, "labels": pod_labels, "annotations": annotations},
            "spec": {
                "replicas": replicas.max(1),
                "selector": {"matchLabels": selector_labels},
                "template": {
                    "metadata": {"labels": pod_labels, "annotations": annotations},
                    "spec": {"automountServiceAccountToken":false,"containers": [container], "volumes": volumes}
                }
            }
        });
        let path = format!("/apis/apps/v1/namespaces/{ns}/deployments/{canary_name}");
        let existing = self
            .req_json(reqwest::Method::GET, &path, None, true)
            .await?;
        if existing.is_none() {
            self.req_json(
                reqwest::Method::POST,
                &format!("/apis/apps/v1/namespaces/{ns}/deployments"),
                Some(body),
                false,
            )
            .await?;
        } else if let Some(existing) = existing {
            body["metadata"]["resourceVersion"] = existing["metadata"]["resourceVersion"].clone();
            self.req_json(reqwest::Method::PUT, &path, Some(body), false)
                .await?;
        }
        Ok(())
    }

    /// Launch a real ephemeral Kubernetes `batch/v1 Job` inside `shipwright-sandboxes`,
    /// wait for completion, and stream back the real container stdout/stderr!
    pub async fn run_ephemeral_job(
        &self,
        ns: &str,
        job_name: &str,
        image: &str,
        shell_script: &str,
        cm_name: &str,
        timeout_secs: u64,
    ) -> Result<(i32, String)> {
        let body = json!({
            "apiVersion": "batch/v1",
            "kind": "Job",
            "metadata": {
                "name": job_name,
                "namespace": ns,
                "labels": {"app": job_name, "managed-by": "shipwright", "shipwright-kind": "sandbox-job"}
            },
            "spec": {
                "backoffLimit": 0,
                "activeDeadlineSeconds": timeout_secs.max(30),
                "ttlSecondsAfterFinished": 120,
                "template": {
                    "metadata": {"labels": {"job-name": job_name, "managed-by": "shipwright"}},
                    "spec": {
                        "restartPolicy": "Never",
                        "automountServiceAccountToken": false,
                        "initContainers": [{
                            "name":"unpack","image":std::env::var("SHIPWRIGHT_K8S_PYTHON_IMAGE").unwrap_or_else(|_|"python:3.12-slim".into()),
                            "command":["python3","/bundle/unpack.py"],
                            "volumeMounts":[{"name":"repo-bundle","mountPath":"/bundle","readOnly":true},{"name":"work","mountPath":"/tmp/work"}]
                        }],
                        "containers": [{
                            "name": "sandbox",
                            "image": image,
                            "imagePullPolicy": "IfNotPresent",
                            "command": ["sh", "-c", shell_script],
                            "resources": {
                                "requests": {"cpu": "100m", "memory": "128Mi"},
                                "limits": {"cpu": "500m", "memory": "512Mi"}
                            },
                            "volumeMounts": [{"name": "work", "mountPath": "/tmp/work"}]
                        }],
                        "volumes": [{"name": "repo-bundle", "configMap": {"name": cm_name}},{"name":"work","emptyDir":{}}]
                    }
                }
            }
        });
        self.req_json(
            reqwest::Method::POST,
            &format!("/apis/batch/v1/namespaces/{ns}/jobs"),
            Some(body),
            false,
        )
        .await?;

        let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(30));
        let mut succeeded = false;
        while Instant::now() < deadline {
            if let Ok(Some(j)) = self
                .req_json(
                    reqwest::Method::GET,
                    &format!("/apis/batch/v1/namespaces/{ns}/jobs/{job_name}"),
                    None,
                    true,
                )
                .await
            {
                let succ = j["status"]["succeeded"].as_i64().unwrap_or(0);
                let fail = j["status"]["failed"].as_i64().unwrap_or(0);
                if succ > 0 {
                    succeeded = true;
                    break;
                }
                if fail > 0 {
                    succeeded = false;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(1200)).await;
        }

        let mut exit_code = if succeeded {
            0
        } else if Instant::now() >= deadline {
            124
        } else {
            1
        };
        // Fetch logs from the Job's Pod
        let mut logs = String::new();
        if let Ok(Some(pods)) = self
            .req_json(
                reqwest::Method::GET,
                &format!("/api/v1/namespaces/{ns}/pods?labelSelector=job-name%3D{job_name}"),
                None,
                true,
            )
            .await
        {
            if let Some(pod_name) = pods["items"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|p| p["metadata"]["name"].as_str())
            {
                let code = pods["items"][0]["status"]["containerStatuses"][0]["state"]
                    ["terminated"]["exitCode"]
                    .as_i64();
                if let Some(code) = code.filter(|c| *c != 0) {
                    exit_code = code as i32;
                }
                if let Ok(token) = self.token() {
                    let log_url = format!("{}/api/v1/namespaces/{ns}/pods/{pod_name}/log?container=sandbox&tailLines=150", self.api_base);
                    if let Ok(r) = self.http.get(&log_url).bearer_auth(&token).send().await {
                        logs = r.text().await.unwrap_or_default();
                    }
                }
            }
        }
        Ok((exit_code, logs))
    }

    pub async fn delete_job_and_configmap(&self, ns: &str, name: &str) -> Result<()> {
        let job =
            format!("/apis/batch/v1/namespaces/{ns}/jobs/{name}?propagationPolicy=Background");
        let cm = format!("/api/v1/namespaces/{ns}/configmaps/{name}");
        let (job_result, cm_result) = tokio::join!(
            self.req_json(reqwest::Method::DELETE, &job, None, true),
            self.req_json(reqwest::Method::DELETE, &cm, None, true)
        );
        job_result?;
        cm_result?;
        Ok(())
    }
}
