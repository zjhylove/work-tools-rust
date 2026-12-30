//! # hrms-kit 插件
//!
//! hrms 契约一致性门禁 + 单测直跑的 **薄包装**：逻辑在 managed-skills 的 Python 脚本
//! （`tc-contract-gate/scripts/gate.py`、`tc-hrms-junit/scripts/run_tests.py`），
//! 本插件只负责：读配置 → 拼参数 → 拉起子进程（带超时）→ 把 stdout 的单行 JSON 原样返回。
//! 脚本以 `--json` 模式运行（单行 JSON，过程日志被抑制）。
//!
//! MCP 工具（`tauri-app/src-tauri/src/mcp/tools.rs`）：
//! - `wt_hrms_contract_gate` → 方法 `contract_gate`
//! - `wt_hrms_junit_run`     → 方法 `junit_run`
//!
//! 约束：宿主单次插件调用上限 30s（`plugin_manager::PLUGIN_CALL_TIMEOUT`），
//! 子进程超时钳制在 28s 内；首次运行若需 mvn 编译可能超时，返回结构化超时错误。

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use worktools_plugin_api::storage::PluginStorage;
use worktools_plugin_api::Plugin;

const PLUGIN_ID: &str = "hrms-kit";
/// 子进程超时上限：宿主插件调用 30s，留 2s 余量
const MAX_CHILD_TIMEOUT_SECS: u64 = 28;
const DEFAULT_CHILD_TIMEOUT_SECS: u64 = 25;
/// 门禁的 Api 模块名（gate.py 的 PROFILES key）
const GATE_MODULE: &str = "hrms-game-center";

fn default_repo() -> String {
    "D:/Project/Java/hrms-src/hrms-game-center".into()
}
fn default_jdk8() -> String {
    "D:/App/Java/jdk1.8.0_181".into()
}
fn default_python() -> String {
    "python".into()
}
fn default_scripts_dir() -> String {
    "~/.omp/agent/managed-skills".into()
}
fn default_junit_module() -> String {
    "hrms-game-store".into()
}

/// 插件配置（持久化在 `~/.worktools/history/plugins/hrms-kit.json`）
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Config {
    #[serde(default = "default_repo")]
    repo: String,
    #[serde(default = "default_jdk8")]
    jdk8: String,
    #[serde(default = "default_python")]
    python: String,
    #[serde(default = "default_scripts_dir")]
    scripts_dir: String,
    #[serde(default = "default_junit_module")]
    junit_module: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            repo: default_repo(),
            jdk8: default_jdk8(),
            python: default_python(),
            scripts_dir: default_scripts_dir(),
            junit_module: default_junit_module(),
        }
    }
}

fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(p)
}

fn gate_script(cfg: &Config) -> PathBuf {
    expand_home(&cfg.scripts_dir)
        .join("tc-contract-gate")
        .join("scripts")
        .join("gate.py")
}

fn junit_script(cfg: &Config) -> PathBuf {
    expand_home(&cfg.scripts_dir)
        .join("tc-hrms-junit")
        .join("scripts")
        .join("run_tests.py")
}

fn scaffold_script(cfg: &Config) -> PathBuf {
    expand_home(&cfg.scripts_dir)
        .join("tc-contract-scaffold")
        .join("scripts")
        .join("scaffold.py")
}

/// 非空字符串参数（trim）
fn str_arg(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 字符串数组参数（兼容单字符串）
fn str_list(params: &Value, key: &str) -> Vec<String> {
    match params.get(key) {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        _ => vec![],
    }
}

/// 契约路径展开：目录 → 其中 *.docx / *.md（排序）；文件原样保留；不存在直接报错。
fn collect_contracts(inputs: &[String]) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    for inp in inputs {
        let p = PathBuf::from(inp);
        if p.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&p)
                .with_context(|| format!("读取契约目录失败: {inp}"))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|f| {
                    f.is_file()
                        && matches!(
                            f.extension()
                                .and_then(|e| e.to_str())
                                .map(|e| e.to_ascii_lowercase())
                                .as_deref(),
                            Some("docx" | "md")
                        )
                })
                .collect();
            files.sort();
            if files.is_empty() {
                bail!("契约目录内没有 .docx/.md 文件: {inp}");
            }
            out.extend(files.iter().map(|f| f.to_string_lossy().to_string()));
        } else if p.is_file() {
            out.push(p.to_string_lossy().to_string());
        } else {
            bail!("契约文件不存在: {inp}");
        }
    }
    if out.is_empty() {
        bail!("缺少参数: contracts（契约 docx/md 路径或目录）");
    }
    Ok(out)
}

