//! # SSH 会话插件
//!
//! 服务器命令执行（持久会话模式，非交互）：连接管理（凭据主密钥加密）、
//! shell 会话（cd/env 状态跨命令保留）、命令历史。
//! - 一条 shell 通道贯穿多条命令；无 PTY，交互式程序不可用
//! - 闲置 10 分钟自动回收；会话随插件重启销毁；无 PTY 下无法中断运行中命令
//!
//! 方法面（参数均为扁平形状）：
//! - `test_connection`：连接对象（明文凭据，不落盘）
//! - `save_connection` / `list_connections` / `delete_connection`：连接管理
//! - `open_shell`：`{ connection_id }` → `{ session_id, cwd }`（同连接幂等）
//! - `run_shell_cmd`：`{ session_id, command, timeout_ms? }` → 结果（含 cwd）+ 历史
//! - `close_shell`：`{ session_id }`；`list_shells`：活会话列表
//! - `list_history` / `delete_history` / `clear_history`：命令历史管理

use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use worktools_plugin_api::Plugin;

pub mod crypto;
pub mod ssh;
pub mod storage;

use storage::{AuthType, CommandHistoryEntry, SshConnection, SshStorage};

/// SSH 会话插件（纯同步执行，宿主 spawn_blocking 线程）
pub struct SshSessionPlugin {
    storage: SshStorage,
    shells: Mutex<HashMap<String, ShellHandle>>,
}

/// 持久 shell 会话句柄（连接元信息 + 活通道）
struct ShellHandle {
    connection_id: String,
    connection_name: String,
    host: String,
    username: String,
    opened_at: u64,
    last_used: std::time::Instant,
    sess: ssh::ShellSession,
}

/// 懒回收闲置超限的 shell 会话（drop 即断开 TCP，远端 shell 随之退出）
fn reap_shells(map: &mut HashMap<String, ShellHandle>) {
    map.retain(|_, h| h.last_used.elapsed().as_secs() < ssh::SHELL_IDLE_TTL_SECS);
}

impl SshSessionPlugin {
    pub fn new() -> Self {
        Self {
            storage: SshStorage::new(),
            shells: Mutex::new(HashMap::new()),
        }
    }

    /// 凭据类型 → 执行器认证配置
    fn auth_of(conn: &SshConnection, secret: &str) -> ssh::AuthConfig {
        match conn.auth_type {
            AuthType::Password => ssh::AuthConfig::Password {
                password: secret.to_string(),
            },
            AuthType::Key => ssh::AuthConfig::Key {
                key_path: conn.key_path.clone(),
                passphrase: secret.to_string(),
            },
        }
    }

    fn connect_params(&self, conn: &SshConnection, secret: &str) -> Result<ssh::ConnectParams> {
        Ok(ssh::ConnectParams {
            host: conn.host.clone(),
            port: conn.port,
            username: conn.username.clone(),
            auth: Self::auth_of(conn, secret),
        })
    }

    /// 连通性测试：表单明文凭据，不落盘；执行 `echo ok` 即为成功
    fn handle_test_connection(&self, params: Value) -> Result<Value> {
        let conn: SshConnection =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        let secret = conn.secret.clone();
        let p = self.connect_params(&conn, &secret)?;
        let message = ssh::test_connection(&p, std::time::Duration::from_secs(10))
            .map_err(|e| anyhow::anyhow!(redact(&e.to_string(), &secret)))?;
        tracing::info!(name = %conn.name, host = %conn.host, "SSH 连接测试成功");
        Ok(json!({ "ok": true, "message": message }))
    }

    fn handle_save_connection(&self, params: Value) -> Result<Value> {
        let mut conn: SshConnection =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        if conn.id.is_empty() {
            conn.id = storage::new_entry_id();
            conn.created_at = storage::now_secs();
        }
        if conn.secret.is_empty() {
            // 编辑场景：凭据留空 = 保留原密文
            if let Some(existing) = self
                .storage
                .list_connections()?
                .into_iter()
                .find(|c| c.id == conn.id)
            {
                conn.secret = existing.secret;
            }
        } else {
            conn.secret = crypto::encrypt(&conn.secret)?;
        }
        let saved = self.storage.save_connection(conn)?;
        tracing::info!(name = %saved.name, host = %saved.host, "保存 SSH 连接");
        Ok(serde_json::to_value(saved.masked())?)
    }

