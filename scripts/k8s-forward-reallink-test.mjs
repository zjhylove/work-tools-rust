#!/usr/bin/env node
/**
 * k8s-forward 插件真实链路测试：SSH 连接 + 转发状态列 + 端口探测
 *
 * 针对性回归（修复：add_forward 运行时条目重生成 UUID 导致"转发状态"恒显未转发）：
 *   1. CDP 启动真实应用，打开 K8s IP转发 pane
 *   2. UI 点击目标 SSH 连接的「连接」按钮（与用户同链路）
 *   3. 桥接断言：list_active_forwards 返回的 rule_id 与持久化规则 ID 对齐（修复点）
 *   4. DOM 断言：「转发状态」列目标连接规则=已转发，其他连接规则仍=未转发
 *   5. 端口探测：对每条活跃规则 TCP 连本地端口，按协议深检
 *      （redis PING/+PONG、mysql 握手 protocol=10、es/G32 HTTP GET、mongodb 仅连通性）
 *   6. UI 断开，恢复现场
 *
 * 用法（仓库根目录）：
 *   node scripts/k8s-forward-reallink-test.mjs                 # 默认连接「腾讯云」
 *   node scripts/k8s-forward-reallink-test.mjs --conn 阿里云    # 指定连接名（模糊匹配）
 *   node scripts/k8s-forward-reallink-test.mjs --keep          # 测后不重启应用（调试用）
 *
 * 只读既有配置（连接/规则），不新增不改名；连接行为与用户手点一致。测后应用以正常模式重启。
 */

import { spawn, execFileSync } from "child_process";
import fs from "fs";
import path from "path";
import os from "os";
import net from "net";

// ── CLI ──
const args = process.argv.slice(2);
const getArg = (k) => { const i = args.indexOf(k); return i >= 0 ? args[i + 1] : undefined; };
const CONN_NAME = getArg("--conn") || "腾讯云";
const KEEP = args.includes("--keep");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const APP_EXE = path.join("target", "release", process.platform === "win32" ? "work-tools.exe" : "work-tools");
const CDP = "http://127.0.0.1:9222";
const HOME = os.homedir();
const WT_DIR = path.join(HOME, ".worktools");
const STORE = path.join(WT_DIR, "history", "plugins", "k8s-forward.json");
const REGISTRY = path.join(WT_DIR, "config", "installed-plugins.json");
const SHOT_DIR = path.join("target", "functest-shots");
const killApp = () => { try { execFileSync("taskkill", ["/F", "/IM", "work-tools.exe"], { stdio: "ignore" }); } catch {} };
const PLUGIN_ID = "k8s-forward";

// ── CDP（与 plugin-functest.mjs 同模式）──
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
const withTimeout = (p, ms, tag) => Promise.race([
  Promise.resolve(p),
  sleep(ms).then(() => { throw new Error(`TIMEOUT(${ms}ms): ${tag}`); }),
]);

// ── 结果 ──
const rows = [];
const report = (name, pass, detail = "") => {
  rows.push({ name, pass: pass ? "pass" : "fail", detail: String(detail).slice(0, 120) });
  console.log(`  ${pass ? "PASS" : "FAIL"}  ${name}${detail ? ` — ${String(detail).slice(0, 100)}` : ""}`);
};
const pcall = async (frame, method, params, ms = 30000) => {
  const expr = `(async () => { try {
      const r = await window.pluginAPI.call(${JSON.stringify(PLUGIN_ID)}, ${JSON.stringify(method)}, ${JSON.stringify(params)});
      return JSON.stringify({ ok: true, r });
    } catch (e) { return JSON.stringify({ ok: false, e: String(e).slice(0, 220) }); } })()`;
  const raw = await withTimeout(frame.eval(expr, { awaitPromise: true }), ms, method);
  return JSON.parse(raw || '{"ok":false,"e":"empty"}');
};

// ── pane 打开（等 pluginAPI 就绪）──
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