/// gate.py 参数：`gate.py --json --module M --repo R [--ddl D] <contracts...>`
fn gate_args(cfg: &Config, params: &Value) -> anyhow::Result<Vec<String>> {
    let script = gate_script(cfg);
    if !script.is_file() {
        bail!(
            "找不到门禁脚本 {}（检查 set_config 的 scripts_dir，或安装 tc-contract-gate 技能）",
            script.display()
        );
    }
    let contracts = collect_contracts(&str_list(params, "contracts"))?;
    let repo = str_arg(params, "repo").unwrap_or_else(|| cfg.repo.clone());
    let module = str_arg(params, "module").unwrap_or_else(|| GATE_MODULE.to_string());
    let mut args = vec![
        script.to_string_lossy().to_string(),
        "--json".into(),
        "--module".into(),
        module,
        "--repo".into(),
        repo,
    ];
    if let Some(ddl) = str_arg(params, "ddl") {
        args.push("--ddl".into());
        args.push(ddl);
    }
    args.extend(contracts);
    Ok(args)
}

/// run_tests.py 参数：`run_tests.py --json --repo R --module M --jdk8 J [--java/--javac] <tests...>`
fn junit_args(cfg: &Config, params: &Value) -> anyhow::Result<Vec<String>> {
    let script = junit_script(cfg);
    if !script.is_file() {
        bail!(
            "找不到单测直跑脚本 {}（检查 set_config 的 scripts_dir，或安装 tc-hrms-junit 技能）",
            script.display()
        );
    }
    let tests = str_list(params, "tests");
    if tests.is_empty() {
        bail!("缺少参数: tests（测试类全名或 .java 路径数组）");
    }
    let repo = str_arg(params, "repo").unwrap_or_else(|| cfg.repo.clone());
    let module = str_arg(params, "module").unwrap_or_else(|| cfg.junit_module.clone());
    let jdk8 = str_arg(params, "jdk8").unwrap_or_else(|| cfg.jdk8.clone());
    let mut args = vec![
        script.to_string_lossy().to_string(),
        "--json".into(),
        "--repo".into(),
        repo,
        "--module".into(),
        module,
        "--jdk8".into(),
        jdk8,
    ];
    if let Some(java) = str_arg(params, "java") {
        args.push("--java".into());
        args.push(java);
    }
    if let Some(javac) = str_arg(params, "javac") {
        args.push("--javac".into());
        args.push(javac);
    }
    args.extend(tests);
    Ok(args)
}

/// scaffold.py 参数：`scaffold.py --json --module M --repo R [--apply|--out DIR] [--names FILE] ... <contracts...>`
/// 返回 (args, 临时 names 文件路径)：`names` 传对象时写到临时文件，运行后由调用方清理。
fn scaffold_args(cfg: &Config, params: &Value) -> anyhow::Result<(Vec<String>, Option<PathBuf>)> {
    let script = scaffold_script(cfg);
    if !script.is_file() {
        bail!(
            "找不到骨架脚本 {}（检查 set_config 的 scripts_dir，或安装 tc-contract-scaffold 技能）",
            script.display()
        );
    }
    let contracts = collect_contracts(&str_list(params, "contracts"))?;
    let repo = str_arg(params, "repo").unwrap_or_else(|| cfg.repo.clone());
    let module = str_arg(params, "module").unwrap_or_else(|| GATE_MODULE.to_string());
    let mut args = vec![
        script.to_string_lossy().to_string(),
        "--json".into(),
        "--module".into(),
        module,
        "--repo".into(),
        repo,
    ];
    if let Some(out) = str_arg(params, "out") {
        args.push("--out".into());
        args.push(out);
    }
    for (key, flag) in [
        ("apply", "--apply"),
        ("no_reuse", "--no-reuse"),
        ("all_new", "--all-new"),
    ] {
        if params.get(key).and_then(|v| v.as_bool()).unwrap_or(false) {
            args.push(flag.into());
        }
    }
    for key in ["author", "since"] {
        if let Some(v) = str_arg(params, key) {
            args.push(format!("--{key}"));
            args.push(v);
        }
    }
    let mut tmp_names = None;
    match params.get("names") {
        Some(v @ Value::Object(_)) => {
            let path =
                std::env::temp_dir().join(format!("hrms-kit-names-{}.json", std::process::id()));
            std::fs::write(&path, serde_json::to_vec(v)?)
                .with_context(|| format!("写入临时 names 文件失败: {}", path.display()))?;
            args.push("--names".into());
            args.push(path.to_string_lossy().to_string());
            tmp_names = Some(path);
        }
        Some(Value::String(s)) if !s.trim().is_empty() => {
            args.push("--names".into());
            args.push(s.trim().to_string());
        }
        _ => {}
    }
    args.extend(contracts);
    Ok((args, tmp_names))
}

