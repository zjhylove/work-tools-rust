//! # MCP 工具注册表（44 个）
//!
//! P0 k8s-forward（22）+ P1 ssh-session/sql-console/redis-client（10）
//! + P2 http-client/db-doc/object-storage（9）+ P3 hrms-kit（3）。
//!
//! 设计约束：
//! - 全部复用既有插件方法面，**不新增插件侧改动**；插件未安装时错误在 call 时暴露
//! - 凭据永不进 AI 上下文：db-doc 密码置 null、Kuboard 登录优先 use_saved（服务端取存储凭据）
//! - timeout 参数在 MCP 层 clamp 到宿主 `call_plugin_method` 30s 上限以内
//!   （ssh-session 插件本身钳 25s）
//!
//! handler 形状规则：
//! - 直通型：参数原样透传（缺失必填字段由插件报"缺少参数"，MCP 不重复校验）
//! - 塑形型：见各 `*_from_args` 纯函数（可单测）

use serde_json::{json, Value};
use std::sync::Arc;
use std::sync::LazyLock;

use crate::plugin_manager::PluginManager;

/// 宿主单次插件调用上限，派生自 `plugin_manager::PLUGIN_CALL_TIMEOUT`（单一来源）；
/// MCP 层 timeout_ms 钳制不得高于它，否则宿主先超时、插件调用被丢弃
const HOST_CALL_TIMEOUT_MS: u64 = crate::plugin_manager::PLUGIN_CALL_TIMEOUT.as_millis() as u64;
/// ssh-session 单命令上限。生成方：`plugins/ssh-session/src/ssh.rs` 的
/// `MAX_EXEC_TIMEOUT_MS`（插件内 `exec_timeout` 钳制）；消费方：wt_ssh_exec 缺省值
/// 与钳制。插件是独立 cdylib 无法 import，改插件常量时必须同步这里。
const SSH_EXEC_TIMEOUT_MS: u64 = 25_000;

/// 工具 handler 的 future 类型（零新依赖：手写等价 `BoxFuture`）
pub type ToolFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Value>> + Send + 'static>>;

/// 工具 handler：普通函数指针（无捕获闭包）
pub type Handler = fn(Arc<PluginManager>, Value) -> ToolFuture;

/// MCP 工具描述符（schema 静态注册；插件缺失时 tools/list 仍全量列出）
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub handler: Handler,
}

// ── 统一辅助 ─────────────────────────────────────────────────────────────────

/// 薄封装插件调用，错误串接 "插件.方法: 错误"
async fn call(
    manager: &Arc<PluginManager>,
    plugin_id: &str,
    method: &str,
    params: Value,
) -> anyhow::Result<Value> {
    manager
        .call_plugin_method(plugin_id, method, params)
        .await
        .map_err(|e| anyhow::anyhow!("{plugin_id}.{method}: {e}"))
}

fn req_str(args: &Value, key: &str) -> anyhow::Result<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("缺少参数: {key}"))
}

fn opt_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| v.as_u64())
}

// ── schema 构造辅助 ──────────────────────────────────────────────────────────

fn t_str(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}

fn t_int(desc: &str) -> Value {
    json!({ "type": "integer", "description": desc })
}

fn t_bool(desc: &str) -> Value {
    json!({ "type": "boolean", "description": desc })
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

// ── 直通 handler 宏 ──────────────────────────────────────────────────────────

/// 无参直通：插件方法忽略参数
macro_rules! pt0 {
    ($f:ident, $plugin:literal, $method:literal) => {
        fn $f(m: Arc<PluginManager>, _args: Value) -> ToolFuture {
            Box::pin(async move { call(&m, $plugin, $method, json!({})).await })
        }
    };
}

/// 带参直通：arguments 原样透传
macro_rules! pt {
    ($f:ident, $plugin:literal, $method:literal) => {
        fn $f(m: Arc<PluginManager>, args: Value) -> ToolFuture {
            Box::pin(async move { call(&m, $plugin, $method, args).await })
        }
    };
}

// ═══ P0 — k8s-forward（22 个）═══════════════════════════════════════════════

pt0!(h_kuboard_status, "k8s-forward", "kuboard_status");
pt!(h_kuboard_mfa, "k8s-forward", "kuboard_mfa");
pt0!(h_list_clusters, "k8s-forward", "list_clusters");
pt!(h_list_namespaces, "k8s-forward", "list_namespaces");
pt!(h_list_services, "k8s-forward", "list_services");
pt!(h_list_nodes, "k8s-forward", "list_nodes");
pt0!(
    h_list_ssh_connections,
    "k8s-forward",
    "ssh_list_connections"
);
pt!(h_add_ssh_connection, "k8s-forward", "ssh_add_connection");
pt!(h_ssh_connect, "k8s-forward", "ssh_connect");
pt!(h_ssh_disconnect, "k8s-forward", "ssh_disconnect");
pt0!(h_list_forwards, "k8s-forward", "list_active_forwards");
pt0!(h_list_forward_rules, "k8s-forward", "list_forward_rules");
pt!(h_stop_forward, "k8s-forward", "unforward_pod");
pt!(h_proxy_start, "k8s-forward", "proxy_start");
pt0!(h_proxy_stop, "k8s-forward", "proxy_stop");
pt0!(h_proxy_status, "k8s-forward", "proxy_status");
pt0!(h_list_proxy_mappings, "k8s-forward", "list_proxy_mappings");
pt!(
    h_update_proxy_mapping,
    "k8s-forward",
    "update_proxy_mapping"
);

/// `wt_kuboard_login`：显式三参直登；否则 use_saved（默认 true）→
/// `get_config` 取存储的 kuboard 凭据（仅内存中转，不回传 AI）→ `kuboard_login`。
/// 回包只透传 `{success, mfa_required?, message?}`。
fn h_kuboard_login(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let url = args.get("url").and_then(|v| v.as_str()).map(str::to_string);
        let username = args
            .get("username")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let password = args
            .get("password")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let use_saved = args
            .get("use_saved")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let creds = match (url, username, password) {
            (Some(u), Some(n), Some(p)) => json!({ "url": u, "username": n, "password": p }),
            _ if use_saved => {
                let cfg = call(&m, "k8s-forward", "get_config", json!({})).await?;
                cfg.get("kuboard")
                    .filter(|kb| {
                        kb.get("url")
                            .and_then(|v| v.as_str())
                            .is_some_and(|u| !u.is_empty())
                    })
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "存储中无 Kuboard 凭据，请先传 url/username/password 或在 GUI 登录一次"
                        )
                    })?
            }
            _ => anyhow::bail!("未提供 url/username/password 且 use_saved=false"),
        };

        let res = call(&m, "k8s-forward", "kuboard_login", creds).await?;
        let mut out =
            json!({ "success": res.get("success").cloned().unwrap_or(Value::Bool(false)) });
        if let Some(v) = res.get("mfa_required") {
            out["mfa_required"] = v.clone();
        }
        if let Some(v) = res.get("message") {
            out["message"] = v.clone();
        }
        Ok(out)
    })
}

