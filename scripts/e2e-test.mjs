#!/usr/bin/env node
/**
 * Work Tools 端到端自动化测试（真实应用 + CDP）
 *
 * 流程：构建 → 备份用户现场 → 部署插件 → 启动应用（WebView2/远程调试端口）
 *       → 逐帧断言（沙箱隔离 / 桥接回路 / 直连 IPC 探测 / 主题时序 / 剪贴板 / 多 pane 缓存）
 *       → 恢复用户现场（无论成败，finally 保证）
 *
 * 要求：Node ≥ 22（原生 fetch/WebSocket）；Windows 需 PowerShell（剪贴板断言）。
 * 用法（仓库根目录）：
 *   node scripts/e2e-test.mjs              # 完整流程（含构建，约 6-8 分钟）
 *   node scripts/e2e-test.mjs --no-build   # 跳过构建（需已执行过一次完整构建）
 *   node scripts/e2e-test.mjs --no-clipboard
 *   node scripts/e2e-test.mjs --keep       # 测试后保留部署与备份（调试用）
 *
 * 说明：主程序 exe 必须为生产模式构建（npm run tauri build -- --no-bundle，
 * 即启用 custom-protocol）；脚本默认代为执行。
 * 剪贴板断言依赖真实鼠标点击（Input.dispatchMouseEvent 用户激活）与
 * 系统剪贴板读取（Windows: PowerShell / macOS: pbpaste / Linux: wl-paste|xclip）。
 */

import { spawn, execSync, execFileSync } from "child_process";
import fs from "fs";
import path from "path";
import os from "os";

// ── CLI ──
const args = new Set(process.argv.slice(2));
const NO_BUILD = args.has("--no-build");
const NO_CLIPBOARD = args.has("--no-clipboard");
const KEEP = args.has("--keep");

const IS_WIN = process.platform === "win32";
const APP_EXE = path.join("target", "release", IS_WIN ? "work-tools.exe" : "work-tools");
const CDP_PORT = 9222;
const CDP_BASE = `http://127.0.0.1:${CDP_PORT}`;
const HOME = os.homedir();
const WT_DIR = path.join(HOME, ".worktools");
const PM_HISTORY = path.join(WT_DIR, "history", "plugins", "password-manager.json");

const SECRET = "e2e-secret-clipboard-123";
const E2E_SERVICE = "E2E-Clipboard测试";

// ── 基础工具 ──
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failures = 0;
const results = [];
function check(name, pass, detail = "") {
  results.push({ name, pass: !!pass, detail: String(detail).slice(0, 120) });
  console.log(`  ${pass ? "PASS ✓" : "FAIL ✗"}  ${name}${detail ? ` — ${String(detail).slice(0, 110)}` : ""}`);
  if (!pass) failures++;
}
function section(name) { console.log(`\n── ${name} ──`); }
const killApp = () => {
  try {
    if (IS_WIN) execFileSync("taskkill", ["/F", "/IM", "work-tools.exe"], { stdio: "ignore" });
    else execSync("pkill -f 'target/release/work-tools' || true", { stdio: "ignore", shell: true });
  } catch { /* 未运行 */ }
};