fn timeout_from(params: &Value) -> u64 {
    params
        .get("timeout_sec")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_CHILD_TIMEOUT_SECS)
        .clamp(5, MAX_CHILD_TIMEOUT_SECS)
}

/// 配置合并（只覆盖传入的非空键）
fn merge_config(cfg: &mut Config, params: &Value) {
    for (key, field) in [
        ("repo", &mut cfg.repo),
        ("jdk8", &mut cfg.jdk8),
        ("python", &mut cfg.python),
        ("scripts_dir", &mut cfg.scripts_dir),
        ("junit_module", &mut cfg.junit_module),
    ] {
        if let Some(v) = str_arg(params, key) {
            *field = v;
        }
    }
}

fn config_view(cfg: &Config) -> Value {
    let gate = gate_script(cfg);
    let junit = junit_script(cfg);
    json!({
        "repo": cfg.repo,
        "jdk8": cfg.jdk8,
        "python": cfg.python,
        "scripts_dir": cfg.scripts_dir,
        "junit_module": cfg.junit_module,
        "gate_script": gate.to_string_lossy(),
        "gate_script_exists": gate.is_file(),
        "junit_script": junit.to_string_lossy(),
        "junit_script_exists": junit.is_file(),
    })
}

struct RunOut {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

/// 拉起子进程并施加超时（stdout/stderr 用线程并发读取，避免管道写满死锁）
fn run_child(program: &str, args: &[String], timeout: Duration) -> anyhow::Result<RunOut> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：避免 headless 场景闪出控制台窗口
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("启动 `{program}` 失败（可在 set_config 配置 python 路径）"))?;
    let mut out_pipe = child.stdout.take().expect("stdout piped");
    let mut err_pipe = child.stderr.take().expect("stderr piped");
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let deadline = Instant::now() + timeout;
    let (code, timed_out) = loop {
        match child.try_wait()? {
            Some(status) => break (status.code(), false),
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break (None, true);
            }
            None => std::thread::sleep(Duration::from_millis(40)),
        }
    };
    Ok(RunOut {
        code,
        stdout: out_thread.join().unwrap_or_default(),
        stderr: err_thread.join().unwrap_or_default(),
        timed_out,
    })
}

fn tail_chars(s: &str, n: usize) -> String {
    let v: Vec<char> = s.chars().collect();
    let start = v.len().saturating_sub(n);
    v[start..].iter().collect()
}

/// 子进程输出 → 脚本单行 JSON；非 JSON / 超时给出结构化错误
fn parse_result(out: RunOut, label: &str, timeout_secs: u64) -> anyhow::Result<Value> {
    if out.timed_out {
        return Ok(json!({
            "ok": false,
            "error": format!(
                "{label} 超时（{timeout_secs}s，宿主单次插件调用上限 30s）。首次运行若需 mvn 编译或生成依赖 classpath 会较慢：请先预热（或重试一次）",
            ),
            "stderr_tail": tail_chars(out.stderr.trim(), 600),
        }));
    }
    match serde_json::from_str::<Value>(out.stdout.trim()) {
        Ok(v) => Ok(v),
        Err(e) => Err(anyhow!(
            "{label} 输出不是 JSON（exit={:?}）：{e}\n{}",
            out.code,
            tail_chars(&format!("{}\n{}", out.stdout, out.stderr), 1200)
        )),
    }
}

pub struct HrmsKit {
    storage: PluginStorage,
    cfg: Config,
}

impl HrmsKit {
    fn new() -> Self {
        Self {
            storage: PluginStorage::new(PLUGIN_ID, "hrms-kit.json"),
            cfg: Config::default(),
        }
    }

    fn run_gate(&self, params: &Value) -> anyhow::Result<Value> {
        let args = gate_args(&self.cfg, params)?;
        let t = timeout_from(params);
        let out = run_child(&self.cfg.python, &args, Duration::from_secs(t))?;
        parse_result(out, "contract_gate", t)
    }

    fn run_junit(&self, params: &Value) -> anyhow::Result<Value> {
        let args = junit_args(&self.cfg, params)?;
        let t = timeout_from(params);
        let out = run_child(&self.cfg.python, &args, Duration::from_secs(t))?;
        parse_result(out, "junit_run", t)
    }

