//! # SSH 执行器（ssh2 / libssh2 绑定，与 k8s-forward 同库）
//!
//! 持久会话模式（非交互）：ShellSession 一条 shell 通道贯穿多条命令，
//! cd/env 状态跨命令保留；复用会话失败不自动重跑（防非幂等命令重复执行）。
//! `test_connection` 为连接表单校验的一次性连接，与会话无关。
//!
//! 超时：非阻塞模式 + 轮询（deadline 控制，可干净返回而非永久阻塞）；
//! stderr 经 `handle_extended_data(Merge)` 并入输出流（终端语义）。
//! 输出超 512KB 截断标记。宿主对单次调用有 30s 硬超时，故执行超时上限 25s。

use anyhow::{anyhow, Result};
use serde::Deserialize;
use serde::Serialize;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

use ssh2::{Channel, ExtendedData, Session};

pub const CONNECT_TIMEOUT_SECS: u64 = 10;
pub const DEFAULT_EXEC_TIMEOUT_MS: u64 = 25_000;
pub const MAX_EXEC_TIMEOUT_MS: u64 = 25_000;
const MAX_OUTPUT_BYTES: usize = 512 * 1024;
const POLL_INTERVAL_MS: u64 = 20;
const CLOSE_TIMEOUT_MS: u64 = 300;
/// libssh2 LIBSSH2_ERROR_EAGAIN：非阻塞下暂无数据/包未完成
const LIBSSH2_EAGAIN: i32 = -37;

fn is_would_block(e: &ssh2::Error) -> bool {
    e.code() == ssh2::ErrorCode::Session(LIBSSH2_EAGAIN)
}

/// 非阻塞调用重试。libssh2 非阻塞模式下，需要包间往返的调用（打开通道、
/// EXEC 请求、取退出码、关闭通道）首调常返回 WouldBlock（等服务端确认包），
/// 必须轮询重试直至 deadline；WouldBlock 以外的错误立即上抛。
fn nb_call<T>(
    mut f: impl FnMut() -> std::result::Result<T, ssh2::Error>,
    deadline: Instant,
    what: &str,
) -> Result<T> {
    let started = Instant::now();
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                if !is_would_block(&e) {
                    return Err(anyhow!("{what}失败: {e}"));
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "{what}超时（{}s），请检查网络连通性或服务端响应",
                started.elapsed().as_secs().max(1)
            ));
        }
        std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
    }
}

/// 认证方式（secret 加密存储：password 明文口令或 key 私钥口令）
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthConfig {
    Password {
        password: String,
    },
    #[serde(rename = "key")]
    Key {
        key_path: String,
        passphrase: String,
    },
}

#[derive(Debug, Deserialize)]
pub struct ConnectParams {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: String,
    #[serde(flatten)]
    pub auth: AuthConfig,
}

fn default_port() -> u16 {
    22
}

#[derive(Debug, Serialize)]
pub struct ExecResult {
    /// stdout + stderr 合并输出（终端语义），UTF-8 降级
    pub output: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub truncated: bool,
}

/// 建立已认证的 SSH 会话（非阻塞模式，由调用方轮询控制超时）
fn create_session(p: &ConnectParams) -> Result<Session> {
    // 配置类错误先行校验（快失败，不浪费连接超时窗口）
    if let AuthConfig::Key { key_path, .. } = &p.auth {
        if !Path::new(key_path).exists() {
            return Err(anyhow!("私钥文件不存在: {key_path}"));
        }
    }
    let addr = format!("{}:{}", p.host, p.port);
    let addr: std::net::SocketAddr = addr.parse().map_err(|_| anyhow!("地址格式无效: {addr}"))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(CONNECT_TIMEOUT_SECS))
        .map_err(|e| anyhow!("连接失败（{addr}，{CONNECT_TIMEOUT_SECS}s 内）: {e}"))?;
    let mut session = Session::new()?;
    session.set_tcp_stream(tcp);
    session.handshake()?;
    match &p.auth {
        AuthConfig::Password { password } => {
            session
                .userauth_password(&p.username, password)
                .map_err(|e| anyhow!("密码认证失败: {e}"))?;
        }
        AuthConfig::Key {
            key_path,
            passphrase,
        } => {
            let pass = (!passphrase.is_empty()).then_some(passphrase.as_str());
            session
                .userauth_pubkey_file(&p.username, None, Path::new(key_path), pass)
                .map_err(|e| anyhow!("私钥认证失败（文件 {key_path}）: {e}"))?;
        }
    }
    if !session.authenticated() {
        return Err(anyhow!("SSH 认证失败（用户名或凭据不正确）"));
    }
    // 非阻塞：读循环按 deadline 轮询，超时可干净返回
    session.set_blocking(false);
    Ok(session)
}

