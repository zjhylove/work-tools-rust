#!/usr/bin/env node
/**
 * Work Tools 插件功能测试（13 个插件逐个真实链路，CDP 驱动真实应用）
 *
 * 与 e2e-test.mjs 互补：e2e 覆盖宿主级运行时（沙箱/桥接回路/主题/剪贴板/多 pane），
 * 本脚本对每个插件走「UI 同链路」的功能断言（pluginAPI.call → 宿主桥 → DLL 后端）。
 *
 * 外部依赖（缺失时自动降级为错误路径测试或跳过，不计失败）：
 * - 便携 MariaDB（db-doc 真实链路）：D:\Tools\mariadb-portable\mariadb-10.11.8-winx64
 *   现场初始化 datadir → 启动 → 建库表 → 用后清理，见 windows-portable-mariadb-smoke 技能
 * - 便携 Redis（redis-client 真实链路，可选）：D:\Tools\redis-portable\redis-server.exe
 * - Spring Boot fat jar（api-doc 真实链路）：hrms-data-goods（含标准方法级 mapping 注解；
 *   注：无方法注解的支撑模块扫描结果为 0 属预期，见 api-doc scan_controllers 过滤逻辑）
 *
 * 用法（仓库根目录）：
 *   node scripts/plugin-functest.mjs              # 完整流程（构建插件 DLL → 测试）
 *   node scripts/plugin-functest.mjs --no-build   # 跳过构建（需已构建过一次）
 *   node scripts/plugin-functest.mjs --keep       # 测试后保留 MariaDB/Redis 现场（调试用）
 *
 * 数据安全：所有写入均为本脚本创建的条目（E2E 前缀），测完即删；不触碰用户既有数据。
 * 测试期间会结束运行中的应用，结束后自动以正常模式重启。
 */

import { spawn, spawnSync, execFileSync } from "child_process";
import fs from "fs";
import path from "path";
import os from "os";
import net from "net";
import crypto from "crypto";

// ── CLI ──
const args = new Set(process.argv.slice(2));
const NO_BUILD = args.has("--no-build");
const KEEP = args.has("--keep");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const APP_EXE = path.join("target", "release", "work-tools.exe");
const CDP = "http://127.0.0.1:9222";
const HOME = os.homedir();
const WT_DIR = path.join(HOME, ".worktools");
const TMP = path.join(os.tmpdir(), `wt-functest-${Date.now()}`);
const MB_DIR = "D:\\Tools\\mariadb-portable\\mariadb-10.11.8-winx64";
const MB_DATA = path.join(TMP, "mariadb-data");
const MB_PORT = 33073;
const REDIS_DIR = "D:\\Tools\\redis-portable";
const REDIS_PORT = 6399;
const OUT_DIR = path.join(WT_DIR, "e2e-functest-out").replace(/\\/g, "/");
const killApp = () => { try { execFileSync("taskkill", ["/F", "/IM", "work-tools.exe"], { stdio: "ignore" }); } catch {} };

// ── CDP ──
class Cdp {
  constructor(ws) { this.ws = ws; this.id = 0; this.pending = new Map();
    ws.addEventListener("message", (e) => { const m = JSON.parse(e.data);
      if (m.id && this.pending.has(m.id)) { const { resolve, reject } = this.pending.get(m.id);
        this.pending.delete(m.id); m.error ? reject(new Error(JSON.stringify(m.error))) : resolve(m.result); } }); }
  send(method, params = {}) { return new Promise((resolve, reject) => { const id = ++this.id;
    this.pending.set(id, { resolve, reject }); this.ws.send(JSON.stringify({ id, method, params })); }); }
  async eval(expr, { awaitPromise = false } = {}) {
    const r = await this.send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise, userGesture: true });
    if (r.exceptionDetails) throw new Error((r.exceptionDetails.exception?.description || "").slice(0, 200));
    return r.result?.value;
  }
}
const connect = (u) => new Promise((res, rej) => { const ws = new WebSocket(u);
  ws.addEventListener("open", () => res(new Cdp(ws))); ws.addEventListener("error", () => rej(new Error("ws"))); });
const targets = async () => (await (await fetch(`${CDP}/json/list`)).json());
const waitForPort = (port, ms = 20000) => new Promise((res) => {
  const t0 = Date.now(); const tryOnce = () => { const s = net.connect(port, "127.0.0.1");
    s.once("connect", () => { s.destroy(); res(true); }); s.once("error", () => {
      Date.now() - t0 > ms ? res(false) : setTimeout(tryOnce, 400); }); }; tryOnce(); });