    fn handle_list_connections(&self) -> Result<Value> {
        let list: Vec<SshConnection> = self
            .storage
            .list_connections()?
            .into_iter()
            .map(SshConnection::masked)
            .collect();
        Ok(serde_json::to_value(list)?)
    }

    fn handle_delete_connection(&self, params: Value) -> Result<Value> {
        let id = params
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;
        let removed = self.storage.delete_connection(id)?;
        // 同时关闭该连接的持久会话（连接已不存在，会话失效）
        {
            let mut map = self.shells.lock().unwrap();
            let dead: Vec<String> = map
                .iter()
                .filter(|(_, h)| h.connection_id == id)
                .map(|(k, _)| k.clone())
                .collect();
            for k in dead {
                if let Some(h) = map.remove(&k) {
                    h.sess.close();
                }
            }
        }
        tracing::info!(%id, "删除 SSH 连接");
        Ok(json!({ "removed": removed }))
    }

    fn handle_list_history(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.storage.list_history()?)?)
    }

    fn handle_delete_history(&self, params: Value) -> Result<Value> {
        let id = params
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;
        Ok(serde_json::to_value(self.storage.delete_history(id)?)?)
    }

    fn handle_clear_history(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.storage.clear_history()?)?)
    }

    // ── 持久会话（shell 模式） ──

    /// 打开持久会话：选定连接 → 建立已认证连接 → 打开 shell 通道。
    /// 同一连接已有活会话时幂等返回（reused=true）。
    fn handle_open_shell(&self, params: Value) -> Result<Value> {
        #[derive(serde::Deserialize)]
        struct OpenParams {
            connection_id: String,
        }
        let p: OpenParams =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        let conn = self
            .storage
            .list_connections()?
            .into_iter()
            .find(|c| c.id == p.connection_id)
            .ok_or_else(|| anyhow::anyhow!("连接不存在或已被删除"))?;
        let secret = if conn.secret.is_empty() {
            String::new()
        } else {
            crypto::decrypt(&conn.secret)?
        };
        let cp = self.connect_params(&conn, &secret)?;

        let mut map = self.shells.lock().unwrap();
        reap_shells(&mut map);
        if let Some((id, h)) = map.iter().find(|(_, h)| h.connection_id == conn.id) {
            return Ok(json!({
                "session_id": id,
                "reused": true,
                "connection_name": h.connection_name,
                "username": h.username,
                "host": h.host,
                "cwd": h.sess.cwd(),
            }));
        }
        let sess = ssh::ShellSession::open(&cp)
            .map_err(|e| anyhow::anyhow!(redact(&e.to_string(), &secret)))?;
        let cwd = sess.cwd().to_string();
        let id = storage::new_entry_id();
        map.insert(
            id.clone(),
            ShellHandle {
                connection_id: conn.id.clone(),
                connection_name: conn.name.clone(),
                host: conn.host.clone(),
                username: conn.username.clone(),
                opened_at: storage::now_secs(),
                last_used: std::time::Instant::now(),
                sess,
            },
        );
        tracing::info!(connection = %conn.name, "打开 SSH 持久会话");
        Ok(json!({
            "session_id": id,
            "reused": false,
            "connection_name": conn.name,
            "username": conn.username,
            "host": conn.host,
            "cwd": cwd,
        }))
    }

    /// 会话内连续执行：同一 shell 进程，cd/env 状态跨命令保留。
    /// 传输层错误时弃置会话（提示重新打开）；不自动重跑命令。
    fn handle_run_shell_cmd(&mut self, params: Value) -> Result<Value> {
        #[derive(serde::Deserialize)]
        struct RunParams {
            session_id: String,
            command: String,
            timeout_ms: Option<u64>,
        }
        let p: RunParams =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        let cmd = p.command.trim().to_string();
        if cmd.is_empty() {
            anyhow::bail!("请输入命令");
        }
        // 续行符会吞掉下一行的结束标记 echo，导致整条命令挂到超时
        if cmd.ends_with('\\') {
            anyhow::bail!("命令以续行符 \\ 结尾，会吞掉结束标记；请补全命令");
        }

        let mut map = self.shells.lock().unwrap();
        reap_shells(&mut map);
        let mut h = map.remove(&p.session_id).ok_or_else(|| {
            anyhow::anyhow!(
                "会话不存在或已闲置超时（{}分钟），请重新打开",
                ssh::SHELL_IDLE_TTL_SECS / 60
            )
        })?;

        let out = match h.sess.exec_shell(&cmd, ssh::exec_timeout(p.timeout_ms)) {
            Ok(o) => o,
            Err(e) => {
                // 通道/传输已坏：不回插，下次访问按“会话不存在”提示重开
                return Err(anyhow::anyhow!("{e}（会话已失效，请重新打开）"));
            }
        };
        h.last_used = std::time::Instant::now();
        let conn_name = h.connection_name.clone();
        map.insert(p.session_id.clone(), h);

        let entry = CommandHistoryEntry {
            id: storage::new_entry_id(),
            connection_name: conn_name,
            command: cmd,
            exit_code: out.exit_code,
            duration_ms: out.duration_ms,
            created_at: storage::now_secs(),
        };
        let history = self.storage.add_history(entry)?;

        if out.timed_out {
            tracing::warn!(session_id = %p.session_id, "会话命令读取超时（命令可能仍在远端运行）");
        } else {
            tracing::info!(
                exit_code = out.exit_code,
                duration_ms = out.duration_ms,
                "会话命令执行完成"
            );
        }
        Ok(json!({ "result": out, "history": history }))
    }

    /// 关闭会话：远端 shell 收到 exit 干净退出，本地释放通道与连接
    fn handle_close_shell(&self, params: Value) -> Result<Value> {
        let id = params
            .get("session_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 session_id 参数"))?;
        if let Some(h) = self.shells.lock().unwrap().remove(id) {
            tracing::info!(session_id = %id, connection = %h.connection_name, "关闭 SSH 持久会话");
            h.sess.close();
        }
        Ok(json!({ "closed": true }))
    }

    /// 列出当前活着的持久会话（含闲置秒数，供前端恢复绑定）
    fn handle_list_shells(&self) -> Result<Value> {
        let mut map = self.shells.lock().unwrap();
        reap_shells(&mut map);
        let list: Vec<Value> = map
            .iter()
            .map(|(id, h)| {
                json!({
                    "session_id": id,
                    "connection_id": h.connection_id,
                    "connection_name": h.connection_name,
                    "host": h.host,
                    "username": h.username,
                    "opened_at": h.opened_at,
                    "idle_secs": h.last_used.elapsed().as_secs(),
                })
            })
            .collect();
        Ok(json!(list))
    }
}

