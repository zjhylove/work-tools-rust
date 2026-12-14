use crate::models::*;
use anyhow::{anyhow, Result};
use reqwest::redirect::Policy;
use reqwest::{cookie::Jar, Client};
use std::sync::Arc;
use std::time::Duration;

pub struct KuboardClient {
    client: Client,
    base_url: String,
    logged_in: bool,
    username: String,
    password: String,
    kuboard_token: Option<String>,
}

impl KuboardClient {
    pub fn new(base_url: &str) -> Self {
        let cookie_jar = Arc::new(Jar::default());
        let client = Client::builder()
            .cookie_provider(cookie_jar)
            .redirect(Policy::none())
            // 整体超时上限：插件 handle_call 全局串行 + 宿主 30s 调用上限，
            // Kuboard 单请求卡死会拖垮全部插件功能（SSH 列表/转发等一起排队超时）
            .timeout(Duration::from_secs(25))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest Client 构建失败（TLS 后端初始化异常）");
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            logged_in: false,
            username: String::new(),
            password: String::new(),
            kuboard_token: None,
        }
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{}{}", self.base_url, path)
        }
    }

    fn resolve_url(base: &str, location: &str) -> String {
        if location.starts_with("http") {
            location.to_string()
        } else if location.starts_with('/') {
            if let Some(pos) = base.find("://") {
                let after = &base[pos + 3..];
                if let Some(he) = after.find('/') {
                    format!("{}{}", &base[..pos + 3 + he], location)
                } else {
                    format!("{}{}", base, location)
                }
            } else {
                format!("{}{}", base, location)
            }
        } else {
            format!("{}/{}", base.trim_end_matches('/'), location)
        }
    }

    fn capture_token(resp: &reqwest::Response, token: &mut Option<String>) {
        for (name, value) in resp.headers() {
            if name.as_str().eq_ignore_ascii_case("set-cookie") {
                let v = value.to_str().unwrap_or("");
                if let Some(tok) = v.strip_prefix("KuboardToken=") {
                    let end = tok.find(';').unwrap_or(tok.len());
                    *token = Some(tok[..end].to_string());
                }
            }
        }
    }

    /// 手动跟随 GET redirect 链，同时捕获 KuboardToken cookie
    async fn follow_get_redirects(
        client: &Client,
        base_url: &str,
        mut resp: reqwest::Response,
        token: &mut Option<String>,
    ) -> Result<reqwest::Response> {
        Self::capture_token(&resp, token);
        loop {
            let status = resp.status().as_u16();
            if !(300..400).contains(&status) {
                return Ok(resp);
            }
            let location = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow!("Redirect (HTTP {}) 缺少 Location header", status))?
                .to_string();
            let _ = resp.bytes().await;
            let next_url = Self::resolve_url(base_url, &location);
            resp = client.get(&next_url).send().await?;
            Self::capture_token(&resp, token);
        }
    }

    /// 获取 SSO req_id
    async fn fetch_req_id(&self) -> Result<String> {
        let resp = self.client.get(self.url("/kuboard/cluster")).send().await?;
        let mut dummy = None;
        let resp =
            Self::follow_get_redirects(&self.client, &self.base_url, resp, &mut dummy).await?;
        let final_url = resp.url().to_string();
        if let Some(pos) = final_url.find("req=") {
            return Ok(final_url[pos + 4..].to_string());
        }
        let resp = self
            .client
            .get(self.url("/login?state=%2Fkuboard%2Fcluster"))
            .send()
            .await?;
        let resp =
            Self::follow_get_redirects(&self.client, &self.base_url, resp, &mut dummy).await?;
        let final_url = resp.url().to_string();
        if let Some(pos) = final_url.find("req=") {
            return Ok(final_url[pos + 4..].to_string());
        }
        Err(anyhow!("无法获取 SSO req_id，请检查 Kuboard 地址"))
    }

    /// SSO 登录
    pub async fn login(&mut self, username: &str, password: &str) -> Result<LoginResult> {
        self.username = username.to_string();
        self.password = password.to_string();

        let req_id = self.fetch_req_id().await?;

        let pwd_json = format!("{{\"password\":\"{}\"}}", password);
        let body = format!(
            "login={}&password={}",
            urlencoding(username),
            urlencoding(&pwd_json)
        );

        let post_url = self.url(&format!("/sso/auth/default?req={}", req_id));
        let resp = self
            .client
            .post(&post_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;

        let status = resp.status().as_u16();

        if (300..400).contains(&status) {
            if let Some(location) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
                let next_url = Self::resolve_url(&self.base_url, location);
                let next_resp = self.client.get(&next_url).send().await?;
                Self::capture_token(&next_resp, &mut self.kuboard_token);
                let _ = Self::follow_get_redirects(
                    &self.client,
                    &self.base_url,
                    next_resp,
                    &mut self.kuboard_token,
                )
                .await?;
                if self.kuboard_token.is_some() {
                    self.logged_in = true;
                    return Ok(LoginResult {
                        success: true,
                        mfa_required: None,
                        message: None,
                    });
                }
            }
        }

        let text = resp.text().await?;
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(msg) = json["message"].as_str() {
                return Ok(parse_login_message(msg));
            }
        }

        if status == 200 {
            self.logged_in = true;
            return Ok(LoginResult {
                success: true,
                mfa_required: None,
                message: None,
            });
        }

        Err(anyhow!(
            "登录失败: HTTP {} - {}",
            status,
            text.chars().take(200).collect::<String>()
        ))
    }

    /// MFA 验证
    pub async fn mfa_verify(&mut self, passcode: &str) -> Result<()> {
        let resp = self
            .client
            .post(self.url("/login/password"))
            .header("Content-Type", "application/json")
            .json(&serde_json::json!({
                "username": self.username,
                "password": self.password,
                "passcode": passcode,
            }))
            .send()
            .await?;

        let text = resp.text().await?;
        let json: serde_json::Value =
            serde_json::from_str(&text).map_err(|_| anyhow!("MFA 响应非 JSON"))?;
        let mfa_status = json["mfaVerifyStatus"].as_str().unwrap_or("");
        match mfa_status {
            "Pass" | "Restored" => {
                self.logged_in = true;
                Ok(())
            }
            "Block" => Err(anyhow!("MFA 验证失败，验证码错误")),
            _ => Err(anyhow!("MFA 验证失败: {}", mfa_status)),
        }
    }

    pub fn is_logged_in(&self) -> bool {
        self.logged_in
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    /// 为 API 请求添加认证 Cookie
    fn api_req(&self, path: &str) -> reqwest::RequestBuilder {
        let mut req = self.client.get(self.url(path));
        if let Some(ref token) = self.kuboard_token {
            req = req.header(
                "Cookie",
                format!("KuboardToken={}; KuboardLogin=true", token),
            );
        }
        req
    }

    pub async fn list_clusters(&self) -> Result<Vec<String>> {
        let resp = self
            .api_req("/kuboard-api/cluster/GLOBAL/kind/KuboardLicensedClusters/LicensedClusters")
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            anyhow!(
                "集群列表接口返回非 JSON 数据 (HTTP {}, body: {})",
                status.as_u16(),
                &text[..text.len().min(500)]
            )
        })?;
        let clusters: Vec<String> = json["spec"]["clusters"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        Ok(clusters)
    }

    pub async fn list_namespaces(&self, cluster: &str) -> Result<Vec<String>> {
        let path = format!("/k8s-api/{}/api/v1/namespaces", cluster);
        let resp = self.api_req(&path).send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            anyhow!(
                "命名空间列表接口返回非 JSON 数据 (HTTP {}, body: {})",
                status.as_u16(),
                &text[..text.len().min(500)]
            )
        })?;
        let namespaces: Vec<String> = json["items"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|ns| ns["metadata"]["name"].as_str().map(String::from))
            .collect();
        Ok(namespaces)
    }

    /// 列出命名空间下的 Service（含 ClusterIP / NodePort 端口信息）
    pub async fn list_services(&self, cluster: &str, namespace: &str) -> Result<Vec<ServiceInfo>> {
        let path = format!(
            "/k8s-api/{}/api/v1/namespaces/{}/services?limit=500",
            cluster, namespace
        );
        let resp = self.api_req(&path).send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            anyhow!(
                "Service 列表接口返回非 JSON 数据 (HTTP {}, body: {})",
                status.as_u16(),
                &text[..text.len().min(500)]
            )
        })?;

        let services: Vec<ServiceInfo> = json["items"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .map(|svc| {
                let name = svc["metadata"]["name"].as_str().unwrap_or("").to_string();
                let service_type = svc["spec"]["type"]
                    .as_str()
                    .unwrap_or("ClusterIP")
                    .to_string();
                let cluster_ip = svc["spec"]["clusterIP"].as_str().unwrap_or("").to_string();
                let ports: Vec<ServicePortInfo> = svc["spec"]["ports"]
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .map(|p| ServicePortInfo {
                        name: p["name"].as_str().map(String::from),
                        port: p["port"].as_u64().unwrap_or(0) as u16,
                        // targetPort 可能是命名端口（字符串），统一兜底 0
                        target_port: p["targetPort"].as_u64().unwrap_or(0) as u16,
                        node_port: p["nodePort"].as_u64().map(|v| v as u16),
                        protocol: p["protocol"].as_str().unwrap_or("TCP").to_string(),
                    })
                    .collect();
                ServiceInfo {
                    name,
                    service_type,
                    cluster_ip,
                    ports,
                }
            })
            .collect();

        Ok(services)
    }

    /// 列出集群节点（内部 IP），用于服务转发的目标节点选择
    pub async fn list_nodes(&self, cluster: &str) -> Result<Vec<NodeInfo>> {
        let path = format!("/k8s-api/{}/api/v1/nodes?limit=500", cluster);
        let resp = self.api_req(&path).send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            anyhow!(
                "节点列表接口返回非 JSON 数据 (HTTP {}, body: {})",
                status.as_u16(),
                &text[..text.len().min(500)]
            )
        })?;

        let nodes: Vec<NodeInfo> = json["items"]
            .as_array()
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|n| {
                let name = n["metadata"]["name"].as_str().unwrap_or("").to_string();
                let ip = n["status"]["addresses"]
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .find(|a| a["type"].as_str() == Some("InternalIP"))
                    .and_then(|a| a["address"].as_str())
                    .unwrap_or("")
                    .to_string();
                if ip.is_empty() {
                    return None;
                }
                // NotReady 节点的 NodePort 大概率不可达：前置过滤，避免静默死转发
                let ready = n["status"]["conditions"]
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .any(|c| {
                        c["type"].as_str() == Some("Ready") && c["status"].as_str() == Some("True")
                    });
                if !ready {
                    return None;
                }
                Some(NodeInfo { name, ip })
            })
            .collect();

        Ok(nodes)
    }
}