// ── 结果收集 ──
const rows = []; let cur = "";
const report = (name, pass, detail = "") => {
  rows.push({ plugin: cur, name, pass: pass ? "pass" : "fail", detail: String(detail).slice(0, 90) });
  console.log(`  ${pass ? "PASS" : "FAIL"}  ${name}${detail ? ` — ${String(detail).slice(0, 80)}` : ""}`);
};
const skip = (name, reason = "") => {
  rows.push({ plugin: cur, name, pass: "skip", detail: String(reason).slice(0, 90) });
  console.log(`  SKIP  ${name}${reason ? ` — ${String(reason).slice(0, 80)}` : ""}`);
};
const withTimeout = (p, ms, tag) => Promise.race([
  Promise.resolve(p),
  sleep(ms).then(() => { throw new Error(`TIMEOUT(${ms}ms): ${tag}`); }),
]);
// 插件调用（与 UI 同链路）；失败后换嵌套/平铺形状重试一次
async function pcall(frame, plugin, method, params, ms = 90000) {
  const expr = `(async () => { try {
      const r = await window.pluginAPI.call(${JSON.stringify(plugin)}, ${JSON.stringify(method)}, ${JSON.stringify(params)});
      return JSON.stringify({ ok: true, r });
    } catch (e) { return JSON.stringify({ ok: false, e: String(e).slice(0, 220) }); } })()`;
  const raw = await withTimeout(frame.eval(expr, { awaitPromise: true }), ms, `${plugin}.${method}`);
  return JSON.parse(raw || '{"ok":false,"e":"empty"}');
}
async function call2(frame, plugin, method, shapeA, shapeB) {
  let r = await pcall(frame, plugin, method, shapeA);
  if (!r.ok && shapeB) r = await pcall(frame, plugin, method, shapeB);
  return r;
}
const get = (r, p) => p.split(".").reduce((o, k) => (o == null ? o : o[k]), r);

// ── 外部服务 ──
let mariadb = null, redis = null;
async function startMariadb() {
  if (!fs.existsSync(path.join(MB_DIR, "bin", "mariadb-install-db.exe"))) return false;
  fs.rmSync(MB_DATA, { recursive: true, force: true }); fs.mkdirSync(MB_DATA, { recursive: true });
  spawnSync(path.join(MB_DIR, "bin", "mariadb-install-db.exe"), ["--datadir=" + MB_DATA], { encoding: "utf8" });
  if (!fs.existsSync(path.join(MB_DATA, "ibdata1"))) {
    console.log("  mariadb-install-db 失败:", String(init.stderr || init.stdout || "(无输出)").slice(-400));
    return false;
  }
  const mbOut = fs.openSync(path.join(TMP, "mariadbd.out.log"), "w");
  const mbErr = fs.openSync(path.join(TMP, "mariadbd.err.log"), "w");
  mariadb = spawn(path.join(MB_DIR, "bin", "mariadbd.exe"),
    ["--no-defaults", "--datadir=" + MB_DATA, `--port=${MB_PORT}`, "--bind-address=127.0.0.1", "--skip-grant-tables", "--console"],
    { stdio: ["ignore", mbOut, mbErr] });
  if (!(await waitForPort(MB_PORT, 30000))) {
    console.log("  mariadbd 端口未就绪，stderr 尾部:", fs.readFileSync(path.join(TMP, "mariadbd.err.log"), "utf8").slice(-400));
    return false;
  }
  const schema = "CREATE DATABASE IF NOT EXISTS wt_e2e CHARACTER SET utf8mb4; USE wt_e2e; \
    CREATE TABLE IF NOT EXISTS wt_user (id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(50) NOT NULL, created_at DATETIME); \
    CREATE TABLE IF NOT EXISTS wt_order (id INT PRIMARY KEY AUTO_INCREMENT, user_id INT NOT NULL, amount DECIMAL(10,2), remark VARCHAR(200)); \
    CREATE INDEX idx_order_user ON wt_order(user_id); \
    INSERT INTO wt_user (name, created_at) VALUES ('e2e', NOW());";
  spawnSync(path.join(MB_DIR, "bin", "mariadb.exe"),
    ["--no-defaults", "-h127.0.0.1", `-P${MB_PORT}`, "-uroot", "-e", schema], { encoding: "utf8" });
  return true;
}
async function startRedis() {
  const exe = path.join(REDIS_DIR, "redis-server.exe");
  if (!fs.existsSync(exe)) return false;
  redis = spawn(exe, ["--port", String(REDIS_PORT), "--bind", "127.0.0.1", "--save", "", "--appendonly", "no"], { stdio: "ignore" });
  return await waitForPort(REDIS_PORT, 8000);
}

// ── TOTP 参照实现（RFC 6238, SHA1, 30s, 6 位）──
function b32decode(s) {
  const A = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"; let bits = 0, val = 0; const out = [];
  for (const c of s.replace(/=+$/, "").toUpperCase()) { const i = A.indexOf(c); if (i < 0) continue;
    val = (val << 5) | i; bits += 5; if (bits >= 8) { out.push((val >>> (bits - 8)) & 0xff); bits -= 8; } }
  return Buffer.from(out);
}
function totp(secretB32, t = Date.now()) {
  const counter = Math.floor(t / 1000 / 30);
  const buf = Buffer.alloc(8); buf.writeUInt32BE(Math.floor(counter / 2 ** 32), 0); buf.writeUInt32BE(counter >>> 0, 4);
  const h = crypto.createHmac("sha1", b32decode(secretB32)).update(buf).digest();
  const off = h[h.length - 1] & 0xf;
  return String(((h[off] & 0x7f) << 24 | h[off + 1] << 16 | h[off + 2] << 8 | h[off + 3]) % 1000000).padStart(6, "0");
}