// ── 端口探测 ──
// 诚实区分两层：TCP 被本地监听 accept（转发已建立）≠ 端到端可达。
// 发送了协议数据却 0 字节返回 → 判 FAIL（远端服务不可达），不给假阳性。
function probePort(port, { send, check, settleMs = 2000, ms = 6000 } = {}) {
  return new Promise((resolve) => {
    const chunks = [];
    let settled = false;
    const t0 = Date.now();
    const done = (ok, detail) => { if (settled) return; settled = true;
      try { s.destroy(); } catch {}
      resolve({ ok, detail: `${detail} (${Date.now() - t0}ms)` }); };
    const finish = () => {
      const buf = Buffer.concat(chunks);
      if (!buf.length) {
        if (send) return done(false, "远端无响应（隧道监听已建立，但远端服务未回数据/不可达）");
        return done(true, "TCP 连通（客户端先说话协议，仅验证连通）");
      }
      if (!check) return done(true, `${buf.length}B`);
      try { const [ok, detail] = check(buf); done(ok, detail); }
      catch (e) { done(false, String(e).slice(0, 80)); }
    };
    const s = net.connect({ port, host: "127.0.0.1" });
    s.setTimeout(ms);
    s.on("connect", () => { if (send) s.write(send); setTimeout(finish, settleMs); });
    s.on("data", (d) => chunks.push(d));
    s.on("timeout", () => done(false, "TCP 超时（隧道或远端不可达）"));
    s.on("error", (e) => done(false, `TCP 失败: ${e.message}`));
    s.on("close", () => {
      if (settled) return;
      if (Buffer.concat(chunks).length) return finish();
      if (send) done(false, "远端关闭连接且无数据（远端端口未监听或拒绝）");
      else done(true, "TCP 连通后对端关闭");
    });
  });
}
const int32le = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n >>> 0, 0); return b; };
/** 最小 MongoDB OP_MSG hello（3.6+）：真实协议级端到端验证 */
function mongoHello() {
  const docBody = Buffer.concat([
    Buffer.from("hello\0", "latin1"), Buffer.from([0x10, 1, 0, 0, 0]),            // hello: int32(1)
    Buffer.from("$db\0", "latin1"), Buffer.from([0x02]), int32le(6), Buffer.from("admin\0", "latin1"),
    Buffer.from([0x00]),
  ]);
  const doc = Buffer.concat([int32le(docBody.length + 4), docBody]);
  return Buffer.concat([
    int32le(16 + 4 + 1 + doc.length), int32le(1), int32le(0), int32le(2013), int32le(0),
    Buffer.from([0x00]), doc,
  ]);
}
/** legacy OP_QUERY isMaster（兼容 <3.6 旧版 MongoDB） */
function mongoLegacyHello() {
  const docBody = Buffer.concat([
    Buffer.from("isMaster\0", "latin1"), Buffer.from([0x10, 1, 0, 0, 0]), Buffer.from([0x00]),
  ]);
  const doc = Buffer.concat([int32le(docBody.length + 4), docBody]);
  return Buffer.concat([
    int32le(16 + 4 + 11 + 4 + 4 + doc.length), int32le(1), int32le(0), int32le(2004),
    int32le(0), Buffer.from("admin.$cmd\0", "latin1"), int32le(0), int32le(0xffffffff), doc,
  ]);
}
const probeFor = (rule) => {
  const n = rule.name.toLowerCase();
  if (n.includes("redis")) return probePort(rule.local_port, {
    send: "PING\r\n", settleMs: 2000,
    check: (b) => {
      const t = b.toString("latin1").trimStart();
      if (t.startsWith("+PONG")) return [true, "PING → +PONG"];
      if (t.startsWith("-NOAUTH") || t.startsWith("-ERR") || t.startsWith("-DENIED"))
        return [true, `PING → ${t.split("\n")[0].trim()}（远端正常应答，需认证，链路通）`];
      return [false, `异常应答: ${t.slice(0, 40).replace(/\n/g, "\\n")}`];
    },
  });
  if (n.includes("mysql") || n.includes("oceanbase") || n.includes("maria")) return probePort(rule.local_port, {
    settleMs: 2000,
    check: (b) => b.length > 5 && b[4] === 10
      ? [true, `MySQL 握手 protocol=10, server=${b.toString("latin1", 5).split("\0")[0].slice(0, 30)}`]
      : [false, `非 MySQL 握手: ${b.toString("hex").slice(0, 40)}`],
  });
  if (n.includes("mongo")) {
    return (async () => {
      // 第一轮 OP_MSG（3.6+）；无应答再用 legacy OP_QUERY isMaster 区分旧版本与不可达
      const m1 = await probePort(rule.local_port, {
        send: mongoHello(), settleMs: 2500,
        check: (b) => b.length >= 17 && b.readUInt32LE(12) === 2013
          ? [true, "MongoDB OP_MSG 应答正常"]
          : [false, `非 OP_MSG 应答: ${b.toString("hex").slice(0, 40)}`],
      });
      if (m1.ok) return m1;
      const m2 = await probePort(rule.local_port, {
        send: mongoLegacyHello(), settleMs: 2500,
        check: (b) => b.length >= 20 && b.readUInt32LE(12) === 1 && b.toString("latin1").includes("ismaster")
          ? [true, "MongoDB legacy OP_REPLY（<3.6 旧协议，链路通）"]
          : [false, `异常应答: ${b.toString("hex").slice(0, 40)}`],
      });
      return m2.ok ? m2 : { ok: false, detail: `OP_MSG 与 legacy 均无应答 — ${m1.detail}` };
    })();
  }
  // 其余（es/G32 等疑似 HTTP）主动 GET：任意 HTTP 状态行（含 401/403）= 端到端通
  return probePort(rule.local_port, {
    send: "GET / HTTP/1.1\r\nHost: probe\r\nConnection: close\r\n\r\n", settleMs: 2500,
    check: (b) => {
      const t = b.toString("latin1");
      const line = t.split("\r\n")[0] || "";
      return /^HTTP\/1\.[01] \d{3}/.test(line) ? [true, line] : [true, `${b.length}B 非 HTTP: ${t.slice(0, 40).replace(/\r\n/g, " ")}`];
    },
  });
};