/// `wt_forward`：组 ForwardRule 对象（`local_port` 0=自动分配，回包含实际端口）
fn forward_rule_from_args(args: &Value) -> anyhow::Result<Value> {
    let connection_id = req_str(args, "connection_id")?;
    let remote_host = req_str(args, "remote_host")?;
    let remote_port =
        opt_u64(args, "remote_port").ok_or_else(|| anyhow::anyhow!("缺少参数: remote_port"))?;
    let local_port = opt_u64(args, "local_port").unwrap_or(0);
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("mcp-{remote_host}-{remote_port}"));
    Ok(json!({
        "id": "",
        "name": name,
        "local_host": "127.0.0.1",
        "local_port": local_port,
        "remote_host": remote_host,
        "remote_port": remote_port,
        "rule_type": "Manual",
        "ssh_connection_id": connection_id,
    }))
}

fn h_forward(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let rule = forward_rule_from_args(&args)?;
        call(&m, "k8s-forward", "add_forward_rule", rule).await
    })
}

/// `wt_forward_service`：MCP 侧 `connection_id` → 插件侧 `ssh_connection_id`。
/// `service_port` 必填（插件按 ports[].port 精确匹配，缺省 0 必然找不到）。
fn forward_service_params_from_args(args: &Value) -> anyhow::Result<Value> {
    Ok(json!({
        "ssh_connection_id": req_str(args, "connection_id")?,
        "cluster": req_str(args, "cluster")?,
        "namespace": req_str(args, "namespace")?,
        "service_name": req_str(args, "service_name")?,
        "node_ip": req_str(args, "node_ip")?,
        "service_port": opt_u64(args, "service_port")
            .ok_or_else(|| anyhow::anyhow!("缺少参数: service_port"))?,
        "local_port": opt_u64(args, "local_port").unwrap_or(0),
    }))
}

fn h_forward_service(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let params = forward_service_params_from_args(&args)?;
        call(&m, "k8s-forward", "forward_service", params).await
    })
}

/// `wt_remove_forward_rule`：MCP 侧 `rule_id` → 插件侧 `id`
fn h_remove_forward_rule(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let id = req_str(&args, "rule_id")?;
        call(
            &m,
            "k8s-forward",
            "remove_forward_rule",
            json!({ "id": id }),
        )
        .await
    })
}

// ═══ P1 — ssh-session / sql-console / redis-client（10 个）══════════════════

/// `wt_ssh_exec`：open_shell（幂等复用）→ run_shell_cmd；回传 `result`
/// （output/exit_code/cwd/timed_out）。同连接跨命令保留 cwd/env。
fn h_ssh_exec(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let connection_id = req_str(&args, "connection_id")?;
        let command = req_str(&args, "command")?;
        let timeout_ms = opt_u64(&args, "timeout_ms")
            .unwrap_or(SSH_EXEC_TIMEOUT_MS)
            .clamp(1, SSH_EXEC_TIMEOUT_MS);

        let opened = call(
            &m,
            "ssh-session",
            "open_shell",
            json!({ "connection_id": connection_id }),
        )
        .await?;
        let session_id = opened
            .get("session_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("ssh-session.open_shell 未返回 session_id"))?
            .to_string();

        let run = call(
            &m,
            "ssh-session",
            "run_shell_cmd",
            json!({ "session_id": session_id, "command": command, "timeout_ms": timeout_ms }),
        )
        .await?;
        Ok(run.get("result").cloned().unwrap_or(run))
    })
}