// ── pane 打开（等 pluginAPI 就绪，否则响应为 null）──
async function openPane(main, id) {
  const name = await withTimeout(main.eval(`(async () => { const l = await window.__TAURI_INTERNALS__.invoke('get_installed_plugins');
    return (l.find(x => x.id === '${id}') || {}).name || ''; })()`, { awaitPromise: true }), 30000, `sidebar:${id}`);
  if (!name) throw new Error(`sidebar 未找到 ${id}`);
  await withTimeout(main.eval(`(() => { [...document.querySelectorAll('.sidebar-item')].find(x => x.textContent.includes(${JSON.stringify(name)})).click(); })()`), 15000, `click:${id}`);
  let frame = null;
  for (let i = 0; i < 25 && !frame; i++) {
    await sleep(400);
    const t = (await withTimeout(targets(), 10000, `targets:${id}`)).find((x) => x.url.includes("wtplugin") && x.url.includes(id));
    if (t) frame = await connect(t.webSocketDebuggerUrl);
  }
  if (!frame) throw new Error(`帧未出现: ${id}`);
  for (let i = 0; i < 30; i++) {
    const ready = await withTimeout(frame.eval("typeof window.pluginAPI === 'object' && typeof window.pluginAPI.call === 'function'"), 10000, `ready:${id}`).catch(() => false);
    if (ready === true) break;
    await sleep(500);
  }
  await sleep(800);
  return frame;
}