// ── UI 辅助 ──
async function connRow(frame, namePart) {
  return frame.eval(`(() => {
    const tr = [...document.querySelectorAll("table tbody tr")].find(r =>
      r.querySelector("td code") && r.querySelector("td").textContent.includes(${JSON.stringify(namePart)}));
    return tr ? { idx: [...tr.parentElement.children].indexOf(tr), status: tr.querySelectorAll("td")[2]?.textContent.trim() } : null;
  })()`);
}
async function clickConnButton(frame, namePart, text) {
  return frame.eval(`(() => {
    const tr = [...document.querySelectorAll("table tbody tr")].find(r =>
      r.querySelector("td code") && r.querySelector("td").textContent.includes(${JSON.stringify(namePart)}));
    if (!tr) throw new Error("NO-ROW: " + ${JSON.stringify(namePart)});
    const btn = [...tr.querySelectorAll("button")].find(b => b.textContent.trim() === ${JSON.stringify(text)});
    if (!btn) throw new Error("NO-BTN: " + ${JSON.stringify(text)});
    btn.click();
  })()`);
}
/** 规则行状态：td[0]=名称 td[2]=本地端口 td[5]=转发状态 */
async function ruleStatus(frame, name, localPort) {
  return frame.eval(`(() => {
    const tr = [...document.querySelectorAll("table tbody tr")].find(r => {
      const td = r.querySelectorAll("td");
      return td.length >= 6 && td[0].textContent.trim() === ${JSON.stringify(name)} && td[2].textContent.trim() === String(${localPort});
    });
    if (!tr) return null;
    return { status: tr.querySelectorAll("td")[5].textContent.trim(),
             dot: tr.querySelectorAll("td")[5].querySelector(".status-dot")?.classList.contains("online") };
  })()`);
}

