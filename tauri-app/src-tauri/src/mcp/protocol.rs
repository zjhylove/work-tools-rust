//! # MCP 协议层（JSON-RPC 2.0 over stdio）
//!
//! 只实现 MCP 必需方法：`initialize` / `tools/list` / `tools/call` / `ping`；
//! `notifications/*` 无 id → 不回包；未知方法 → `-32601`；坏 JSON → `-32700`。
//! 未注册工具名 → `-32602`。
//!
//! id 类型（数字/字符串）原样回显。

use serde_json::{json, Value};
use std::sync::Arc;

use super::tools;
use crate::plugin_manager::PluginManager;

// JSON-RPC 2.0 预定义错误码（单测按原始数值断言，钉住线上契约）
const PARSE_ERROR: i64 = -32700;
const METHOD_NOT_FOUND: i64 = -32601;
/// MCP 规定未知工具名 / 缺参同样用 Invalid params
const INVALID_PARAMS: i64 = -32602;
/// 客户端未带 protocolVersion 时的回退：MCP 首个正式版，所有客户端都认；
/// 正常客户端都会带版本，服务端原样回显，本值仅兜底不合规请求
const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

/// 处理一行请求；`None` = 通知（无 id），不回包
pub async fn handle_message(manager: &Arc<PluginManager>, line: &str) -> Option<String> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => return Some(error_response(Value::Null, PARSE_ERROR, "Parse error")),
    };
    // 无 id 字段 = 通知 → 永不回包（notifications/initialized 等）
    let id = msg.get("id").cloned()?;
    let method = msg
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    let params = msg.get("params").cloned().unwrap_or(json!({}));

    match method.as_str() {
        "initialize" => Some(result_response(id, initialize_result(&params))),
        "ping" => Some(result_response(id, json!({}))),
        "tools/list" => Some(result_response(id, json!({ "tools": tools::tool_list() }))),
        "tools/call" => Some(handle_tools_call(manager, id, params).await),
        _ => Some(error_response(id, METHOD_NOT_FOUND, "Method not found")),
    }
}

/// `tools/call` 分发：查注册表 → 命中执行 handler，结果包成 MCP content 文本
async fn handle_tools_call(manager: &Arc<PluginManager>, id: Value, params: Value) -> String {
    let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
        return error_response(id, INVALID_PARAMS, "缺少工具名 (name)");
    };
    let Some(spec) = tools::find_tool(name) else {
        return error_response(id, INVALID_PARAMS, &format!("Unknown tool: {name}"));
    };
    let arguments = params.get("arguments").cloned().unwrap_or(json!({}));

    match (spec.handler)(manager.clone(), arguments).await {
        Ok(value) => {
            let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
            result_response(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                }),
            )
        }
        Err(e) => result_response(
            id,
            json!({
                "content": [{ "type": "text", "text": e.to_string() }],
                "isError": true
            }),
        ),
    }
}

/// initialize 结果：回显客户端协议版本（缺失用 "2024-11-05"）
fn initialize_result(params: &Value) -> Value {
    let version = params
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .unwrap_or(DEFAULT_PROTOCOL_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "work-tools-mcp", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "Work Tools 桌面工具箱 MCP：K8s/SSH 端口转发、SQL/Redis 只读查询、HTTP 调试、对象存储只读、hrms 契约门禁、骨架生成与单测直跑。转发返回 local_port 后本地服务连 127.0.0.1:local_port。"
    })
}

fn result_response(id: Value, result: Value) -> String {
    serde_json::to_string(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
        .expect("JSON-RPC 响应序列化不会失败")
}

fn error_response(id: Value, code: i64, message: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0", "id": id,
        "error": { "code": code, "message": message }
    }))
    .expect("JSON-RPC 错误序列化不会失败")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mgr() -> Arc<PluginManager> {
        // 仅测协议形状，不 init()（不触发插件加载）
        Arc::new(PluginManager::new().expect("PluginManager::new 失败"))
    }

    fn parse(resp: impl AsRef<str>) -> Value {
        serde_json::from_str(resp.as_ref()).expect("响应必须是合法 JSON")
    }

    #[tokio::test]
    async fn initialize_echoes_client_protocol_version() {
        let line = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
        let v = parse(handle_message(&mgr(), line).await.unwrap());
        assert_eq!(v["id"], 1);
        assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(v["result"]["capabilities"]["tools"]["listChanged"], false);
        assert_eq!(v["result"]["serverInfo"]["name"], "work-tools-mcp");
        assert!(!v["result"]["instructions"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn initialize_defaults_to_2024_11_05() {
        let line = r#"{"jsonrpc":"2.0","id":"abc","method":"initialize","params":{}}"#;
        let v = parse(handle_message(&mgr(), line).await.unwrap());
        assert_eq!(v["id"], "abc");
        assert_eq!(v["result"]["protocolVersion"], "2024-11-05");
    }

    #[tokio::test]
    async fn tools_list_has_44_tools_with_schema() {
        let line = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
        let v = parse(handle_message(&mgr(), line).await.unwrap());
        let list = v["result"]["tools"].as_array().expect("tools 必须是数组");
        assert_eq!(list.len(), 44, "工具总数必须为 44");
        assert!(list.iter().any(|t| t["name"] == "wt_forward"));
        assert!(list.iter().any(|t| t["name"] == "wt_sql_query"));
        assert!(list.iter().any(|t| t["name"] == "wt_oss_list_objects"));
        assert!(list.iter().any(|t| t["name"] == "wt_hrms_contract_gate"));
        assert!(list
            .iter()
            .any(|t| t["name"] == "wt_hrms_contract_scaffold"));
        assert!(list.iter().any(|t| t["name"] == "wt_hrms_junit_run"));
        for t in list {
            assert!(
                t["inputSchema"]["properties"].is_object(),
                "{} 缺少 inputSchema.properties",
                t["name"]
            );
            assert!(!t["description"].as_str().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn tools_call_unknown_tool_returns_32602() {
        let line = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"wt_nonexistent","arguments":{}}}"#;
        let v = parse(handle_message(&mgr(), line).await.unwrap());
        assert_eq!(v["id"], 3);
        assert_eq!(v["error"]["code"], -32602);
        assert!(v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("wt_nonexistent"));
    }

    #[tokio::test]
    async fn tools_call_missing_name_returns_32602() {
        let line = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{}}"#;
        let v = parse(handle_message(&mgr(), line).await.unwrap());
        assert_eq!(v["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn notification_without_id_gets_no_response() {
        assert!(handle_message(
            &mgr(),
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
        )
        .await
        .is_none());
        // 带未知方法名但无 id 仍是通知 → 不回包
        assert!(
            handle_message(&mgr(), r#"{"jsonrpc":"2.0","method":"whatever"}"#)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn parse_error_returns_32700_with_null_id() {
        let v = parse(handle_message(&mgr(), "not json at all").await.unwrap());
        assert_eq!(v["jsonrpc"], "2.0");
        assert!(v["id"].is_null());
        assert_eq!(v["error"]["code"], -32700);
    }

    #[tokio::test]
    async fn unknown_method_returns_32601() {
        let line = r#"{"jsonrpc":"2.0","id":9,"method":"resources/list"}"#;
        let v = parse(handle_message(&mgr(), line).await.unwrap());
        assert_eq!(v["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn ping_returns_empty_result() {
        let line = r#"{"jsonrpc":"2.0","id":10,"method":"ping"}"#;
        let v = parse(handle_message(&mgr(), line).await.unwrap());
        assert!(v["result"].as_object().unwrap().is_empty());
    }
}