    fn run_scaffold(&self, params: &Value) -> anyhow::Result<Value> {
        let (args, tmp_names) = scaffold_args(&self.cfg, params)?;
        let t = timeout_from(params);
        let out = run_child(&self.cfg.python, &args, Duration::from_secs(t));
        if let Some(p) = tmp_names {
            let _ = std::fs::remove_file(p);
        }
        parse_result(out?, "contract_scaffold", t)
    }
}

impl Plugin for HrmsKit {
    fn id(&self) -> &str {
        PLUGIN_ID
    }

    fn name(&self) -> &str {
        "hrms 契约工具"
    }

    fn description(&self) -> &str {
        "契约一致性门禁与单测直跑（MCP 工具 wt_hrms_contract_gate / wt_hrms_junit_run 的后端）"
    }

    fn version(&self) -> &str {
        "1.0.0"
    }

    fn icon(&self) -> &str {
        "🧰"
    }

    fn get_view(&self) -> String {
        "<div>插件前端资源加载中...</div>".to_string()
    }

    fn init(&mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match self.storage.load_json::<Config>() {
            Ok(c) => self.cfg = c,
            Err(e) => tracing::warn!(error = %e, "读取 hrms-kit 配置失败，使用默认值"),
        }
        tracing::info!(repo = %self.cfg.repo, "hrms-kit 就绪");
        Ok(())
    }

    fn handle_call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        match method {
            "get_config" => Ok(config_view(&self.cfg)),
            "set_config" => {
                merge_config(&mut self.cfg, &params);
                self.storage.save_json(&self.cfg)?;
                Ok(config_view(&self.cfg))
            }
            "contract_gate" => Ok(self.run_gate(&params)?),
            "junit_run" => Ok(self.run_junit(&params)?),
            "contract_scaffold" => Ok(self.run_scaffold(&params)?),
            _ => Err(format!("未知方法: {method}").into()),
        }
    }
}

worktools_plugin_api::export_plugin_api_version!();