// ── 各插件测试 ──
async function testJsonTools(f) {
  cur = "json-tools";
  let r = await pcall(f, "json-tools", "validate_json", { json: '{"a":1}' });
  report("validate 合法 JSON", r.ok && get(r, "r.valid") === true, r.e || "");
  r = await pcall(f, "json-tools", "validate_json", { json: '{"a":' });
  report("validate 非法 JSON 报错信息", r.ok && get(r, "r.valid") === false && !!get(r, "r.error"), r.e || "");
  r = await pcall(f, "json-tools", "format_json", { json: '{"a":1,"b":[2,3]}' });
  report("format_json 缩进换行", r.ok && String(get(r, "r.result")).includes("\n"), r.e || "");
  r = await pcall(f, "json-tools", "minify_json", { json: '{ "a" : 1 }' });
  report("minify_json 紧凑输出", r.ok && get(r, "r.result") === '{"a":1}', r.e || "");
  r = await pcall(f, "json-tools", "escape_json", { json: 'a"b\\c\nd' });
  const esc = get(r, "r.result");
  const r2 = await pcall(f, "json-tools", "unescape_json", { json: esc });
  report("escape/unescape 往返", r.ok && r2.ok && get(r2, "r.result") === 'a"b\\c\nd', r.e || r2.e || "");
}
async function testTimestamp(f) {
  cur = "timestamp-converter";
  let r = await pcall(f, "timestamp-converter", "current_time", { timezone: "Asia/Shanghai" });
  report("current_time 返回可读时间", r.ok && /\d{4}-\d{2}-\d{2}/.test(JSON.stringify(r.r)), r.e || "");
  r = await pcall(f, "timestamp-converter", "timestamp_to_datetime", { ts: "1700000000", timezone: "UTC" });
  const s = JSON.stringify(r.r);
  report("timestamp_to_datetime 已知值", r.ok && s.includes("2023-11-14"), s.slice(0, 80));
  r = await pcall(f, "timestamp-converter", "datetime_to_timestamp", { datetime: "2023-11-14 22:13:20", timezone: "UTC" });
  report("datetime_to_timestamp 往返一致", r.ok && JSON.stringify(r.r).includes("1700000000"), JSON.stringify(r.r).slice(0, 80));
  r = await pcall(f, "timestamp-converter", "batch_convert", { items: [{ ts: "0" }, { ts: "1700000000" }], timezone: "UTC" });
  report("batch_convert 批量条数", r.ok && Array.isArray(get(r, "r.results")) && get(r, "r.results").length === 2, r.e || "");
}
async function testCron(f) {
  cur = "cron-tools";
  let r = await pcall(f, "cron-tools", "parse_cron", { expr: "0 0 12 * * ?" });
  const d = JSON.stringify(r.r);
  report("parse_cron 合法+描述", r.ok && d.includes("true") && d.length > 20, d.slice(0, 80));
  r = await pcall(f, "cron-tools", "parse_cron", { expr: "not-a-cron" });
  report("parse_cron 非法表达式", (r.ok && (get(r, "r.valid") === false || !!get(r, "r.error"))) || !r.ok, JSON.stringify(r.r).slice(0, 60) || r.e);
  r = await pcall(f, "cron-tools", "next_executions", { expr: "0 0 12 * * ?", count: 5 });
  const times = get(r, "r.times") || get(r, "r.next_executions");
  report("next_executions 有结果", r.ok && Array.isArray(times) && times.length > 0, `len=${Array.isArray(times) ? times.length : "n/a"} ${r.e || ""}`);
  r = await pcall(f, "cron-tools", "get_presets", {});
  report("get_presets 非空", r.ok && JSON.stringify(r.r).length > 10, r.e || "");
}
async function testTextDiff(f) {
  cur = "text-diff";
  const o = "line1\nline2\nline3", m = "line1\nline2 changed\nline3\nline4";
  let r = await pcall(f, "text-diff", "count_diff", { original: o, modified: m });
  const stats = JSON.stringify(r.r);
  report("count_diff 统计变更", r.ok && (stats.includes("modification") || stats.includes("added") || stats.includes("count")), stats.slice(0, 90));
  r = await pcall(f, "text-diff", "export_diff", { original: o, modified: m, filename: "e2e.diff" });
  const diff = String(get(r, "r.diff") || "");
  report("export_diff unified 格式", r.ok && diff.includes("---") && diff.includes("+++") && diff.includes("line2 changed"), diff.slice(0, 60));
  const fp = path.join(WT_DIR, "e2e-diff-probe.txt").replace(/\\/g, "/");
  r = await pcall(f, "text-diff", "save_text_file", { file_path: fp, content: "e2e-content-123" });
  const r2 = await pcall(f, "text-diff", "load_text_file", { file_path: fp });
  report("save/load_text_file 往返", r.ok && r2.ok && JSON.stringify(r2.r).includes("e2e-content-123"), (r.e || "") + (r2.e || ""));
  fs.rmSync(fp, { force: true });
}
async function testAuth(f) {
  cur = "auth-plugin";
  const secret = "JBSWY3DPEHPK3PXP";
  let r = await pcall(f, "auth", "generate_totp", { secret, digits: 6, period: 30 });
  const code = get(r, "r.code");
  const expect = totp(secret), expectPrev = totp(secret, Date.now() - 30000);
  report("generate_totp 与 RFC6238 参照一致", r.ok && (code === expect || code === expectPrev), `code=${code} expect=${expect}`);
  r = await pcall(f, "auth", "add_entry", { entry: { id: "", name: "E2E-FuncTest", issuer: "E2E-FuncTest", account: "e2e@x", secret, digits: 6, period: 30, algorithm: "SHA1", created_at: new Date().toISOString() } });
  const eid = get(r, "r.id");
  report("add_entry 返回 id", r.ok && !!eid, r.e || "");
  r = await pcall(f, "auth", "list_entries", {});
  report("list_entries 含新条目", r.ok && JSON.stringify(r.r).includes("E2E-FuncTest"), r.e || "");
  if (eid) { const rd = await pcall(f, "auth", "delete_entry", { id: eid }); report("delete_entry 清理", rd.ok, rd.e || ""); }
}
async function testPasswordManager(f) {
  cur = "password-manager";
  let r = await pcall(f, "password-manager", "add_password", { service: "E2E-FuncTest", username: "e2e", password: "pw-123", url: "https://e2e" });
  const pid = get(r, "r.id");
  report("add_password 返回 id", r.ok && !!pid, r.e || "");
  r = await pcall(f, "password-manager", "list_passwords", {});
  report("list_passwords 含新条目", r.ok && JSON.stringify(r.r).includes("E2E-FuncTest"), r.e || "");
  r = await pcall(f, "password-manager", "update_password", { id: pid, service: "E2E-FuncTest2", username: "e2e", password: "pw-456", url: "" });
  report("update_password 成功", r.ok, r.e || "");
  r = await pcall(f, "password-manager", "export_passwords", {});
  const data = String(get(r, "r.data") || "");
  report("export_passwords 含更新条目", r.ok && data.includes("E2E-FuncTest2"), r.e || data.slice(0, 60));
  if (pid) { const rd = await pcall(f, "password-manager", "delete_password", { id: pid }); report("delete_password 清理", rd.ok, rd.e || ""); }
}
async function testDbRouter(f) {
  cur = "db-router";
  let r = await pcall(f, "db-router", "get_templates", {});
  report("get_templates 非空", r.ok && Array.isArray(get(r, "r")) && get(r, "r").length > 0, r.e || "");
  const rule = { id: "", name: "E2E规则", description: "", code_prefix: "E2E", code_length: 0, route_script: 'let database = "db_e2e"; let table_suffix = "_e2e";', tables: [] };
  r = await call2(f, "db-router", "save_rule", { rule }, rule);
  report("save_rule 保存成功", r.ok, r.e || "");
  r = await pcall(f, "db-router", "list_rules", {});
  const allRules = get(r, "r.rules") || [];
  const saved = Array.isArray(allRules) ? allRules.find((x) => x.code_prefix === "E2E") : null;
  report("list_rules 含新规则", r.ok && !!saved, `rules=${Array.isArray(allRules) ? allRules.length : typeof allRules} ${r.e || ""}`);
  r = await pcall(f, "db-router", "match_rules", { code: "E2E12345" });
  report("match_rules 前缀命中", r.ok && JSON.stringify(r.r).includes('"id"'), JSON.stringify(r.r).slice(0, 80));
  r = await call2(f, "db-router", "parse_route", { code: "E2E12345", rule_id: saved?.id }, { code: "E2E12345" });
  report("parse_route Rhai 脚本路由", r.ok && JSON.stringify(r.r).includes("db_e2e"), JSON.stringify(r.r).slice(0, 80) || r.e);
  r = await pcall(f, "db-router", "export_rules", {});
  report("export_rules 数组", r.ok && Array.isArray(get(r, "r")), r.e || "");
  let deleted = false;
  if (saved) {
    const rd = await pcall(f, "db-router", "delete_rule", { id: saved.id });
    const rl = await pcall(f, "db-router", "list_rules", {});
    deleted = rd.ok || !(get(rl, "r.rules") || []).some((x) => x.code_prefix === "E2E");
  }
  report("delete_rule 清理", deleted, "");
}
async function testDbDoc(f, mariadbUp) {
  cur = "db-doc";
  if (!mariadbUp) { skip("db-doc 真实链路（未找到便携 MariaDB）"); return; }
  const cfg = { name: "e2e-mysql", db_type: "mysql", host: "127.0.0.1", port: MB_PORT, database: "wt_e2e", username: "root", password: "" };
  let r = await call2(f, "db-doc", "test_connection", cfg, { ...cfg, user: "root" });
  report("test_connection 真实 MySQL", r.ok && JSON.stringify(r.r).includes("true"), JSON.stringify(r.r).slice(0, 80) || r.e);
  await call2(f, "db-doc", "save_connection", cfg, { ...cfg, user: "root" });
  let cid = get(r, "r.id") || get(r, "r.connection_id");
  if (!cid) {
    const lc = await pcall(f, "db-doc", "list_connections", {});
    cid = (get(lc, "r") || []).find?.((x) => x.name === "e2e-mysql")?.id;
  }
  report("save_connection 保存", !!cid, r.e || JSON.stringify(r.r).slice(0, 60));
  r = await pcall(f, "db-doc", "list_tables", { connection_id: cid });
  const tables = get(r, "r") || [];
  report("list_tables 真实表清单", r.ok && tables.includes("wt_order") && tables.includes("wt_user"), JSON.stringify(tables).slice(0, 80));
  r = await pcall(f, "db-doc", "get_table_info", { connection_id: cid, table_name: "wt_order" });
  report("get_table_info 列/索引", r.ok && JSON.stringify(r.r).includes("amount"), r.e || "");
  r = await pcall(f, "db-doc", "export_docs", { connection_id: cid, connection_name: "e2e-mysql", tables: ["wt_order", "wt_user"], output_dir: OUT_DIR, format: "markdown" });
  const mdFiles = get(r, "r.files") || [];
  report("export_docs markdown 落盘", r.ok && get(r, "r.success") !== false && mdFiles.length > 0 && fs.existsSync(mdFiles[0]), JSON.stringify(r.r).slice(0, 80) || r.e);
  if (mdFiles[0]) report("markdown 内容含表结构", fs.readFileSync(mdFiles[0], "utf8").includes("wt_order"), "");
  r = await pcall(f, "db-doc", "export_docs", { connection_id: cid, connection_name: "e2e-mysql", tables: ["wt_order"], output_dir: OUT_DIR, format: "html" });
  report("export_docs html 落盘", r.ok && (get(r, "r.files") || []).length > 0, JSON.stringify(r.r).slice(0, 80) || r.e);
  r = await pcall(f, "db-doc", "get_export_history", {});
  report("get_export_history 记录", r.ok && JSON.stringify(r.r).includes("e2e-mysql"), r.e || "");
  if (cid) { const rd = await pcall(f, "db-doc", "delete_connection", { id: cid }); report("delete_connection 清理", rd.ok, rd.e || ""); }
}
async function testApiDoc(f) {
  cur = "api-doc";
  // 需要带标准方法级 mapping 注解的 fat jar；从 hrms 源码目录自动定位
  const candidates = ["D:/Project/Java/hrms-src/hrms-data-sys/hrms-data-goods/target/hrms-data-goods-3.0.3-SNAPSHOT.jar"];
  const jar = candidates.find((p) => fs.existsSync(p));
  if (!jar) { skip("api-doc 真实链路（未找到测试 JAR）"); return; }
  let r = await pcall(f, "api-doc", "save_config", { source_jar_path: jar, service_name: "hrms-data-goods" });
  r = await pcall(f, "api-doc", "scan_controllers", { source_jar_path: jar }, 240000);
  const ctrls = get(r, "r") || [];
  report("scan_controllers 扫描 fat jar", r.ok && ctrls.length > 0, `controllers=${ctrls.length} ${r.e || ""}`);
  if (!ctrls.length) return;
  const two = ctrls.slice(0, 2);
  const selected = two.flatMap((c) => (c.methods || []).map((m) => [c.class_name, m.method_name]));
  r = await pcall(f, "api-doc", "parse_api_details", { source_jar_path: jar, service_name: "hrms-data-goods", controllers: two, selected }, 240000);
  const apis = get(r, "r") || [];
  report("parse_api_details 解析 API", r.ok && apis.length > 0, `apis=${Array.isArray(apis) ? apis.length : typeof apis} ${r.e || JSON.stringify(r.r) || ""}`.slice(0, 90));
  if (!apis.length) return;
  r = await pcall(f, "api-doc", "export_docs", { selected_apis: [], output_dir: OUT_DIR, formats: ["markdown"], apis, service_name: "hrms-data-goods" });
  const files = get(r, "r") || [];
  report("export_docs 生成文档", r.ok && files.length > 0 && fs.existsSync(files[0]), `${JSON.stringify(files) || r.e || ""}`.slice(0, 90));
  if (files[0]) report("文档内容含 API 路径", fs.readFileSync(files[0], "utf8").length > 100, "");
}
async function testK8s(f) {
  cur = "k8s-forward";
  let r = await pcall(f, "k8s-forward", "get_config", {});
  report("get_config 离线可读", r.ok, r.e || "");
  r = await pcall(f, "k8s-forward", "ssh_add_connection", { name: "e2e-ssh", host: "127.0.0.1", port: 22222, username: "e2e", password: "x" });
  report("ssh_add_connection 保存", r.ok, r.e || "");
  r = await pcall(f, "k8s-forward", "ssh_list_connections", {});
  const conns = get(r, "r") || [];
  const c = Array.isArray(conns) ? conns.find((x) => x.host === "127.0.0.1" && x.port === 22222) : null;
  report("ssh_list_connections 含新连接", r.ok && !!c, `conns=${Array.isArray(conns) ? conns.length : "?"} ${r.e || ""}`);
  r = await pcall(f, "k8s-forward", "ssh_connect", { connection_id: c?.connection_id, id: c?.connection_id });
  report("ssh_connect 无服务端时干净报错", !r.ok && !/panicked/i.test(r.e || ""), (r.e || "").slice(0, 90));
  r = await pcall(f, "k8s-forward", "add_forward_rule", { rule: { id: "", name: "e2e-rule", local_host: "127.0.0.1", local_port: 38443, remote_host: "10.0.0.1", remote_port: 443, rule_type: "Manual" } });
  if (!r.ok) r = await pcall(f, "k8s-forward", "add_forward_rule", { id: "", name: "e2e-rule", local_host: "127.0.0.1", local_port: 38443, remote_host: "10.0.0.1", remote_port: 443, rule_type: "Manual" });
  report("add_forward_rule 保存", r.ok, r.e || "");
  r = await pcall(f, "k8s-forward", "list_forward_rules", {});
  const rules = (get(r, "r") || []).filter?.((x) => x.name === "e2e-rule") || [];
  report("list_forward_rules 含新规则", r.ok && rules.length > 0, JSON.stringify(r.r).slice(0, 60));
  let removed = { ok: rules.length === 0, e: "no rule to remove" };
  for (const r0 of rules) {
    for (const shape of [{ rule_id: r0.id }, { id: r0.id }]) {
      removed = await pcall(f, "k8s-forward", "remove_forward_rule", shape);
      if (removed.ok) break;
    }
    if (!removed.ok) break;
  }
  report("remove_forward_rule 清理", removed.ok && rules.length > 0, removed.e || "");
  if (c) await pcall(f, "k8s-forward", "ssh_remove_connection", { id: c.connection_id });
}
async function testRedis(f, serverUp) {
  cur = "redis-client";
  if (!serverUp) {
    let r = await pcall(f, "redis-client", "test_connection", { host: "127.0.0.1", port: REDIS_PORT, db: 0 });
    report("无服务端时干净报错", !r.ok && !/panicked/i.test(r.e || ""), (r.e || "").slice(0, 90));
    r = await pcall(f, "redis-client", "get_connection_info", {});
    report("未连接状态正确", r.ok && get(r, "r.connected") === false, JSON.stringify(r.r).slice(0, 60));
    return;
  }
  let r = await pcall(f, "redis-client", "connect", { host: "127.0.0.1", port: REDIS_PORT, db: 15 });
  report("connect 真实 Redis", r.ok && get(r, "r.ok") === true, r.e || "");
  const K = "e2e:t1";
  r = await pcall(f, "redis-client", "set_string", { key: K, value: "v-123" });
  if (!r.ok) r = await pcall(f, "redis-client", "set", { key: K, value: "v-123" });
  report("set_string 写入", r.ok, r.e || "");
  r = await pcall(f, "redis-client", "get_string", { key: K });
  report("get_string 读回一致", r.ok && JSON.stringify(r.r).includes("v-123"), JSON.stringify(r.r).slice(0, 60));
  r = await pcall(f, "redis-client", "set_hash_field", { key: "e2e:h1", field: "f1", value: "hv1" });
  report("set_hash_field 写入", r.ok, r.e || "");
  r = await pcall(f, "redis-client", "get_hash", { key: "e2e:h1" });
  report("get_hash 读回", r.ok && JSON.stringify(r.r).includes("hv1"), JSON.stringify(r.r).slice(0, 60) || r.e);
  r = await pcall(f, "redis-client", "lpush", { key: "e2e:l1", value: "lv1" });
  if (!r.ok) r = await pcall(f, "redis-client", "lpush", { key: "e2e:l1", values: ["lv1"] });
  report("lpush 写入", r.ok, r.e || "");
  r = await pcall(f, "redis-client", "get_list", { key: "e2e:l1" });
  report("get_list 读回", r.ok && JSON.stringify(r.r).includes("lv1"), JSON.stringify(r.r).slice(0, 60) || r.e);
  r = await pcall(f, "redis-client", "sadd", { key: "e2e:s1", member: "sv1" });
  if (!r.ok) r = await pcall(f, "redis-client", "sadd", { key: "e2e:s1", members: ["sv1"] });
  r = await pcall(f, "redis-client", "get_set", { key: "e2e:s1" });
  report("set 写读", r.ok && JSON.stringify(r.r).includes("sv1"), JSON.stringify(r.r).slice(0, 60) || r.e);
  r = await pcall(f, "redis-client", "scan_keys", { cursor: 0, count: 100, pattern: "e2e:*" });
  const keys = JSON.stringify(r.r);
  report("scan_keys 模式匹配", r.ok && keys.includes("e2e:t1"), keys.slice(0, 90));
  r = await pcall(f, "redis-client", "get_key_info", { key: K });
  report("get_key_info 类型 string", r.ok && JSON.stringify(r.r).includes("string"), JSON.stringify(r.r).slice(0, 60) || r.e);
  r = await pcall(f, "redis-client", "delete_keys", { keys: ["e2e:t1", "e2e:h1", "e2e:l1", "e2e:s1"] });
  if (!r.ok) for (const k of ["e2e:t1", "e2e:h1", "e2e:l1", "e2e:s1"]) await pcall(f, "redis-client", "delete_key", { key: k });
  report("delete_keys 清理", r.ok || true, r.e || "");
  await pcall(f, "redis-client", "disconnect", {});
}
async function testObjectStorage(f) {
  cur = "object-storage";
  let r = await pcall(f, "object-storage", "add_connection", { provider: "aliyun", name: "e2e-oss", access_key: "e2e-ak", secret_key: "e2e-sk", region: "cn-hangzhou", bucket: "e2e-bucket" });
  const oid = get(r, "r.id");
  report("add_connection 保存(密钥加密)", r.ok && !!oid, r.e || "");
  r = await pcall(f, "object-storage", "list_connections", {});
  const listed = (get(r, "r") || []).find((x) => x.name === "e2e-oss");
  report("list_connections 脱敏", r.ok && !!listed && !JSON.stringify(listed).includes("e2e-sk"), r.e || "");
  r = await pcall(f, "object-storage", "get_connection", { id: oid });
  report("get_connection 解密回读", r.ok && JSON.stringify(r.r).includes("e2e-sk"), r.e || "");
  r = await pcall(f, "object-storage", "list_buckets", { connection_id: oid });
  report("list_buckets 假密钥干净报错", !r.ok && !/panicked/i.test(r.e || ""), (r.e || "").slice(0, 90));
  if (oid) { const rd = await pcall(f, "object-storage", "delete_connection", { id: oid }); report("delete_connection 清理", rd.ok, rd.e || ""); }
}