pt0!(h_ssh_list_connections, "ssh-session", "list_connections");
pt0!(h_sql_list_connections, "sql-console", "list_connections");
pt0!(h_redis_list_connections, "redis-client", "list_connections");
pt!(h_redis_scan, "redis-client", "scan_keys");
pt!(h_redis_key_info, "redis-client", "get_key_info");
pt!(h_redis_search, "redis-client", "search_value");

/// `wt_sql_query`：timeout_ms clamp 到宿主 30s 上限；插件自身强制只读白名单。
fn sql_query_params_from_args(args: &Value) -> anyhow::Result<Value> {
    let mut params = json!({
        "connection_id": req_str(args, "connection_id")?,
        "sql": req_str(args, "sql")?,
    });
    if let Some(rows_limit) = opt_u64(args, "rows_limit") {
        params["rows_limit"] = json!(rows_limit);
    }
    if let Some(timeout_ms) = opt_u64(args, "timeout_ms") {
        params["timeout_ms"] = json!(timeout_ms.clamp(1, HOST_CALL_TIMEOUT_MS));
    }
    Ok(params)
}

fn h_sql_query(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let params = sql_query_params_from_args(&args)?;
        let res = call(&m, "sql-console", "run_query", params).await?;
        Ok(res.get("result").cloned().unwrap_or(res))
    })
}

/// `wt_redis_connect`：只透传 `{id}`（密码由插件从存储还原，AI 零凭据）
fn h_redis_connect(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let id = req_str(&args, "id")?;
        call(&m, "redis-client", "connect", json!({ "id": id })).await
    })
}

/// `wt_redis_get`：get_key_info 取 type → 分派 get_string/get_hash/get_list/
/// get_set/get_zset，回 `{key, type, value}`；type 未知 → 直接返回 key_info
fn h_redis_get(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let key = req_str(&args, "key")?;
        let info = call(&m, "redis-client", "get_key_info", json!({ "key": key })).await?;
        let key_type = info
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let method = match key_type.as_str() {
            "string" => "get_string",
            "hash" => "get_hash",
            "list" => "get_list",
            "set" => "get_set",
            "zset" => "get_zset",
            _ => return Ok(info),
        };
        let value = call(&m, "redis-client", method, json!({ "key": key })).await?;
        Ok(json!({ "key": key, "type": key_type, "value": value }))
    })
}

// ═══ P2 — http-client / db-doc / object-storage（9 个）══════════════════════

/// `wt_http_request`：timeout_ms clamp 到宿主 30s 上限；回传 `response`
fn http_request_params_from_args(args: &Value) -> anyhow::Result<Value> {
    let mut params = json!({
        "method": req_str(args, "method")?,
        "url": req_str(args, "url")?,
    });
    for field in ["headers", "body", "auth"] {
        if let Some(v) = args.get(field).filter(|v| !v.is_null()) {
            params[field] = v.clone();
        }
    }
    if let Some(timeout_ms) = opt_u64(args, "timeout_ms") {
        params["timeout_ms"] = json!(timeout_ms.clamp(1, HOST_CALL_TIMEOUT_MS));
    }
    Ok(params)
}

fn h_http_request(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let params = http_request_params_from_args(&args)?;
        let res = call(&m, "http-client", "send_request", params).await?;
        Ok(res.get("response").cloned().unwrap_or(res))
    })
}

/// db-doc `list_connections` 原样回明文密码 → MCP 层剥离（置 null）
fn redact_dbdoc_passwords(mut v: Value) -> Value {
    if let Some(list) = v.as_array_mut() {
        for conn in list.iter_mut() {
            if let Some(obj) = conn.as_object_mut() {
                obj.insert("password".to_string(), Value::Null);
            }
        }
    }
    v
}

fn h_dbdoc_list_connections(m: Arc<PluginManager>, _args: Value) -> ToolFuture {
    Box::pin(async move {
        let res = call(&m, "db-doc", "list_connections", json!({})).await?;
        Ok(redact_dbdoc_passwords(res))
    })
}

pt!(h_dbdoc_list_tables, "db-doc", "list_tables");
pt!(h_dbdoc_table_info, "db-doc", "get_table_info");

/// `wt_dbdoc_export`：ExportConfig 的 `format` 是 serde 必填字段 → 缺省补 "markdown"
fn dbdoc_export_params_from_args(args: &Value) -> anyhow::Result<Value> {
    Ok(json!({
        "connection_id": req_str(args, "connection_id")?,
        "connection_name": "",
        "tables": args.get("tables").cloned().ok_or_else(|| anyhow::anyhow!("缺少参数: tables"))?,
        "output_dir": req_str(args, "output_dir")?,
        "format": args
            .get("format")
            .and_then(|v| v.as_str())
            .unwrap_or("markdown"),
    }))
}

fn h_dbdoc_export(m: Arc<PluginManager>, args: Value) -> ToolFuture {
    Box::pin(async move {
        let params = dbdoc_export_params_from_args(&args)?;
        call(&m, "db-doc", "export_docs", params).await
    })
}

pt0!(h_oss_list_connections, "object-storage", "list_connections");
pt!(h_oss_list_buckets, "object-storage", "list_buckets");
pt!(h_oss_list_objects, "object-storage", "list_objects");
pt!(h_oss_download, "object-storage", "download_object");

// ═══ P3 — hrms-kit（3 个）═════════════════════════════════════════════════