/// 命令执行：exec → 轮询读输出（stderr 已并入）→ 取退出码 → 关闭会话
pub fn exec(session: &mut Session, command: &str, timeout: Duration) -> Result<ExecResult> {
    let started = Instant::now();
    let deadline = Instant::now() + timeout;

    // 非阻塞模式：通道打开与 EXEC 请求需等服务端往返确认，单发必 WouldBlock
    let mut channel: Channel = nb_call(|| session.channel_session(), deadline, "打开命令通道")?;
    channel.handle_extended_data(ExtendedData::Merge)?;
    nb_call(|| channel.exec(command), deadline, "命令执行请求")?;

    let mut output: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 16384];
    let mut eof_seen = false;
    loop {
        // 非阻塞读：有数据立即连读，只在空转（WouldBlock）时休眠轮询，
        // 避免输出流被 20ms 轮询间隔拖慢
        let mut idle = false;
        match channel.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let room = MAX_OUTPUT_BYTES.saturating_sub(output.len());
                if n > room {
                    output.extend_from_slice(&buf[..room]);
                    truncated = true;
                } else {
                    output.extend_from_slice(&buf[..n]);
                }
            }
            Err(e) => {
                // ssh2::Error 即 io::Error；WouldBlock = 非阻塞无数据，落入轮询
                if e.kind() != std::io::ErrorKind::WouldBlock {
                    return Err(anyhow!("读取输出失败: {e}"));
                }
                idle = true;
            }
        }
        // EOF 双确认：对端已关流且再无增量数据时退出（exit-status 可能晚于 EOF）
        if channel.eof() && eof_seen {
            break;
        }
        if channel.eof() {
            eof_seen = true;
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "命令执行超时（{}s）；输出可能不完整",
                timeout.as_secs()
            ));
        }
        if idle {
            std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
        }
    }
    // 退出码包可能在 EOF 后才到，同样按 deadline 轮询
    let exit_code = nb_call(|| channel.exit_status(), deadline, "获取退出码").unwrap_or(-1);
    let duration_ms = started.elapsed().as_millis() as u64;

    // 尽力清理会话（非阻塞下 close/wait_close 同样可能 WouldBlock）
    // 共享 300ms 短窗：异常时快速放弃，TCP FIN 由会话释放兜底
    let close_deadline = Instant::now() + Duration::from_millis(CLOSE_TIMEOUT_MS);
    let _ = nb_call(|| channel.close(), close_deadline, "关闭通道");
    let _ = nb_call(|| channel.wait_close(), close_deadline, "等待通道关闭");

    Ok(ExecResult {
        output: String::from_utf8_lossy(&output).into_owned(),
        exit_code,
        duration_ms,
        truncated,
    })
}