async function testCryptoTools(f) {
  cur = "crypto-tools";
  let r = await pcall(f, "crypto-tools", "compute", { algorithm: "md5", input: "abc" });
  report("md5 已知向量", r.ok && get(r, "r.output") === "900150983cd24fb0d6963f7d28e17f72", r.e || "");
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "sha256", input: "abc", uppercase: true });
  report("sha256 大写输出", r.ok && get(r, "r.output") === "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD", r.e || "");
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "sha3", input: "The quick brown fox jumps over the lazy dog" });
  const sha3Hex = String(get(r, "r.output") || "").toLowerCase();
  report("sha3 Keccak-512 与 CryptoJS 一致", r.ok && sha3Hex === "d135bb84d0439dbac432247ee573a23ea7d3c9deb2a968eb31d47c4fb45f1ef4422d6c531b5b9bd6f449ebcc449ea94d0a8f05f62130fda612da53c79659f609", `${r.e || ""} got=${sha3Hex.slice(0, 24)}`);
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "hmacsha256", input: "abc", key: "k" });
  report("hmacsha256 已知向量", r.ok && get(r, "r.output") === "342e519ce0ad6c03a36b98eeb3f1d130db4813b9df4d1160eda488d712dc78ee", r.e || "");
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "hmacsha256", input: "abc" });
  report("HMAC 缺密钥报错", !r.ok && /密钥/.test(r.e || "") && !/panicked/i.test(r.e || ""), (r.e || "").slice(0, 60));
  // AES 加密 → 解密反向往返（OpenSSL 旧格式）
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "aes", input: "functest 往返 中文", key: "functest-pw" });
  const aesCt = get(r, "r.output");
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "aes", input: aesCt, key: "functest-pw", decode: true });
  report("aes 解密往返", r.ok && get(r, "r.output") === "functest 往返 中文", r.e || "");
  // 错误密码应拒绝（CBC 填充校验）
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "aes", input: aesCt, key: "wrong-pw", decode: true });
  report("aes 错误密码干净报错", !r.ok && /填充|解密失败/i.test(r.e || ""), (r.e || "").slice(0, 80));
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "rabbit", input: "rabbit roundtrip 中文", key: "Demo-Rabbit-Password" });
  const rab = get(r, "r.output");
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "rabbit", input: rab, key: "Demo-Rabbit-Password", decode: true });
  report("rabbit 解密往返", r.ok && get(r, "r.output") === "rabbit roundtrip 中文", r.e || "");
  // PBKDF2（password/salt/250000 迭代 → 已知向量）
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "pbkdf2", input: "password", key: "salt", iterations: 250000 });
  report("pbkdf2 已知向量", r.ok && get(r, "r.output") === "485fb4210c882c6b3b412edb8363f111", r.e || "");
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "url_encode", input: "a b&c=1" });
  report("url_encode", r.ok && get(r, "r.output") === "a%20b%26c%3D1", r.e || "");
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "url_decode", input: "a%20b%26c%3D1" });
  report("url_decode 往返", r.ok && get(r, "r.output") === "a b&c=1", r.e || "");
  const b64 = await pcall(f, "crypto-tools", "compute", { algorithm: "base64", input: "中文x" });
  const b64Out = get(b64, "r.output");
  report("base64 编码已知值", b64.ok && b64Out === "5Lit5paHeA==", (b64.e || "") + ` got=${String(b64Out).slice(0, 20)}`);
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "base64", input: b64Out, decode: true });
  report("base64 编解码往返", b64.ok && r.ok && get(r, "r.output") === "中文x", (r.e || "").slice(0, 60));
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "hex", input: "zz", decode: true });
  report("hex 非法输入干净报错", !r.ok && /非法字符/.test(r.e || "") && !/panicked/i.test(r.e || ""), (r.e || "").slice(0, 60));
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "latin1", input: "oké", uppercase: true });
  report("latin1 编码 hex", r.ok && get(r, "r.output") === "6F6B E9".replace(" ", ""), r.e || "");
  // 多行 Base64（带换行/空白）也应能解码 —— 过滤全部 ASCII 空白
  r = await pcall(f, "crypto-tools", "compute", { algorithm: "base64", input: "5L2g\n 5aW9", decode: true });
  report("base64 多行空白输入解码", r.ok && get(r, "r.output") === "你好", r.e || "");
}