pt!(h_hrms_contract_gate, "hrms-kit", "contract_gate");
pt!(h_hrms_contract_scaffold, "hrms-kit", "contract_scaffold");
pt!(h_hrms_junit_run, "hrms-kit", "junit_run");

// ═══ 注册表 ══════════════════════════════════════════════════════════════════

/// 工具注册表（P0 → P1 → P2 顺序）
pub fn registry() -> Vec<ToolSpec> {
    vec![
        // ── P0 k8s-forward ──
        ToolSpec {
            name: "wt_kuboard_status",
            description: "查询 Kuboard 登录状态（logged_in/url/username）。集群查询与 forward_service 的前置。",
            input_schema: schema(json!({}), &[]),
            handler: h_kuboard_status,
        },
        ToolSpec {
            name: "wt_kuboard_login",
            description: "登录 Kuboard。默认 use_saved=true 使用 GUI 存储的凭据（密码不进入对话上下文）；也可显式传 url/username/password。成功后才能查询集群数据。",
            input_schema: schema(
                json!({
                    "use_saved": t_bool("默认 true：用 GUI 存储凭据登录（优先）"),
                    "url": t_str("Kuboard 地址（显式模式必填）"),
                    "username": t_str("用户名（显式模式必填）"),
                    "password": t_str("密码（显式模式必填；仅本次登录用，登录成功后加密存储）"),
                }),
                &[],
            ),
            handler: h_kuboard_login,
        },
        ToolSpec {
            name: "wt_kuboard_mfa",
            description: "Kuboard MFA 二次验证（登录返回 mfa_required=true 时调用）。",
            input_schema: schema(json!({ "passcode": t_str("MFA 动态口令") }), &["passcode"]),
            handler: h_kuboard_mfa,
        },
        ToolSpec {
            name: "wt_list_clusters",
            description: "列出 Kuboard 管理的全部 K8s 集群。",
            input_schema: schema(json!({}), &[]),
            handler: h_list_clusters,
        },
        ToolSpec {
            name: "wt_list_namespaces",
            description: "列出指定集群的命名空间。",
            input_schema: schema(json!({ "cluster": t_str("集群名（wt_list_clusters 返回值）") }), &["cluster"]),
            handler: h_list_namespaces,
        },
        ToolSpec {
            name: "wt_list_services",
            description: "列出指定集群命名空间的 Service（name/cluster_ip/ports[].port/node_port）。forward_service 的前置查询。",
            input_schema: schema(
                json!({
                    "cluster": t_str("集群名"),
                    "namespace": t_str("命名空间"),
                }),
                &["cluster", "namespace"],
            ),
            handler: h_list_services,
        },
        ToolSpec {
            name: "wt_list_nodes",
            description: "列出指定集群的节点（Node IP，用作 forward_service 的 node_ip）。",
            input_schema: schema(json!({ "cluster": t_str("集群名") }), &["cluster"]),
            handler: h_list_nodes,
        },
        ToolSpec {
            name: "wt_list_ssh_connections",
            description: "列出 k8s-forward 的 SSH 连接配置与连接状态（connection_id/connected/host/port）。",
            input_schema: schema(json!({}), &[]),
            handler: h_list_ssh_connections,
        },
        ToolSpec {
            name: "wt_add_ssh_connection",
            description: "新增 SSH 连接配置（密码经此参数传入并加密存储，仅首次配置用；后续 connect 自动从存储解密）。",
            input_schema: schema(
                json!({
                    "name": t_str("连接显示名"),
                    "host": t_str("主机地址"),
                    "username": t_str("用户名"),
                    "password": t_str("密码（加密存储）"),
                    "port": t_int("SSH 端口，默认 22"),
                }),
                &["name", "host", "username", "password"],
            ),
            handler: h_add_ssh_connection,
        },
        ToolSpec {
            name: "wt_ssh_connect",
            description: "连接指定 SSH（连接后自动恢复该连接已保存的转发规则）。",
            input_schema: schema(json!({ "connection_id": t_str("连接 ID（wt_list_ssh_connections 返回）") }), &["connection_id"]),
            handler: h_ssh_connect,
        },
        ToolSpec {
            name: "wt_ssh_disconnect",
            description: "断开指定 SSH 连接（其全部转发隧道随之关闭）。",
            input_schema: schema(json!({ "connection_id": t_str("连接 ID") }), &["connection_id"]),
            handler: h_ssh_disconnect,
        },
        ToolSpec {
            name: "wt_forward",
            description: "建立 SSH 端口转发隧道：remote_host:remote_port → 127.0.0.1:local_port。local_port 缺省/0 = 自动分配；返回 rule.local_port 即本地服务应连接的端口。",
            input_schema: schema(
                json!({
                    "connection_id": t_str("SSH 连接 ID"),
                    "remote_host": t_str("远端目标主机（从 SSH 服务器可达）"),
                    "remote_port": t_int("远端目标端口"),
                    "local_port": t_int("本地监听端口，0=自动分配"),
                    "name": t_str("规则名，缺省 mcp-<remote_host>-<remote_port>"),
                }),
                &["connection_id", "remote_host", "remote_port"],
            ),
            handler: h_forward,
        },
        ToolSpec {
            name: "wt_forward_service",
            description: "把 K8s Service（NodePort 模式）经 SSH 转发到本地（kube-proxy 自动路由到存活 Pod）。service_port 取 wt_list_services 返回的 ports[].port；返回 local_port 供本地服务连接。",
            input_schema: schema(
                json!({
                    "connection_id": t_str("SSH 连接 ID"),
                    "cluster": t_str("集群名"),
                    "namespace": t_str("命名空间"),
                    "service_name": t_str("Service 名"),
                    "node_ip": t_str("节点 IP（wt_list_nodes 返回）"),
                    "service_port": t_int("Service 端口（ports[].port）"),
                    "local_port": t_int("本地监听端口，0=自动分配"),
                }),
                &["connection_id", "cluster", "namespace", "service_name", "node_ip", "service_port"],
            ),
            handler: h_forward_service,
        },
        ToolSpec {
            name: "wt_list_forwards",
            description: "列出当前活跃的转发隧道（local_port → remote_host:remote_port）。",
            input_schema: schema(json!({}), &[]),
            handler: h_list_forwards,
        },
        ToolSpec {
            name: "wt_list_forward_rules",
            description: "列出持久化的转发规则（含未激活的）。",
            input_schema: schema(json!({}), &[]),
            handler: h_list_forward_rules,
        },
        ToolSpec {
            name: "wt_stop_forward",
            description: "停止指定转发隧道并删除其规则（按 rule_id，取 wt_list_forwards/wt_list_forward_rules）。",
            input_schema: schema(json!({ "rule_id": t_str("转发规则 ID") }), &["rule_id"]),
            handler: h_stop_forward,
        },
        ToolSpec {
            name: "wt_remove_forward_rule",
            description: "删除持久化转发规则并停止对应隧道（按 rule_id）。",
            input_schema: schema(json!({ "rule_id": t_str("转发规则 ID") }), &["rule_id"]),
            handler: h_remove_forward_rule,
        },
        ToolSpec {
            name: "wt_proxy_start",
            description: "启动本地 HTTP 反向代理（K8s 转发规则自动注册域名映射；默认端口 8080）。",
            input_schema: schema(json!({ "port": t_int("代理监听端口，默认 8080") }), &[]),
            handler: h_proxy_start,
        },
        ToolSpec {
            name: "wt_proxy_stop",
            description: "停止本地 HTTP 代理。",
            input_schema: schema(json!({}), &[]),
            handler: h_proxy_stop,
        },
        ToolSpec {
            name: "wt_proxy_status",
            description: "查询 HTTP 代理状态（running/port/mapping_count）。",
            input_schema: schema(json!({}), &[]),
            handler: h_proxy_status,
        },
        ToolSpec {
            name: "wt_list_proxy_mappings",
            description: "列出代理域名映射（domain → 127.0.0.1:port）。",
            input_schema: schema(json!({}), &[]),
            handler: h_list_proxy_mappings,
        },
        ToolSpec {
            name: "wt_update_proxy_mapping",
            description: "修改 K8s 转发规则的代理域名映射。",
            input_schema: schema(
                json!({ "rule_id": t_str("K8s 转发规则 ID"), "domain": t_str("新域名") }),
                &["rule_id", "domain"],
            ),
            handler: h_update_proxy_mapping,
        },
        // ── P1 ssh-session / sql-console / redis-client ──
        ToolSpec {
            name: "wt_ssh_exec",
            description: "在 SSH 持久会话中执行命令（同连接跨命令保留 cwd/env）。超时后命令可能仍在远端运行。返回 output/exit_code/cwd/timed_out。",
            input_schema: schema(
                json!({
                    "connection_id": t_str("ssh-session 连接 ID（wt_ssh_list_connections 返回）"),
                    "command": t_str("要执行的命令（勿以 \\ 结尾）"),
                    "timeout_ms": t_int("超时毫秒数，1..25000，默认 25000"),
                }),
                &["connection_id", "command"],
            ),
            handler: h_ssh_exec,
        },
        ToolSpec {
            name: "wt_ssh_list_connections",
            description: "列出 ssh-session 的 SSH 连接配置（已脱敏，secret 为空串）。wt_ssh_exec 的前置。",
            input_schema: schema(json!({}), &[]),
            handler: h_ssh_list_connections,
        },
        ToolSpec {
            name: "wt_sql_list_connections",
            description: "列出 SQL 控制台已存数据库连接（恒脱敏无密码）。wt_sql_query 的前置。",
            input_schema: schema(json!({}), &[]),
            handler: h_sql_list_connections,
        },
        ToolSpec {
            name: "wt_sql_query",
            description: "只读 SQL 查询（MySQL/PostgreSQL；SELECT/SHOW/DESC/EXPLAIN/WITH 白名单 + 服务端 READ ONLY 事务双保险）。用 rows_limit 控制返回行数（插件上限 2000）。",
            input_schema: schema(
                json!({
                    "connection_id": t_str("连接 ID（wt_sql_list_connections 返回）"),
                    "sql": t_str("只读 SQL 语句"),
                    "rows_limit": t_int("返回行数上限，默认 500，插件上限 2000"),
                    "timeout_ms": t_int("超时毫秒数，1..30000（宿主单调用上限）"),
                }),
                &["connection_id", "sql"],
            ),
            handler: h_sql_query,
        },
        ToolSpec {
            name: "wt_redis_list_connections",
            description: "列出 Redis 已存连接配置（不含密码）。wt_redis_connect 的前置。",
            input_schema: schema(json!({}), &[]),
            handler: h_redis_list_connections,
        },
        ToolSpec {
            name: "wt_redis_connect",
            description: "连接指定 id 的 Redis（密码自动从存储还原，AI 零凭据）。全部读操作的前置。",
            input_schema: schema(json!({ "id": t_str("连接 ID（wt_redis_list_connections 返回）") }), &["id"]),
            handler: h_redis_connect,
        },
        ToolSpec {
            name: "wt_redis_scan",
            description: "SCAN 扫描 Redis 键（pattern 通配符、cursor 游标翻页、count 批量，默认 pattern=\"*\" cursor=0 count=50）。",
            input_schema: schema(
                json!({
                    "pattern": t_str("匹配模式，默认 \"*\""),
                    "cursor": t_int("游标，首次 0，用返回值里的 cursor 续扫"),
                    "count": t_int("单次扫描键数，默认 50"),
                }),
                &[],
            ),
            handler: h_redis_scan,
        },
        ToolSpec {
            name: "wt_redis_key_info",
            description: "查询 Redis 键的类型/TTL/长度。",
            input_schema: schema(json!({ "key": t_str("键名") }), &["key"]),
            handler: h_redis_key_info,
        },
        ToolSpec {
            name: "wt_redis_get",
            description: "读取 Redis 键值（按 get_key_info 返回的 type 自动分派 string/hash/list/set/zset 读取）。",
            input_schema: schema(json!({ "key": t_str("键名") }), &["key"]),
            handler: h_redis_get,
        },
        ToolSpec {
            name: "wt_redis_search",
            description: "在指定键的值内搜索内容。",
            input_schema: schema(
                json!({
                    "key": t_str("键名"),
                    "key_type": t_str("键类型（string/hash/list/set/zset）"),
                    "query": t_str("搜索关键词"),
                }),
                &["key", "key_type", "query"],
            ),
            handler: h_redis_search,
        },
        // ── P2 http-client / db-doc / object-storage ──
        ToolSpec {
            name: "wt_http_request",
            description: "发送 HTTP 请求（自定义头/Basic/Bearer 鉴权；可打 http://127.0.0.1:<隧道端口> 验证转发链路）。返回 response（status/headers/body/duration_ms）。",
            input_schema: schema(
                json!({
                    "method": t_str("HTTP 方法（GET/POST/...）"),
                    "url": t_str("请求 URL（仅 http/https）"),
                    "headers": json!({
                        "type": "array",
                        "description": "自定义请求头",
                        "items": {
                            "type": "object",
                            "properties": { "key": { "type": "string" }, "value": { "type": "string" } },
                            "required": ["key", "value"]
                        }
                    }),
                    "body": t_str("请求体"),
                    "auth": json!({
                        "type": "object",
                        "description": "鉴权助手：{\"type\":\"basic\",\"username\":...,\"password\":...} 或 {\"type\":\"bearer\",\"token\":...}"
                    }),
                    "timeout_ms": t_int("超时毫秒数，1..30000（宿主单调用上限）"),
                }),
                &["method", "url"],
            ),
            handler: h_http_request,
        },
        ToolSpec {
            name: "wt_dbdoc_list_connections",
            description: "列出 db-doc 已存数据库连接（password 一律置 null，不进上下文）。wt_dbdoc_list_tables 的前置。",
            input_schema: schema(json!({}), &[]),
            handler: h_dbdoc_list_connections,
        },
        ToolSpec {
            name: "wt_dbdoc_list_tables",
            description: "列出指定连接数据库的全部表。",
            input_schema: schema(json!({ "connection_id": t_str("连接 ID") }), &["connection_id"]),
            handler: h_dbdoc_list_tables,
        },
        ToolSpec {
            name: "wt_dbdoc_table_info",
            description: "查询表结构详情（列/索引/注释），AI 读数据库 schema 用。",
            input_schema: schema(
                json!({ "connection_id": t_str("连接 ID"), "table_name": t_str("表名") }),
                &["connection_id", "table_name"],
            ),
            handler: h_dbdoc_table_info,
        },
        ToolSpec {
            name: "wt_dbdoc_export",
            description: "导出数据库文档到本地目录（markdown/html；文件名固定 数据库文档_YYYYMMDD.{md|html}，同日覆盖）。回传 {success, files, count}。",
            input_schema: schema(
                json!({
                    "connection_id": t_str("连接 ID"),
                    "tables": json!({
                        "type": "array", "items": { "type": "string" },
                        "description": "要导出的表名列表"
                    }),
                    "output_dir": t_str("输出目录的绝对路径"),
                    "format": json!({ "type": "string", "enum": ["markdown", "html"], "description": "导出格式，默认 markdown" }),
                }),
                &["connection_id", "tables", "output_dir"],
            ),
            handler: h_dbdoc_export,
        },
        ToolSpec {
            name: "wt_oss_list_connections",
            description: "列出对象存储已存连接（已脱敏无 AK/SK）。对象操作的前置。",
            input_schema: schema(json!({}), &[]),
            handler: h_oss_list_connections,
        },
        ToolSpec {
            name: "wt_oss_list_buckets",
            description: "列出指定连接的全部存储桶。",
            input_schema: schema(json!({ "connection_id": t_str("连接 ID") }), &["connection_id"]),
            handler: h_oss_list_buckets,
        },
        ToolSpec {
            name: "wt_oss_list_objects",
            description: "列出桶内对象（prefix 前缀/delimiter 分组/max_keys 上限）。无翻页 token；truncated=true 表示结果被截断，需要更窄的 prefix。",
            input_schema: schema(
                json!({
                    "connection_id": t_str("连接 ID"),
                    "bucket": t_str("桶名"),
                    "prefix": t_str("对象键前缀"),
                    "delimiter": t_str("分组分隔符（通常 \"/\"，返回 prefixes 模拟目录）"),
                    "max_keys": t_int("单次返回上限"),
                }),
                &["connection_id", "bucket"],
            ),
            handler: h_oss_list_objects,
        },
        ToolSpec {
            name: "wt_oss_download",
            description: "下载对象到本地文件路径（整对象读入内存，避免大文件）。只读操作。",
            input_schema: schema(
                json!({
                    "connection_id": t_str("连接 ID"),
                    "bucket": t_str("桶名"),
                    "key": t_str("对象键"),
                    "file_path": t_str("本地保存路径（绝对路径）"),
                }),
                &["connection_id", "bucket", "key", "file_path"],
            ),
            handler: h_oss_download,
        },
        // ── P3 hrms-kit ──
        ToolSpec {
            name: "wt_hrms_contract_gate",
            description: "hrms 契约一致性门禁（只读）：契约 docx/md ↔ 代码（Api 路由/DTO 字段/必传/正则/嵌套类/错误码）↔ DDL/PO 实体三方检查。返回紧凑 JSON：{ok, fail:[{contract,item,detail}], warn:[...], pass_count, contracts, ddl_tables}；ok=false 表示有漂移。",
            input_schema: schema(
                json!({
                    "contracts": json!({
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "契约 docx/md 文件路径或目录（目录自动展开 *.docx/*.md）"
                    }),
                    "ddl": t_str("可选：迭代 DDL .sql 文件或目录"),
                    "repo": t_str("可选：hrms-game-center 仓库根（默认取插件配置）"),
                    "module": t_str("可选：契约 profile 模块名，默认 hrms-game-center"),
                }),
                &["contracts"],
            ),
            handler: h_hrms_contract_gate,
        },
        ToolSpec {
            name: "wt_hrms_contract_scaffold",
            description: "hrms 契约 → 骨架代码（新增 DTO / 追加 Api 接口方法 + Controller + Service 方法；复用优先按字段集匹配既有类）。默认 dry-run 只出计划；apply=true 才写仓库（先 dry-run 确认 new_files/appends/reused 再 apply）。返回紧凑 JSON：{ok, mode, written, contracts:[{title,methods,new_files,reused,appends,codes,todos}]}。",
            input_schema: schema(
                json!({
                    "contracts": json!({
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "契约 docx/md 文件路径或目录（目录自动展开 *.docx/*.md）"
                    }),
                    "apply": t_bool("默认 false（dry-run 只出计划）；true 写入仓库"),
                    "out": t_str("可选：输出到目录（镜像相对路径，不碰仓库）"),
                    "names": json!({
                        "type": "object",
                        "description": "可选：按方法名覆盖类名，如 {\"startGame\":{\"in\":\"OfflineRoundStartIn\",\"out\":\"OfflineRoundStartOut\",\"domain\":\"ConnectOfflineGame\"}}"
                    }),
                    "module": t_str("可选：契约 profile 模块名，默认 hrms-game-center"),
                    "repo": t_str("可选：hrms-game-center 仓库根（默认取插件配置）"),
                }),
                &["contracts"],
            ),
            handler: h_hrms_contract_scaffold,
        },
        ToolSpec {
            name: "wt_hrms_junit_run",
            description: "hrms 纯单测 JUnit4 直跑（JUnitCore，绕过 surefire skip 与 test-classes 污染，编译到临时影子目录）。返回紧凑 JSON：{ok, summary, tests_run, failures:[{test,trace}], log_tail}。首次运行需 mvn 编译可能超时（宿主 30s 上限），返回结构化超时错误可重试。",
            input_schema: schema(
                json!({
                    "tests": json!({
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "测试类全名，或 .java 路径（可在仓库外）"
                    }),
                    "module": t_str("可选：模块名，默认 hrms-game-store"),
                    "repo": t_str("可选：hrms-game-center 仓库根"),
                    "jdk8": t_str("可选：JDK8 目录（mvn 用）"),
                }),
                &["tests"],
            ),
            handler: h_hrms_junit_run,
        },
    ]
}