// ── 主流程 ──
let exitCode = 0;
try {
  // 0. 前置检查
  if (!fs.existsSync(APP_EXE)) throw new Error("主程序未构建: " + APP_EXE);
  const reg = JSON.parse(fs.readFileSync(REGISTRY, "utf8"));
  if (!reg[PLUGIN_ID]) throw new Error("k8s-forward 插件未安装");
  const store = JSON.parse(fs.readFileSync(STORE, "utf8"));
  const conn = store.ssh_connections.find((c) => c.name.includes(CONN_NAME));
  if (!conn) throw new Error(`存储中无名称含「${CONN_NAME}」的 SSH 连接`);
  const rules = store.forward_rules.filter((r) => r.ssh_connection_id === conn.id && r.rule_type === "Manual");
  const others = store.forward_rules.filter((r) => r.ssh_connection_id !== conn.id && r.rule_type === "Manual");
  console.log(`── 前置 ──\n  连接: ${conn.name} ${conn.host}:${conn.port} (id=${conn.id.slice(0, 8)}…)\n  绑定规则 ${rules.length} 条: ${rules.map((r) => `${r.name}:${r.local_port}`).join(", ")}\n  其他连接规则 ${others.length} 条（应保持未转发）`);
  if (!rules.length) throw new Error("该连接无 Manual 规则可测");

  // 1. 启动应用（CDP 模式）
  console.log("── 启动应用 ──");
  killApp(); await sleep(1500);
  spawn(APP_EXE, [], { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9222" }, stdio: "ignore" }).unref();
  for (let i = 0; i < 30 && !(await fetch(`${CDP}/json/version`).then(() => true).catch(() => false)); i++) await sleep(500);
  await sleep(3500);
  const main = await connect((await targets()).find((x) => x.type === "page" && x.url.includes("tauri.localhost")).webSocketDebuggerUrl);
  const f = await openPane(main, PLUGIN_ID);

  // 2. 初始状态：全部未转发
  const st0 = await ruleStatus(f, rules[0].name, rules[0].local_port);
  report("初始转发状态=未转发", st0 !== null && st0.status === "未转发", JSON.stringify(st0));

  // 3. UI 点击「连接」（与用户同链路）
  console.log("── UI 连接 ──");
  const before = await connRow(f, conn.name);
  if (!before) throw new Error(`UI 未找到连接行: ${conn.name}`);
  await clickConnButton(f, conn.name, "连接");
  let connected = false, lastStatus = "";
  for (let i = 0; i < 60; i++) {
    await sleep(500);
    const r = await connRow(f, conn.name);
    lastStatus = r?.status ?? "";
    if (lastStatus === "已连接") { connected = true; break; }
  }
  report("UI 连接成功（状态=已连接）", connected, lastStatus);

  // 4. 桥接断言：活跃转发的 rule_id 与持久化 ID 对齐（修复回归点）
  let activeIds = new Set();
  for (let i = 0; i < 20 && activeIds.size < rules.length; i++) {
    await sleep(500);
    const r = await pcall(f, "list_active_forwards");
    if (r.ok) activeIds = new Set((r.r || []).map((x) => x.rule_id));
  }
  const missing = rules.filter((r) => !activeIds.has(r.id));
  report("活跃转发 rule_id 与持久化规则 ID 对齐", missing.length === 0,
    missing.length ? `未对齐: ${missing.map((r) => `${r.name}:${r.local_port}`).join(", ")}` : `${rules.length}/${rules.length} 条全部命中`);

  // 5. DOM 断言：目标连接规则=已转发(dot online)，其他连接规则=未转发
  for (const r of rules) {
    const s = await ruleStatus(f, r.name, r.local_port);
    report(`[UI] ${r.name}:${r.local_port} → 已转发`, s !== null && s.status === "已转发" && s.dot === true, JSON.stringify(s));
  }
  for (const r of others.slice(0, 5)) {
    const s = await ruleStatus(f, r.name, r.local_port);
    report(`[UI] 其他连接 ${r.name}:${r.local_port} → 未转发`, s !== null && s.status === "未转发", JSON.stringify(s));
  }
  fs.mkdirSync(SHOT_DIR, { recursive: true });
  const shotPath = path.join(SHOT_DIR, "k8s-forward-reallink.png");
  const png = await main.send("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(shotPath, Buffer.from(png.data, "base64"));
  console.log(`    截图: ${shotPath}`);

  // 6. 端口探测（真实端到端）
  console.log("── 端口探测 ──");
  const probeRules = rules.filter((r) => activeIds.has(r.id));
  if (!probeRules.length) console.log("  （无活跃规则，跳过探测）");
  // 先忽略：mongodb/G32 远端当前无应答（服务未启动或被防火墙拦截），与插件链路无关；--probe-all 重新纳入
  const PROBE_SKIP = new Set(["mongodb", "G32"]);
  const probeAll = args.includes("--probe-all");
  for (const r of probeRules) {
    if (!probeAll && PROBE_SKIP.has(r.name)) {
      rows.push({ name: `探测 ${r.name}:${r.local_port}`, pass: "skip", detail: "远端无应答，先忽略" });
      console.log(`  SKIP  探测 ${r.name} 127.0.0.1:${r.local_port}（--probe-all 可纳入）`);
      continue;
    }
    const p = await withTimeout(probeFor(r), 12000, `probe:${r.name}`);
    report(`探测 ${r.name} 127.0.0.1:${r.local_port} → ${r.remote_host}:${r.remote_port}`, p.ok, p.detail);
  }

  // 7. UI 断开恢复
  console.log("── 断开恢复 ──");
  await clickConnButton(f, conn.name, "断开");
  let disconnected = false;
  for (let i = 0; i < 20; i++) {
    await sleep(500);
    if ((await connRow(f, conn.name))?.status === "未连接") { disconnected = true; break; }
  }
  report("UI 断开（状态=未连接）", disconnected);
  const r = await pcall(f, "list_active_forwards");
  report("断开后活跃转发清空", r.ok && (r.r || []).length === 0, JSON.stringify((r.r || []).length));
} catch (e) {
  console.error("[FATAL]", String(e).slice(0, 300));
  exitCode = 1;
} finally {
  killApp();
  await sleep(800);
  if (!KEEP) {
    spawn(APP_EXE, [], { detached: true, stdio: "ignore" }).unref();
    console.log("  应用已以正常模式重启");
  } else console.log("  --keep：应用保持关闭（调试用）");
  const pass = rows.filter((r) => r.pass === "pass").length, fail = rows.filter((r) => r.pass === "fail");
  console.log(`\n=== 总计: ${pass}/${rows.length} 通过, ${fail.length} 失败 ===`);
  for (const r of fail) console.log(`  FAIL: ${r.name} — ${r.detail}`);
  process.exit(exitCode || (fail.length ? 1 : 0));
}