/// 测试连接 = 连接 + 执行 `echo ok`
pub fn test_connection(p: &ConnectParams, timeout: Duration) -> Result<String> {
    let mut session = create_session(p)?;
    let result = exec(
        &mut session,
        "echo ok",
        timeout.min(Duration::from_secs(10)),
    )?;
    if result.exit_code != 0 || !result.output.contains("ok") {
        return Err(anyhow!(
            "连接已建立但命令执行异常（exit={}，输出缺少 ok）",
            result.exit_code
        ));
    }
    Ok(format!("连接成功（{}@{}:{}）", p.username, p.host, p.port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn would_block() -> ssh2::Error {
        ssh2::Error::new(ssh2::ErrorCode::Session(-37), "Would block")
    }

    #[test]
    fn nb_call_retries_wouldblock_then_succeeds() {
        let mut attempts = 0u32;
        let deadline = Instant::now() + Duration::from_millis(500);
        let r = nb_call(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(would_block())
                } else {
                    Ok(7i32)
                }
            },
            deadline,
            "测试",
        )
        .unwrap();
        assert_eq!(r, 7);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn nb_call_times_out_on_persistent_wouldblock() {
        let deadline = Instant::now() + Duration::from_millis(60);
        let r = nb_call(|| Err::<i32, _>(would_block()), deadline, "打开命令通道");
        let msg = r.unwrap_err().to_string();
        assert!(msg.contains("超时"), "got: {msg}");
        assert!(msg.contains("打开命令通道"), "got: {msg}");
    }

    #[test]
    fn nb_call_propagates_real_error_immediately() {
        let deadline = Instant::now() + Duration::from_secs(5);
        let t0 = Instant::now();
        let r = nb_call(
            || Err::<i32, _>(ssh2::Error::new(ssh2::ErrorCode::Session(-43), "boom")),
            deadline,
            "测试",
        );
        let msg = r.unwrap_err().to_string();
        assert!(msg.contains("测试失败"), "got: {msg}");
        assert!(msg.contains("boom"), "got: {msg}");
        // 真错误不轮询：立即返回
        assert!(t0.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn find_marker_parses_complete_line_with_code() {
        let buf = b"out line 1\nout line 2\n__WT_a_1=0\n";
        let (start, code) = find_marker(buf, "__WT_a_1").unwrap();
        assert_eq!(code, 0);
        assert_eq!(&buf[..start], b"out line 1\nout line 2\n");
    }

    #[test]
    fn find_marker_handles_marker_at_buffer_start() {
        let buf = b"__WT_7_2=127\n";
        let (start, code) = find_marker(buf, "__WT_7_2").unwrap();
        assert_eq!(start, 0);
        assert_eq!(code, 127);
    }

    #[test]
    fn find_marker_ignores_partial_digits_and_missing_newline() {
        // 数字后没有换行（行未读完）→ 不能判定
        assert!(find_marker(b"__WT_a_1=12", "__WT_a_1").is_none());
        // '=' 后还没有数字 → 不能判定
        assert!(find_marker(b"__WT_a_1=", "__WT_a_1").is_none());
        // 标记文本出现在输出中间但没有 '=' → 不算
        assert!(find_marker(b"foo __WT_a_1 bar\n", "__WT_a_1").is_none());
        // 空缓冲
        assert!(find_marker(b"", "__WT_a_1").is_none());
    }

    #[test]
    fn find_marker_requires_exact_marker_prefix() {
        // __WT_a_12= 不是 __WT_a_1= 的匹配（'1' 后是 '2' 不是 '='）
        assert!(find_marker(b"x __WT_a_12=0\n", "__WT_a_1").is_none());
        // 完整精确匹配正常命中
        let (_, code) = find_marker(b"x\n__WT_a_1=0\n", "__WT_a_1").unwrap();
        assert_eq!(code, 0);
    }

    #[test]
    fn find_marker_str_reads_value_and_line_start() {
        let buf = b"out\n__WTP_a_1=/var/log\n";
        let (start, v) = find_marker_str(buf, "__WTP_a_1").unwrap();
        assert_eq!(v, "/var/log");
        assert_eq!(&buf[..start], b"out\n");
        // 行未读完 → 不判定
        assert!(find_marker_str(b"__WTP_a_1=/var", "__WTP_a_1").is_none());
        // 值里含 '=' 也完整取到行尾
        let (_, v2) = find_marker_str(b"__WTP_a_1=a=b\n", "__WTP_a_1").unwrap();
        assert_eq!(v2, "a=b");
    }
}

/// 执行超时预算（宿主单次调用 30s 硬上限，命令预算压到 25s 内）
pub fn exec_timeout(timeout_ms: Option<u64>) -> Duration {
    Duration::from_millis(
        timeout_ms
            .unwrap_or(DEFAULT_EXEC_TIMEOUT_MS)
            .clamp(1_000, MAX_EXEC_TIMEOUT_MS),
    )
}

// ── 持久会话（shell 模式） ──────────────────────────────────────────

/// shell 会话空闲上限：超过后懒回收（弃置连接，下次访问报“会话已失效”）
pub const SHELL_IDLE_TTL_SECS: u64 = 600;

#[derive(Debug, Serialize)]
pub struct ShellOutput {
    pub output: String,
    pub exit_code: i32,
    /// 命令完成后的远端工作目录（$PWD，供前端提示符展示）
    pub cwd: String,
    pub duration_ms: u64,
    /// true = 到超时仍未见到结束标记（命令可能仍在远端运行，后续输出会混入下一条）
    pub timed_out: bool,
    pub truncated: bool,
}

/// 持久 shell 会话：一条 shell 通道贯穿多条命令，cd/env 状态跨命令保留。
/// 无 PTY：无回显与提示符干扰，输出干净；交互式程序（vim/top）不可用。
/// 协议：命令后追加 `echo <marker>=$?`（退出码）与 `echo <pwdmark>=$PWD`
/// （工作目录）两行标记，读到 pwd 标记完整行即收尾。
pub struct ShellSession {
    /// 保活连接的所有权（channel 经 Arc 共享 session 内部）；
    /// 本字段从不读取，但丢弃它即关闭 TCP，通道随之失效
    #[allow(dead_code)]
    session: Session,
    channel: Channel,
    nonce: u32,
    seq: u64,
    cwd: String,
}

/// 在输出缓冲中定位 `<marker>=<code>` 行，返回 (该行行首偏移, 退出码)。
/// 要求行完整（数字后有换行），避免读到半截数字误判。
fn find_marker(buf: &[u8], marker: &str) -> Option<(usize, i32)> {
    let pat = format!("{marker}=");
    let pat_b = pat.as_bytes();
    if buf.len() < pat_b.len() {
        return None;
    }
    let mpos = (0..=buf.len() - pat_b.len()).find(|&i| &buf[i..i + pat_b.len()] == pat_b)?;
    let line_start = match buf[..mpos].iter().rposition(|&b| b == b'\n') {
        Some(p) => p + 1,
        None => 0,
    };
    let mut end = mpos + pat_b.len();
    while end < buf.len() && buf[end].is_ascii_digit() {
        end += 1;
    }
    // 至少一位数字，且必须紧跟换行（行完整）
    if end == mpos + pat_b.len() || end >= buf.len() || buf[end] != b'\n' {
        return None;
    }
    let code: i32 = std::str::from_utf8(&buf[mpos + pat_b.len()..end])
        .ok()?
        .parse()
        .ok()?;
    Some((line_start, code))
}

/// 在输出缓冲中定位 `<marker>=<值>` 行，返回 (该行行首偏移, 值字符串)。
/// 值可为任意非换行内容（如 $PWD 路径）；同样要求行完整。
fn find_marker_str(buf: &[u8], marker: &str) -> Option<(usize, String)> {
    let pat = format!("{marker}=");
    let pat_b = pat.as_bytes();
    if buf.len() < pat_b.len() {
        return None;
    }
    let mpos = (0..=buf.len() - pat_b.len()).find(|&i| &buf[i..i + pat_b.len()] == pat_b)?;
    let line_start = match buf[..mpos].iter().rposition(|&b| b == b'\n') {
        Some(p) => p + 1,
        None => 0,
    };
    let mut end = mpos + pat_b.len();
    while end < buf.len() && buf[end] != b'\n' {
        end += 1;
    }
    if end >= buf.len() {
        return None; // 行未读完
    }
    let value = String::from_utf8_lossy(&buf[mpos + pat_b.len()..end]).into_owned();
    Some((line_start, value))
}

/// 非阻塞写满整个缓冲（部分写/WouldBlock 均重试至 deadline）
fn write_all_nb(
    channel: &mut Channel,
    mut data: &[u8],
    deadline: Instant,
    what: &str,
) -> Result<()> {
    while !data.is_empty() {
        let mut idle = false;
        match channel.write(data) {
            Ok(0) => idle = true,
            Ok(n) => data = &data[n..],
            Err(e) => {
                if e.kind() != std::io::ErrorKind::WouldBlock {
                    return Err(anyhow!("{what}失败: {e}"));
                }
                idle = true;
            }
        }
        if !data.is_empty() {
            if Instant::now() >= deadline {
                return Err(anyhow!("{what}超时，请检查网络"));
            }
            if idle {
                std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
            }
        }
    }
    Ok(())
}

impl ShellSession {
    /// 连接 + 打开 shell 通道 + 就绪探针（吞掉登录横幅与 .bashrc 输出）
    pub fn open(p: &ConnectParams) -> Result<Self> {
        let session = create_session(p)?;
        let deadline = Instant::now() + Duration::from_secs(CONNECT_TIMEOUT_SECS);
        let mut channel = nb_call(|| session.channel_session(), deadline, "打开 shell 通道")?;
        channel.handle_extended_data(ExtendedData::Merge)?;
        nb_call(|| channel.shell(), deadline, "请求 shell")?;
        let nonce = {
            use std::time::{SystemTime, UNIX_EPOCH};
            let d = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            (d.as_secs() as u32).rotate_left(16) ^ d.subsec_nanos()
        };
        let mut sh = Self {
            session,
            channel,
            nonce,
            seq: 0,
            cwd: String::new(),
        };
        let probe = sh.exec_shell("echo ready", Duration::from_secs(CONNECT_TIMEOUT_SECS))?;
        if probe.timed_out {
            anyhow::bail!("shell 就绪探针超时（服务端可能未提供 shell）");
        }
        Ok(sh)
    }

    /// 当前远端工作目录（打开会话时的就绪探针/最近一条命令后更新）
    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    /// 执行一条命令并等到结束标记（超时返回部分输出 + timed_out 标记）；
    /// 同时带回命令后的远端工作目录（$PWD），供前端提示符展示
    pub fn exec_shell(&mut self, command: &str, timeout: Duration) -> Result<ShellOutput> {
        self.seq += 1;
        let marker = format!("__WT_{:x}_{:x}", self.nonce, self.seq);
        let pwdmark = format!("__WTP_{:x}_{:x}", self.nonce, self.seq);
        let started = Instant::now();
        let deadline = started + timeout;
        let payload = format!("{command}\necho {marker}=$?\necho {pwdmark}=$PWD\n");
        write_all_nb(&mut self.channel, payload.as_bytes(), deadline, "发送命令")?;

        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 16384];
        let mut truncated = false;
        let mut eof = false;
        loop {
            let mut idle = false;
            match self.channel.read(&mut tmp) {
                Ok(0) => eof = true,
                Ok(n) => {
                    let room = MAX_OUTPUT_BYTES.saturating_sub(buf.len());
                    if n > room {
                        buf.extend_from_slice(&tmp[..room]);
                        truncated = true;
                    } else {
                        buf.extend_from_slice(&tmp[..n]);
                    }
                }
                Err(e) => {
                    if e.kind() != std::io::ErrorKind::WouldBlock {
                        return Err(anyhow!("读取会话输出失败: {e}"));
                    }
                    idle = true;
                }
            }
            // pwd 标记行位于退出码标记行之后：读到它即两行标记都完整
            if let Some((pwd_line_start, pwd)) = find_marker_str(&buf, &pwdmark) {
                let exit = find_marker(&buf, &marker);
                let exit_code = exit.map(|(_, c)| c).unwrap_or(-1);
                // 输出切到退出码标记行行首（该行是协议注入，不属于命令输出）
                let out_end = exit.map(|(s, _)| s).unwrap_or(pwd_line_start);
                let mut out = &buf[..out_end];
                if out.ends_with(b"\n") {
                    out = &out[..out.len() - 1];
                }
                self.cwd = pwd.clone();
                return Ok(ShellOutput {
                    output: String::from_utf8_lossy(out).into_owned(),
                    exit_code,
                    cwd: pwd,
                    duration_ms: started.elapsed().as_millis() as u64,
                    timed_out: false,
                    truncated,
                });
            }
            if eof {
                return Err(anyhow!("shell 会话已断开（对端关闭了连接）"));
            }
            if Instant::now() >= deadline {
                return Ok(ShellOutput {
                    output: String::from_utf8_lossy(&buf).into_owned(),
                    exit_code: -1,
                    cwd: self.cwd.clone(),
                    duration_ms: started.elapsed().as_millis() as u64,
                    timed_out: true,
                    truncated,
                });
            }
            if idle {
                std::thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
            }
        }
    }

    /// 关闭会话：尽力发送 exit 让远端 shell 干净退出，随后释放通道与连接
    pub fn close(mut self) {
        let deadline = Instant::now() + Duration::from_millis(CLOSE_TIMEOUT_MS);
        let _ = write_all_nb(&mut self.channel, b"exit\n", deadline, "退出 shell");
        let _ = self.channel.send_eof();
    }
}