static REGISTRY: LazyLock<Vec<ToolSpec>> = LazyLock::new(registry);

/// 按名查找工具
pub fn find_tool(name: &str) -> Option<&'static ToolSpec> {
    REGISTRY.iter().find(|t| t.name == name)
}

/// tools/list 响应里的工具数组（MCP Tool JSON 形状）
pub fn tool_list() -> Value {
    Value::Array(
        REGISTRY
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": t.input_schema,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_44_unique_names() {
        let reg = registry();
        assert_eq!(reg.len(), 44);
        let mut names: Vec<&str> = reg.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 44, "工具名必须唯一");
    }

    #[test]
    fn find_tool_resolves_known_and_rejects_unknown() {
        assert!(find_tool("wt_forward").is_some());
        assert!(find_tool("wt_kuboard_login").is_some());
        assert!(find_tool("wt_oss_download").is_some());
        assert!(find_tool("wt_hrms_contract_gate").is_some());
        assert!(find_tool("wt_hrms_contract_scaffold").is_some());
        assert!(find_tool("wt_hrms_junit_run").is_some());
        assert!(find_tool("wt_nonexistent").is_none());
    }

    #[test]
    fn forward_rule_defaults_to_auto_port_and_generated_name() {
        let rule = forward_rule_from_args(&json!({
            "connection_id": "cid", "remote_host": "10.0.0.5", "remote_port": 6379
        }))
        .unwrap();
        assert_eq!(rule["id"], "");
        assert_eq!(rule["name"], "mcp-10.0.0.5-6379");
        assert_eq!(rule["local_host"], "127.0.0.1");
        assert_eq!(rule["local_port"], 0);
        assert_eq!(rule["rule_type"], "Manual");
        assert_eq!(rule["ssh_connection_id"], "cid");
        // 显式 local_port/name 透传
        let rule = forward_rule_from_args(&json!({
            "connection_id": "cid", "remote_host": "h", "remote_port": 1,
            "local_port": 16379, "name": "my-tunnel"
        }))
        .unwrap();
        assert_eq!(rule["local_port"], 16379);
        assert_eq!(rule["name"], "my-tunnel");
        // 必填缺失报错
        assert!(forward_rule_from_args(&json!({ "connection_id": "cid" })).is_err());
    }

    #[test]
    fn forward_service_maps_connection_id_to_ssh_connection_id() {
        let params = forward_service_params_from_args(&json!({
            "connection_id": "cid", "cluster": "c1", "namespace": "ns",
            "service_name": "svc", "node_ip": "10.1.1.1", "service_port": 80
        }))
        .unwrap();
        assert_eq!(params["ssh_connection_id"], "cid");
        assert_eq!(params["local_port"], 0);
        assert!(params.get("connection_id").is_none());
        // service_port 缺失报错（插件按端口精确匹配，缺省必然失败）
        assert!(forward_service_params_from_args(&json!({
            "connection_id": "c", "cluster": "c", "namespace": "n",
            "service_name": "s", "node_ip": "i"
        }))
        .is_err());
    }

    #[test]
    fn sql_query_clamps_timeout_to_host_limit() {
        let params = sql_query_params_from_args(&json!({
            "connection_id": "cid", "sql": "SELECT 1", "timeout_ms": 300_000
        }))
        .unwrap();
        assert_eq!(params["timeout_ms"], HOST_CALL_TIMEOUT_MS);
        let params = sql_query_params_from_args(&json!({
            "connection_id": "cid", "sql": "SELECT 1", "timeout_ms": 0
        }))
        .unwrap();
        assert_eq!(params["timeout_ms"], 1);
        // 缺省不注入 timeout，交给插件默认
        let params =
            sql_query_params_from_args(&json!({ "connection_id": "c", "sql": "SELECT 1" }))
                .unwrap();
        assert!(params.get("timeout_ms").is_none());
        assert!(sql_query_params_from_args(&json!({ "sql": "SELECT 1" })).is_err());
    }

    #[test]
    fn http_request_clamps_timeout_and_passes_auth() {
        let params = http_request_params_from_args(&json!({
            "method": "get", "url": "http://127.0.0.1:16379/x",
            "timeout_ms": 300_000,
            "auth": { "type": "bearer", "token": "t" },
            "headers": [{ "key": "X-A", "value": "b" }]
        }))
        .unwrap();
        assert_eq!(params["timeout_ms"], HOST_CALL_TIMEOUT_MS);
        assert_eq!(params["method"], "get");
        assert_eq!(params["auth"]["type"], "bearer");
        assert_eq!(params["headers"][0]["key"], "X-A");
        // null 可选字段不注入
        let params = http_request_params_from_args(&json!({
            "method": "GET", "url": "http://x", "body": Value::Null
        }))
        .unwrap();
        assert!(params.get("body").is_none());
    }

    #[test]
    fn dbdoc_export_defaults_format_to_markdown() {
        let params = dbdoc_export_params_from_args(&json!({
            "connection_id": "cid", "tables": ["t1"], "output_dir": "D:/tmp"
        }))
        .unwrap();
        assert_eq!(params["format"], "markdown");
        assert_eq!(params["connection_name"], "");
        assert_eq!(params["tables"][0], "t1");
        let params = dbdoc_export_params_from_args(&json!({
            "connection_id": "cid", "tables": [], "output_dir": "D:/tmp", "format": "html"
        }))
        .unwrap();
        assert_eq!(params["format"], "html");
    }

    #[test]
    fn dbdoc_passwords_are_nulled() {
        let v = json!([
            { "id": "a", "name": "prod", "password": "secret1" },
            { "id": "b", "name": "dev" }
        ]);
        let redacted = redact_dbdoc_passwords(v);
        assert_eq!(redacted[0]["password"], Value::Null);
        assert_eq!(redacted[0]["name"], "prod");
        assert_eq!(redacted[1]["password"], Value::Null);
        // 非数组原样返回
        let v = json!({ "password": "x" });
        assert_eq!(redact_dbdoc_passwords(v)["password"], "x");
    }
}