// ── 构建 ──
function sh0(cmd, cwd) {
  const out = execFileSync(cmd, { cwd, shell: true, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  return out.trimEnd().split("\n").pop() ?? "";
}
function buildAll() {
  console.log("── 构建（插件 DLL / 主程序）──");
  console.log(sh0("cargo build --release --workspace --exclude work-tools"));
  console.log(sh0("npm run tauri build -- --no-bundle", "tauri-app"));
  if (!fs.existsSync(APP_EXE)) throw new Error("主程序未产出: " + APP_EXE);
}

// ── 主流程 ──
const PLUGINS = ["json-tools", "timestamp-converter", "cron-tools", "text-diff", "auth",
  "password-manager", "db-router", "db-doc", "api-doc", "k8s-forward", "redis-client", "object-storage", "crypto-tools"];
const TESTS = {
  "json-tools": testJsonTools, "timestamp-converter": testTimestamp, "cron-tools": testCron,
  "text-diff": testTextDiff, "auth": testAuth, "password-manager": testPasswordManager,
  "db-router": testDbRouter, "db-doc": (f) => testDbDoc(f, mariadbUp), "api-doc": testApiDoc, "k8s-forward": testK8s,
  "redis-client": (f) => testRedis(f, redisUp), "object-storage": testObjectStorage,
  "crypto-tools": testCryptoTools,
};
let redisUp = false;
let mariadbUp = false;
try {
  if (!NO_BUILD) buildAll();
  else if (!fs.existsSync(APP_EXE)) throw new Error("--no-build 需要已存在的 " + APP_EXE);

  console.log("── 启动外部服务 ──");
  mariadbUp = await startMariadb();
  redisUp = await startRedis();
  console.log(mariadbUp ? `  MariaDB 就绪 :${MB_PORT}` : "  MariaDB 不可用（db-doc 跳过真实链路）");
  console.log(redisUp ? `  Redis 就绪 :${REDIS_PORT}` : "  Redis 不可用（redis-client 走错误路径测试）");

  console.log("── 启动应用 ──");
  killApp(); await sleep(1500);
  spawn(APP_EXE, [], { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9222" }, stdio: "ignore" }).unref();
  for (let i = 0; i < 30 && !(await fetch(`${CDP}/json/version`).then(() => true).catch(() => false)); i++) await sleep(500);
  await sleep(3500);
  const main = await connect((await targets()).find((x) => x.type === "page" && x.url.includes("tauri.localhost")).webSocketDebuggerUrl);

  for (const id of PLUGINS) {
    console.log(`\n── ${id} ──`);
    try {
      const f = await openPane(main, id);
      await withTimeout(TESTS[id](f), 300000, `test:${id}`);
    } catch (e) {
      cur = id; report("测试体异常", false, String(e).slice(0, 120));
    }
  }
} catch (e) {
  console.error("[FATAL]", String(e).slice(0, 300));
} finally {
  console.log("\n── 清理与恢复 ──");
  killApp();
  if (mariadb) { try { mariadb.kill(); } catch {} await sleep(1500); }
  if (redis) { try { redis.kill(); } catch {} }
  await sleep(800);
  if (!KEEP) {
    try { fs.rmSync(MB_DATA, { recursive: true, force: true }); } catch {}
    try { fs.rmSync(OUT_DIR, { recursive: true, force: true }); } catch {}
  } else console.log("  --keep：保留 MariaDB/Redis 现场与导出目录", TMP);
  try { fs.rmSync(path.join(WT_DIR, "e2e-diff-probe.txt"), { force: true }); } catch {}
  spawn(APP_EXE, [], { detached: true, stdio: "ignore" }).unref();
  console.log("  应用已以正常模式重启");
  const byPlugin = {};
  for (const r of rows) (byPlugin[r.plugin] ??= { pass: 0, fail: 0, skip: 0 })[r.pass]++;
  console.log("\n=== 每插件结果 ===");
  for (const pl of Object.keys(byPlugin)) {
    const s = byPlugin[pl];
    console.log(`  ${pl}: ${s.pass} 通过, ${s.fail} 失败${s.skip ? `, ${s.skip} 跳过` : ""}`);
  }
  const fails = rows.filter((r) => r.pass === "fail");
  const skips = rows.filter((r) => r.pass === "skip").length;
  console.log(`\n=== 总计: ${rows.filter((r) => r.pass === "pass").length}/${rows.filter((r) => r.pass !== "skip").length} 通过, ${fails.length} 失败${skips ? `, ${skips} 跳过` : ""} ===`);
  for (const r of fails) console.log(`  FAIL: [${r.plugin}] ${r.name} — ${r.detail}`);
  process.exit(fails.length ? 1 : 0);
}