/// 错误消息脱敏：替换明文凭据
fn redact(msg: &str, secret: &str) -> String {
    if secret.is_empty() {
        return msg.to_string();
    }
    msg.replace(secret, "******")
}

impl Default for SshSessionPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for SshSessionPlugin {
    fn id(&self) -> &str {
        "ssh-session"
    }
    fn name(&self) -> &str {
        "SSH 会话"
    }
    fn description(&self) -> &str {
        "服务器命令执行：连接管理、远程命令运行、命令历史"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn icon(&self) -> &str {
        "🖥"
    }
    fn get_view(&self) -> String {
        "<div>插件前端资源加载中...</div>".to_string()
    }

    fn handle_call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        match method {
            "test_connection" => Ok(self.handle_test_connection(params)?),
            "save_connection" => Ok(self.handle_save_connection(params)?),
            "list_connections" => Ok(self.handle_list_connections()?),
            "delete_connection" => Ok(self.handle_delete_connection(params)?),
            "open_shell" => Ok(self.handle_open_shell(params)?),
            "run_shell_cmd" => Ok(self.handle_run_shell_cmd(params)?),
            "close_shell" => Ok(self.handle_close_shell(params)?),
            "list_shells" => Ok(self.handle_list_shells()?),
            "list_history" => Ok(self.handle_list_history()?),
            "delete_history" => Ok(self.handle_delete_history(params)?),
            "clear_history" => Ok(self.handle_clear_history()?),
            _ => Err(format!("未知方法: {method}").into()),
        }
    }
}

worktools_plugin_api::export_plugin_api_version!();

#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(SshSessionPlugin::new()));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}