fn urlencoding(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
            _ => format!("%{:02X}", c as u8),
        })
        .collect::<String>()
}

fn parse_login_message(msg: &str) -> LoginResult {
    if msg.contains("Login error") {
        let parts: Vec<&str> = msg.split(':').collect();
        if parts.len() >= 2 {
            match parts[1].trim() {
                "PASS" => LoginResult {
                    success: true,
                    mfa_required: None,
                    message: None,
                },
                "MFA_REQUIRED" => LoginResult {
                    success: false,
                    mfa_required: Some(true),
                    message: Some("需要双因子认证".into()),
                },
                "USER_NOT_FOUND" => LoginResult {
                    success: false,
                    mfa_required: None,
                    message: Some("用户名未找到".into()),
                },
                "WRONG_PASSWORD" => LoginResult {
                    success: false,
                    mfa_required: None,
                    message: Some("密码错误".into()),
                },
                "WRONG_PASSCODE" => LoginResult {
                    success: false,
                    mfa_required: None,
                    message: Some("验证码错误".into()),
                },
                _ => LoginResult {
                    success: false,
                    mfa_required: None,
                    message: Some(msg.to_string()),
                },
            }
        } else {
            LoginResult {
                success: false,
                mfa_required: None,
                message: Some(msg.to_string()),
            }
        }
    } else {
        LoginResult {
            success: false,
            mfa_required: None,
            message: Some(msg.to_string()),
        }
    }
}