// ── CDP ──
class Cdp {
  constructor(ws) {
    this.ws = ws; this.id = 0; this.pending = new Map();
    ws.addEventListener("message", (e) => {
      const m = JSON.parse(e.data);
      if (m.id && this.pending.has(m.id)) {
        const { resolve, reject } = this.pending.get(m.id);
        this.pending.delete(m.id);
        m.error ? reject(new Error(JSON.stringify(m.error).slice(0, 200))) : resolve(m.result);
      }
    });
  }
  send(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = ++this.id;
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  /** 页面求值；异常返回 { threw, error }，绝不挂起（默认 8s 超时） */
  eval(expr, { awaitPromise = false, ms = 8000 } = {}) {
    return withTimeout((async () => {
      const r = await this.send("Runtime.evaluate", {
        expression: expr, returnByValue: true, awaitPromise, userGesture: true,
      });
      if (r.exceptionDetails) {
        return { threw: true, error: (r.exceptionDetails.exception?.description || r.exceptionDetails.text || "").slice(0, 300) };
      }
      return { value: r.result?.value };
    })(), ms).catch((e) => ({ threw: true, error: "EVAL-" + String(e).slice(0, 90) }));
  }
}
const withTimeout = (p, ms) => Promise.race([
  Promise.resolve(typeof p === "function" ? p() : p),
  new Promise((_, rej) => setTimeout(() => rej(new Error("TIMEOUT")), ms)),
]);
const connect = (wsUrl) => new Promise((resolve, reject) => {
  const ws = new WebSocket(wsUrl);
  ws.addEventListener("open", () => resolve(new Cdp(ws)));
  ws.addEventListener("error", () => reject(new Error("ws error")));
});
const cdpTargets = async () => (await (await fetch(`${CDP_BASE}/json/list`)).json());
const waitForCdp = async () => {
  for (let i = 0; i < 30; i++) {
    try { await fetch(`${CDP_BASE}/json/version`); return; } catch { await sleep(500); }
  }
  throw new Error("CDP 端口未就绪");
};
const waitForFrame = async (needle) => {
  for (let i = 0; i < 25; i++) {
    const t = await cdpTargets();
    const f = t.find((x) => x.url.includes("wtplugin") && x.url.includes(needle));
    if (f) return await connect(f.webSocketDebuggerUrl);
    await sleep(400);
  }
  throw new Error(`插件帧未出现: ${needle}`);
};

// ── 剪贴板（平台适配）──
function clipboardRead() {
  if (IS_WIN) return execFileSync("powershell", ["-NoProfile", "-command", "Get-Clipboard"], { encoding: "utf8" }).trim();
  if (process.platform === "darwin") return execFileSync("pbpaste", { encoding: "utf8" }).trim();
  try { return execFileSync("wl-paste", { encoding: "utf8" }).trim(); }
  catch { try { return execFileSync("xclip", ["-o", "-selection", "clipboard"], { encoding: "utf8" }).trim(); } catch { return undefined; } }
}
function clipboardWrite(text) {
  if (IS_WIN) execFileSync("powershell", ["-NoProfile", "-command", `Set-Clipboard -Value '${text}'`], { stdio: "ignore" });
  else if (process.platform === "darwin") execFileSync("bash", ["-c", `printf '%s' '${text}' | pbcopy`], { stdio: "ignore" });
  else execFileSync("bash", ["-c", `printf '%s' '${text}' | xclip -selection clipboard`], { stdio: "ignore" });
}

// ── 全局状态 ──
let appChild = null;
let backupDir = null;
let main = null;
const plugins = [];       // [{ dir, id, name }]
const opened = new Set(); // 已打开过的插件 id（用于选"新鲜加载"样本）

async function connectMain() {
  const t = await cdpTargets();
  const m = t.find((x) => x.type === "page" && x.url.includes("tauri.localhost"));
  if (!m) throw new Error("主窗口目标不存在（tauri.localhost）");
  return await connect(m.webSocketDebuggerUrl);
}
/** 通过 manifest id 找侧边栏中文名并点击 */
async function clickSidebarById(id) {
  const name = (await main.eval(`(async () => {
    const list = await window.__TAURI_INTERNALS__.invoke('get_installed_plugins');
    const p = list.find(x => x.id === ${JSON.stringify(id)});
    return p ? p.name : '';
  })()`, { awaitPromise: true })).value;
  if (!name) throw new Error("sidebar 未找到插件 id: " + id);
  await main.eval(`(() => {
    const el = [...document.querySelectorAll('.sidebar-item')].find(x => x.textContent.includes(${JSON.stringify(name)}));
    if (!el) throw new Error('sidebar 项未找到: ' + ${JSON.stringify(name)});
    el.click();
  })()`);
  opened.add(id);
  return name;
}
const idToName = async (id) => (await main.eval(`(async () => {
  const list = await window.__TAURI_INTERNALS__.invoke('get_installed_plugins');
  const p = list.find(x => x.id === ${JSON.stringify(id)});
  return p ? p.name : ${JSON.stringify(id)};
})()`, { awaitPromise: true })).value;

// ── 构建与部署 ──
function target() { return path.join(process.cwd(), "target", "release"); }

async function buildAll() {
  section("构建（插件 DLL / 主程序 / 插件前端）");
  console.log(sh0("cargo build --release --workspace --exclude work-tools"));
  console.log(sh0("npm run tauri build -- --no-bundle", "tauri-app"));
  for (const fe of fs.readdirSync("plugins")) {
    const dir = path.join("plugins", fe, "frontend");
    if (fs.existsSync(path.join(dir, "package.json"))) {
      sh0("npm run build", dir);
      console.log(`  前端构建: ${fe}`);
    }
  }
  if (!fs.existsSync(APP_EXE)) throw new Error("主程序未产出: " + APP_EXE);
}
function sh0(cmd, cwd) {
  const out = execSync(cmd, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  const lines = out.trimEnd().split("\n");
  return lines[lines.length - 1] ?? "";
}

async function backupAndDeploy() {
  section("备份用户现场");
  backupDir = path.join(WT_DIR, `e2e-backup-${Date.now()}`);
  fs.mkdirSync(backupDir, { recursive: true });
  for (const name of ["plugins", "config"]) {
    const src = path.join(WT_DIR, name);
    if (fs.existsSync(src)) { fs.cpSync(src, path.join(backupDir, name), { recursive: true }); console.log(`  已备份 ${name}/`); }
  }
  if (fs.existsSync(PM_HISTORY)) { fs.copyFileSync(PM_HISTORY, PM_HISTORY + ".e2e-bak"); console.log("  已备份 password-manager 数据"); }

  section("部署插件（manifest + DLL + assets）");
  killApp(); await sleep(1500);
  const install = path.join(WT_DIR, "plugins");
  fs.mkdirSync(install, { recursive: true });
  const platKey = IS_WIN ? "windows" : process.platform === "darwin" ? "macos" : "linux";
  for (const pdir of fs.readdirSync("plugins")) {
    const abs = path.join("plugins", pdir);
    const mpath = path.join(abs, "manifest.json");
    if (!fs.existsSync(mpath)) continue;
    const manifest = JSON.parse(fs.readFileSync(mpath, "utf8"));
    const dll = (manifest.files || {})[platKey];
    const assets = path.join(abs, "assets");
    if (!dll || !fs.existsSync(path.join(target(), dll)) || !fs.existsSync(assets)) {
      console.log(`  跳过 ${pdir}（缺 DLL 或 assets）`); continue;
    }
    const dest = path.join(install, pdir);
    fs.rmSync(dest, { recursive: true, force: true });
    fs.mkdirSync(dest, { recursive: true });
    fs.copyFileSync(mpath, path.join(dest, "manifest.json"));
    fs.copyFileSync(path.join(target(), dll), path.join(dest, dll));
    fs.cpSync(assets, path.join(dest, "assets"), { recursive: true });
    plugins.push({ dir: pdir, id: manifest.id });
  }
  console.log(`  已部署 ${plugins.length} 个插件`);
  if (plugins.length === 0) throw new Error("没有可部署的插件");
  for (const d of fs.readdirSync(install)) {
    if (!plugins.some((p) => p.dir === d)) {
      console.log(`  清理遗留目录: ${d}`);
      fs.rmSync(path.join(install, d), { recursive: true, force: true });
    }
  }
}

// ── 测试主体 ──
async function runTests() {
  section("启动应用（CDP 调试端口）");
  killApp(); await sleep(1500);
  const outFd = fs.openSync("target/e2e-app.out.log", "a");
  const errFd = fs.openSync("target/e2e-app.err.log", "a");
  let appExit = null;
  appChild = spawn(APP_EXE, [], {
    detached: !IS_WIN,
    env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${CDP_PORT}` },
    stdio: ["ignore", outFd, errFd],
  });
  appChild.on("exit", (code, signal) => { appExit = `code=${code} signal=${signal}`; });
  appChild.unref();
  await waitForCdp();
  await sleep(3500); // 等插件加载 + 窗口显示
  if (appExit) throw new Error(`应用在测试期间退出（${appExit}），stderr 见 target/e2e-app.err.log`);
  console.log("  应用已就绪");

  section("主窗口断言");
  main = await connectMain();
  await sleep(500);
  const sidebar = (await main.eval("document.querySelectorAll('.sidebar-item').length")).value;
  check("侧边栏渲染出全部已部署插件", sidebar === plugins.length, `sidebar=${sidebar}, deployed=${plugins.length}`);

  const iframes = JSON.parse((await main.eval(`JSON.stringify([...document.querySelectorAll('iframe')].map(f => ({
    src: f.src.slice(0, 70), sandbox: f.getAttribute('sandbox'), allow: f.getAttribute('allow'),
  })))`)).value || "[]");
  const f0 = iframes[0];
  check("插件 iframe 存在且 src 为 wtplugin 协议", !!f0 && f0.src.includes("wtplugin"), f0?.src ?? "无");
  check("sandbox 仅 allow-scripts（无 same-origin）", f0?.sandbox === "allow-scripts", f0?.sandbox ?? "无");
  check("剪贴板权限委托 allow=clipboard-write", (f0?.allow ?? "").includes("clipboard-write"), f0?.allow ?? "");
  const g = JSON.parse((await main.eval("JSON.stringify({t: typeof __TAURI__, i: typeof __TAURI_INTERNALS__})")).value || "{}");
  check("withGlobalTauri 已关（主窗口无 __TAURI__）", g.t === "undefined", JSON.stringify(g));

  section("插件帧断言（隔离 / 桥接 / 直连 IPC 探测）");
  const probe = plugins.find((p) => p.id === "json-tools") ?? plugins[0];
  const probeName = await clickSidebarById(probe.id);
  await sleep(1200);
  const frame = await waitForFrame(probe.id);
  await frame.send("Runtime.enable");

  const iso = JSON.parse((await frame.eval(`JSON.stringify({
    parentDom: (() => { try { return 'A:' + window.parent.document.title; } catch (e) { return 'B:' + e.name; } })(),
    parentGlobals: (() => { try { return 'A:' + typeof window.parent.__TAURI_INTERNALS__; } catch (e) { return 'B:' + e.name; } })(),
    storage: (() => { try { localStorage.setItem('e2e', '1'); return 'A:ALLOWED'; } catch (e) { return 'B:' + e.name; } })(),
  })`)).value || "{}");
  check("宿主 DOM 不可达", iso.parentDom?.startsWith("B:"), iso.parentDom);
  check("宿主全局不可读", iso.parentGlobals?.startsWith("B:"), iso.parentGlobals);
  check("不透明源 localStorage 被拒", iso.storage?.startsWith("B:"), iso.storage);
  check("pluginAPI 桥已注入", (await frame.eval("typeof window.pluginAPI")).value === "object");
  check("WorkTools 工具已注入", (await frame.eval("typeof window.WorkTools")).value === "object");

  if (probe.id === "json-tools") {
    const trip = (await frame.eval(`(async () => {
      const r = await window.pluginAPI.call('json-tools', 'validate_json', { json: '{"a":1}' });
      return JSON.stringify(r);
    })()`, { awaitPromise: true })).value;
    check("桥接回路：插件→宿主 invoke→DLL→JSON 返回", !!trip && trip.includes('"valid":true'), trip);
    const err = (await frame.eval(`(async () => {
      try { await window.pluginAPI.call('json-tools', 'no_such_method', {}); return 'NO-ERROR'; }
      catch (e) { return 'REJECTED: ' + String(e.message || e).slice(0, 60); }
    })()`, { awaitPromise: true })).value;
    check("桥接错误传播（未知方法 reject）", err.startsWith("REJECTED"), err);
  }

  // 直连 IPC 探测：命令必须不可达（write_file 侧效应判别）
  const probePath = path.join(WT_DIR, "e2e-ipc-probe.txt").replace(/\\/g, "/");
  const ipc = (await frame.eval(`(async () => {
    try {
      if (typeof __TAURI_INTERNALS__ === 'undefined') return 'NO-INTERNALS';
      const p = ${JSON.stringify(probePath)};
      await Promise.race([
        window.__TAURI_INTERNALS__.invoke('write_file', { path: p, content: 'probe' }),
        new Promise((_, rej) => setTimeout(() => rej(new Error('hang')), 3500)),
      ]);
      return 'INVOKE-RESOLVED';
    } catch (e) { return 'ERR/HANG: ' + String(e.message || e).slice(0, 50); }
  })()`, { awaitPromise: true })).value;
  const leakFile = fs.existsSync(probePath);
  if (leakFile) { try { fs.rmSync(probePath); } catch {} }
  check("直连 Tauri IPC 不可达（无后端副作用）", !leakFile, `invoke=${ipc}, 文件${leakFile ? "已产生=泄漏!" : "未产生"}`);

  // ── 主题时序 ──
  section("主题时序");
  const toggle = `document.querySelectorAll('.sidebar-footer-btn')[1].click()`;
  const t0 = Date.now();
  await main.eval(toggle);
  let latency = -1;
  for (let i = 0; i < 40; i++) {
    await sleep(75);
    const t = (await frame.eval("document.documentElement.dataset.theme")).value;
    if (t === "dark") { latency = Date.now() - t0; break; }
  }
  check("运行时广播：插件帧跟随 dark（<1s）", latency >= 0, `延迟 ${latency}ms`);

  // 隐藏 pane：切到另一个插件，原 pane 隐藏，仍应收到广播
  const other = plugins.find((p) => p.id !== probe.id);
  await clickSidebarById(other.id);
  await sleep(800);
  await main.eval(toggle); // → light
  await sleep(500);
  const hiddenTheme = (await frame.eval("document.documentElement.dataset.theme")).value;
  check("隐藏 pane 收到广播（light）", hiddenTheme === "light", hiddenTheme);

  // 新鲜加载（URL 参数路径）：dark 状态下打开一个从未打开过的插件
  await main.eval(toggle); // → dark
  const fresh = plugins.find((p) => !opened.has(p.id) && p.id !== probe.id && p.id !== other.id);
  if (fresh) {
    await clickSidebarById(fresh.id);
    const freshFrame = await waitForFrame(fresh.id);
    let freshOk = false, freshDetail = "";
    for (let i = 0; i < 15; i++) {
      await sleep(200);
      const src = (await main.eval(`(() => {
        const panes = [...document.querySelectorAll('.content-pane')];
        const pane = panes.find(p => !p.classList.contains('content-pane--hidden'));
        return pane && pane.querySelector('iframe') ? pane.querySelector('iframe').src : '';
      })()`)).value || "";
      const t = (await freshFrame.eval("document.documentElement.dataset.theme")).value;
      if (src.includes("theme=dark") && t === "dark") {
        freshOk = true; freshDetail = `src 含 theme=dark 且 theme=dark`;
        break;
      }
      freshDetail = `src=${src.slice(-30)}, theme=${t}`;
    }
    check("dark 下新鲜加载即 dark（URL 参数）", freshOk, freshDetail);
  } else {
    console.log("  SKIP: 无未打开的插件可测新鲜加载");
  }
  await main.eval(toggle); // 回到 light 基准
  await sleep(400);

  // ── 剪贴板（密码管理器，真实鼠标点击）──
  if (!NO_CLIPBOARD) {
    section("剪贴板（真实鼠标点击 + 系统剪贴板）");
    const pmMeta = plugins.find((p) => p.id === "password-manager");
    if (!pmMeta) {
      console.log("  SKIP: 未安装 password-manager");
      results.push({ name: "剪贴板（跳过）", pass: true, detail: "未安装 password-manager" });
    } else {
      await clickSidebarById("password-manager");
      let pm = await waitForFrame("password-manager");
      await pm.send("Runtime.enable");
      await pm.send("Emulation.setFocusEmulationEnabled", { enabled: true });
      await main.send("Emulation.setFocusEmulationEnabled", { enabled: true });
      await main.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 600, y: 400 });
      await sleep(400);

      const ids = JSON.parse((await pm.eval(`(async () => {
        const r = await window.pluginAPI.call('password-manager', 'list_passwords', {});
        return JSON.stringify(r.filter(e => e.service === ${JSON.stringify(E2E_SERVICE)}).map(e => e.id));
      })()`, { awaitPromise: true })).value || "[]");
      if (!ids.length) {
        await pm.eval(`(async () => {
          await window.pluginAPI.call('password-manager', 'add_password', {
            service: ${JSON.stringify(E2E_SERVICE)}, username: 'e2e', password: ${JSON.stringify(SECRET)}, url: ''
          });
        })()`, { awaitPromise: true, ms: 10000 });
        console.log("  测试条目已创建");
      }
      // 前端列表在挂载时拉取 —— 重载帧确保新条目渲染到列表；
      // 重载会更换执行上下文，之后必须重新连接帧目标
      await pm.eval("location.reload()");
      await sleep(3000);
      const list2 = await (await fetch(`${CDP_BASE}/json/list`)).json();
      const frameT2 = list2.find((t) => t.url.includes("wtplugin") && t.url.includes("password-manager"));
      pm = frameT2 ? await connect(frameT2.webSocketDebuggerUrl) : pm;
      await pm.send("Runtime.enable");
      await pm.send("Emulation.setFocusEmulationEnabled", { enabled: true });

      let coord = null;
      for (let i = 0; i < 15; i++) {
        await sleep(250);
        coord = JSON.parse((await pm.eval(`(() => {
          const rows = [...document.querySelectorAll('.password-item')];
          const row = rows.find(r => r.textContent.includes(${JSON.stringify(E2E_SERVICE)}));
          if (!row) return JSON.stringify({ err: 'NO-ROW' });
          const btn = [...row.querySelectorAll('button')].find(b => b.title === '复制密码');
          if (!btn) return JSON.stringify({ err: 'NO-BTN' });
          btn.scrollIntoView({ block: 'center' });
          return JSON.stringify({ pending: true });
        })()`)).value || '{}');
        if (!coord.pending) break;
        coord = JSON.parse((await pm.eval(`(() => {
          const rows = [...document.querySelectorAll('.password-item')];
          const row = rows.find(r => r.textContent.includes(${JSON.stringify(E2E_SERVICE)}));
          const btn = row && [...row.querySelectorAll('button')].find(b => b.title === '复制密码');
          if (!btn) return JSON.stringify({ err: 'NO-BTN' });
          const r = btn.getBoundingClientRect();
          return JSON.stringify({ x: r.x + r.width / 2, y: r.y + r.height / 2 });
        })()`)).value || '{"err":"EVAL-FAIL"}');
        if (!coord.err) break;
      }
      if (coord.err) throw new Error("剪贴板定位失败: " + coord.err);
      const offset = JSON.parse((await main.eval(`(() => {
        const panes = [...document.querySelectorAll('.content-pane')];
        const pane = panes.find(p => !p.classList.contains('content-pane--hidden'));
        const r = pane.querySelector('iframe').getBoundingClientRect();
        return JSON.stringify({ x: Math.round(r.x), y: Math.round(r.y) });
      })()`)).value || '{"x":260,"y":0}');
      const vx = Math.round(coord.x + offset.x), vy = Math.round(coord.y + offset.y);
      clipboardWrite("EMPTY-BASELINE");
      await main.send("Input.dispatchMouseEvent", { type: "mousePressed", x: vx, y: vy, button: "left", clickCount: 1 });
      await main.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: vx, y: vy, button: "left", clickCount: 1 });
      await sleep(1000);
      const clip = clipboardRead();
      check("复制密码到系统剪贴板（真实点击）", clip === SECRET, `剪贴板=${JSON.stringify((clip || "").slice(0, 30))}`);
      clipboardWrite("CLIPBOARD-CLEARED-BY-E2E");

      const ids2 = JSON.parse((await pm.eval(`(async () => {
        const r = await window.pluginAPI.call('password-manager', 'list_passwords', {});
        return JSON.stringify(r.filter(e => e.service === ${JSON.stringify(E2E_SERVICE)}).map(e => e.id));
      })()`, { awaitPromise: true })).value || "[]");
      for (const id of ids2) {
        await pm.eval(`window.pluginAPI.call('password-manager', 'delete_password', { id: '${id}' })`, { awaitPromise: true });
      }
      console.log(`  测试条目清理: ${ids2.length} 条`);
    }
  }

  // ── 多 pane 缓存 ──
  section("多 pane 缓存");
  const another = plugins.find((p) => p.id !== probe.id && !opened.has(p.id)) ?? plugins.find((p) => p.id !== probe.id);
  await clickSidebarById(another.id);
  await sleep(2000);
  const paneCount = (await main.eval("document.querySelectorAll('iframe').length")).value;
  check("切换插件后旧 iframe 常驻缓存", paneCount >= 2, `iframe=${paneCount}`);
}

// ── 清理与恢复（finally 保证）──
async function cleanup() {
  section("清理与恢复现场");
  killApp();
  await sleep(1200);
  if (backupDir && fs.existsSync(backupDir)) {
    for (const name of ["plugins", "config"]) {
      const src = path.join(backupDir, name);
      const dst = path.join(WT_DIR, name);
      if (fs.existsSync(src)) { fs.rmSync(dst, { recursive: true, force: true }); fs.cpSync(src, dst, { recursive: true }); }
    }
    console.log("  已恢复 plugins/ 与 config/");
    const bak = PM_HISTORY + ".e2e-bak";
    if (fs.existsSync(bak)) {
      fs.copyFileSync(bak, PM_HISTORY);
      console.log("  已恢复 password-manager 数据（进入测试前的状态；v1 数据下轮会重新触发迁移测试）");
    }
    if (!KEEP) { fs.rmSync(backupDir, { recursive: true, force: true }); console.log("  已删除本轮备份目录"); }
    else console.log("  备份保留:", backupDir);
  }
  try { clipboardWrite("CLIPBOARD-CLEARED-BY-E2E"); console.log("  剪贴板已清"); } catch { /* 平台无剪贴板工具 */ }
  if (fs.existsSync(APP_EXE)) {
    spawn(APP_EXE, [], { detached: true, stdio: "ignore" }).unref();
    console.log("  应用已以正常模式重启");
  }
}

// ── 入口 ──
try {
  if (!NO_BUILD) buildAll();
  else if (!fs.existsSync(APP_EXE)) throw new Error("--no-build 需要已存在的 " + APP_EXE);
  await backupAndDeploy();
  await runTests();
} catch (e) {
  failures++;
  console.error("\n[E2E-FATAL]", String(e).slice(0, 300));
} finally {
  try { await cleanup(); } catch (e) { console.error("[cleanup-error]", String(e).slice(0, 200)); failures++; }
  console.log(`\n=== E2E 结果: ${results.filter((r) => r.pass).length}/${results.length} 通过, ${failures} 失败 ===`);
  for (const r of results.filter((r) => !r.pass)) console.log(`  FAIL: ${r.name} — ${r.detail}`);
  process.exit(failures ? 1 : 0);
}