#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(HrmsKit::new()));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hrms-kit-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn test_plugin_info() {
        let mut plugin = HrmsKit::new();
        assert_eq!(plugin.id(), "hrms-kit");
        assert_eq!(plugin.name(), "hrms 契约工具");
        assert_eq!(plugin.version(), "1.0.0");
        assert!(!plugin.icon().is_empty());
        assert!(!plugin.get_view().is_empty());
        // 未知方法报错
        let err = plugin.handle_call("nonexistent", json!({})).unwrap_err();
        assert!(err.to_string().contains("未知方法"));
    }

    #[test]
    fn collect_contracts_expands_dir_and_rejects_missing() {
        let d = tmp_dir("contracts");
        std::fs::write(d.join("b.md"), "x").unwrap();
        std::fs::write(d.join("a.docx"), "x").unwrap();
        std::fs::write(d.join("c.txt"), "x").unwrap();
        let got = collect_contracts(&[d.to_string_lossy().to_string()]).unwrap();
        assert_eq!(got.len(), 2);
        assert!(got[0].ends_with("a.docx"));
        assert!(got[1].ends_with("b.md"));
        // 目录无契约文件 → 报错
        let empty = tmp_dir("empty");
        assert!(collect_contracts(&[empty.to_string_lossy().to_string()]).is_err());
        // 不存在的路径 → 报错
        assert!(collect_contracts(&[d.join("nope.docx").to_string_lossy().to_string()]).is_err());
        // 空输入 → 报错
        assert!(collect_contracts(&[]).is_err());
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn gate_args_builds_script_flags_and_checks_script_exists() {
        let d = tmp_dir("gate");
        let scripts = d.join("tc-contract-gate").join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(scripts.join("gate.py"), "print('{}')").unwrap();
        let contract = d.join("c.docx");
        std::fs::write(&contract, "x").unwrap();
        let cfg = Config {
            scripts_dir: d.to_string_lossy().to_string(),
            ..Config::default()
        };

        let args = gate_args(
            &cfg,
            &json!({ "contracts": [contract.to_string_lossy()], "ddl": "x.sql" }),
        )
        .unwrap();
        assert!(args[0].ends_with("gate.py"));
        assert!(args.iter().any(|a| a == "--json"));
        assert!(args.windows(2).any(|w| w[0] == "--ddl" && w[1] == "x.sql"));
        assert!(args.iter().any(|a| a.ends_with("c.docx")));
        // 缺 contracts → 报错
        assert!(gate_args(&cfg, &json!({})).is_err());
        // 脚本不存在 → 报错（含 scripts_dir 提示）
        let bad = Config {
            scripts_dir: d.join("missing").to_string_lossy().to_string(),
            ..Config::default()
        };
        let err = gate_args(&bad, &json!({ "contracts": ["x"] }))
            .unwrap_err()
            .to_string();
        assert!(err.contains("找不到门禁脚本"));

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn junit_args_requires_tests_and_passes_flags() {
        let d = tmp_dir("junit");
        let scripts = d.join("tc-hrms-junit").join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(scripts.join("run_tests.py"), "print('{}')").unwrap();
        let cfg = Config {
            scripts_dir: d.to_string_lossy().to_string(),
            junit_module: "hrms-game-store".into(),
            ..Config::default()
        };
        assert!(junit_args(&cfg, &json!({})).is_err());
        let args =
            junit_args(&cfg, &json!({ "tests": ["com.x.FooTest"], "java": "java" })).unwrap();
        assert!(args.iter().any(|a| a == "--json"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--module" && w[1] == "hrms-game-store"));
        assert!(args.iter().any(|a| a == "com.x.FooTest"));
        // 兼容单字符串 tests
        let args = junit_args(&cfg, &json!({ "tests": "com.x.BarTest" })).unwrap();
        assert!(args.iter().any(|a| a == "com.x.BarTest"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn scaffold_args_builds_flags_and_temp_names_file() {
        let d = tmp_dir("scaffold");
        let scripts = d.join("tc-contract-scaffold").join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(scripts.join("scaffold.py"), "print('{}')").unwrap();
        let contract = d.join("c.docx");
        std::fs::write(&contract, "x").unwrap();
        let cfg = Config {
            scripts_dir: d.to_string_lossy().to_string(),
            ..Config::default()
        };

        // 默认 dry-run：无 --apply；names 对象 → 临时文件（返回待清理路径）
        let (args, tmp) = scaffold_args(
            &cfg,
            &json!({
                "contracts": [contract.to_string_lossy()],
                "names": { "startGame": { "in": "OfflineRoundStartIn" } }
            }),
        )
        .unwrap();
        assert!(args[0].ends_with("scaffold.py"));
        assert!(args.iter().any(|a| a == "--json"));
        assert!(!args.iter().any(|a| a == "--apply"));
        let names_file = tmp.expect("names 对象应生成临时文件");
        assert!(names_file.is_file());
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--names" && w[1] == names_file.to_string_lossy()));
        let _ = std::fs::remove_file(&names_file);

        // apply / out 透传
        let (args, tmp) = scaffold_args(
            &cfg,
            &json!({
                "contracts": [contract.to_string_lossy()], "apply": true, "out": "D:/tmp/o"
            }),
        )
        .unwrap();
        assert!(args.iter().any(|a| a == "--apply"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--out" && w[1] == "D:/tmp/o"));
        assert!(tmp.is_none());

        // 缺 contracts → 报错；脚本不存在 → 报错
        assert!(scaffold_args(&cfg, &json!({})).is_err());
        let bad = Config {
            scripts_dir: d.join("missing").to_string_lossy().to_string(),
            ..Config::default()
        };
        let err = scaffold_args(&bad, &json!({ "contracts": ["x"] }))
            .unwrap_err()
            .to_string();
        assert!(err.contains("找不到骨架脚本"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn merge_config_only_updates_given_keys() {
        let mut cfg = Config::default();
        merge_config(&mut cfg, &json!({ "repo": "D:/r", "python": "  " }));
        assert_eq!(cfg.repo, "D:/r");
        assert_eq!(cfg.python, default_python()); // 空白串忽略
        assert_eq!(cfg.jdk8, default_jdk8());
    }

    #[test]
    fn parse_result_handles_timeout_and_bad_output() {
        let out = RunOut {
            code: None,
            stdout: String::new(),
            stderr: "slow".into(),
            timed_out: true,
        };
        let v = parse_result(out, "junit_run", 25).unwrap();
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().contains("超时"));
        let out = RunOut {
            code: Some(2),
            stdout: "not json".into(),
            stderr: "boom".into(),
            timed_out: false,
        };
        assert!(parse_result(out, "contract_gate", 25).is_err());
        let out = RunOut {
            code: Some(1),
            stdout: "{\"ok\":false}".into(),
            stderr: String::new(),
            timed_out: false,
        };
        assert_eq!(parse_result(out, "contract_gate", 25).unwrap()["ok"], false);
    }
}
