// ssh-session 真实链路自动化测试（使用 ~/.worktools 中已保存的连接配置）
// 用法：node scripts/ssh-session-reallink-test.mjs [--keep]
// 覆盖：单次执行（连接复用池）+ 持久会话（cd/env 状态保留、失效检测、重连、幂等打开）
// 前置：插件已安装（~/.worktools/plugins/ssh-session），存在至少一条可用连接
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";

const KEEP = process.argv.includes("--keep");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const CDP = "http://127.0.0.1:9222";
const APP_EXE = path.join("target", "release", process.platform === "win32" ? "work-tools.exe" : "work-tools");
const STORE = path.join(os.homedir(), ".worktools", "history", "plugins", "ssh-session.json");
const PLUGIN = "ssh-session";

const killApp = () => { try { spawnSync("taskkill", ["/F", "/IM", "work-tools.exe"], { stdio: "ignore" }); } catch {} };

// ── CDP（与 plugin-functest.mjs 同构） ──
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
  p, new Promise((_, rej) => setTimeout(() => rej(new Error(`TIMEOUT:${tag}(${ms}ms)`)), ms))]);
const sleepMs = (ms) => new Promise((r) => setTimeout(r, ms));

async function pcall(frame, method, params, ms = 40000) {
  const t0 = Date.now();
  const expr = `(async () => { try {
      const r = await window.pluginAPI.call(${JSON.stringify(PLUGIN)}, ${JSON.stringify(method)}, ${JSON.stringify(params)});
      return JSON.stringify({ ok: true, r });
    } catch (e) { return JSON.stringify({ ok: false, e: String(e).slice(0, 220) }); } })()`;
  const raw = await withTimeout(frame.eval(expr, { awaitPromise: true }), ms, `${PLUGIN}.${method}`);
  return { ...(JSON.parse(raw || '{"ok":false,"e":"empty"}')), wall_ms: Date.now() - t0 };
}
const get = (r, p) => p.split(".").reduce((o, k) => (o == null ? o : o[k]), r);

let pass = 0, fail = 0;
const report = (name, ok, detail = "") => {
  ok ? pass++ : fail++;
  console.log(`  ${ok ? "✅" : "❌"} ${name}${detail && !ok ? ` — ${detail}` : ok && detail ? ` (${detail})` : ""}`);
};
const noWouldBlock = (r) => !/Would block|\(-37\)/.test(JSON.stringify(r));

async function openPane(main, id) {
  await main.eval(`(() => { [...document.querySelectorAll('.sidebar-item')].find(x => x.textContent.includes('SSH 会话'))?.click(); })()`);
  let frame = null;
  for (let i = 0; i < 25 && !frame; i++) {
    await sleepMs(400);
    const t = (await targets()).find((x) => x.url.includes("wtplugin") && x.url.includes(id));
    if (t) frame = await connect(t.webSocketDebuggerUrl);
  }
  if (!frame) throw new Error(`帧未出现: ${id}`);
  for (let i = 0; i < 30; i++) {
    const ready = await frame.eval("typeof window.pluginAPI === 'object' && typeof window.pluginAPI.call === 'function'").catch(() => false);
    if (ready === true) break;
    await sleepMs(500);
  }
  await sleepMs(800);
  return frame;
}

async function main() {
  if (!fs.existsSync(APP_EXE)) throw new Error("主程序未产出: " + APP_EXE);
  // 备份命令历史（连接配置不动；测后仅恢复 history；落盘以便异常路径也能恢复）
  const store = JSON.parse(fs.readFileSync(STORE, "utf8"));
  const historyBackup = store.history ?? [];
  fs.writeFileSync(STORE + ".bak", JSON.stringify(historyBackup));
  const conns = store.connections ?? [];
  if (conns.length === 0) throw new Error("无已保存的 SSH 连接，无法做真实链路测试");
  console.log(`── 真实连接 × ${conns.length}：${conns.map((c) => `${c.username}@${c.host}:${c.port}`).join(", ")} ──\n`);

  console.log("── 以 CDP 模式启动应用 ──");
  killApp(); await sleep(1500);
  spawn(APP_EXE, [], { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9222" }, stdio: "ignore" }).unref();
  let up = false;
  for (let i = 0; i < 30 && !up; i++) up = await fetch(`${CDP}/json/version`).then(() => true).catch(() => false) && (await sleepMs(500), true);
  await sleepMs(3500);
  const main = await connect((await targets()).find((x) => x.type === "page" && x.url.includes("tauri.localhost")).webSocketDebuggerUrl);
  const f = await openPane(main, PLUGIN);

  // ── 连接定位 ──
  let r = await pcall(f, "list_connections", {});
  const cid = (get(r, "r") || [])[0]?.id;
  report("list_connections 读到已保存连接", r.ok && !!cid, `id=${cid}`);
  if (!cid) throw new Error("无连接可测");

  console.log("\n── 会话建连与执行 ──");
  r = await pcall(f, "open_shell", { connection_id: cid });
  const sid0 = get(r, "r.session_id");
  const t1wall = r.wall_ms;
  report("S1 首次开会话（建连+握手+认证）", r.ok && !!sid0, `${t1wall}ms`);
  report("S1 无 WouldBlock(-37) 回归", noWouldBlock(r), (r.e || "").slice(0, 60));

  r = await pcall(f, "run_shell_cmd", { session_id: sid0, command: "echo ok && whoami", timeout_ms: 15000 });
  report("S2 会话内执行", r.ok && get(r, "r.result.exit_code") === 0 && String(get(r, "r.result.output")).includes("ok"),
    `${get(r, "r.result.duration_ms")}ms exec / ${r.wall_ms}ms total`);

  r = await pcall(f, "run_shell_cmd", { session_id: sid0, command: "exit 3", timeout_ms: 15000 });
  report("S3 真实退出码 + 断开检测", !r.ok && /会话已断开|已失效/.test(r.e || "") && noWouldBlock(r), (r.e || "").slice(0, 50));

  r = await pcall(f, "list_history", {});
  report("S4 执行已记入历史", r.ok && (get(r, "r") || []).length > 0, `len=${(get(r, "r") || []).length}`);

  console.log("\n── 持久会话（cd/env 状态保留）──");
  r = await pcall(f, "open_shell", { connection_id: cid });
  const sid = get(r, "r.session_id");
  report("H1 打开会话", r.ok && !!sid && get(r, "r.reused") === false, `id=${sid}`);
  r = await pcall(f, "open_shell", { connection_id: cid });
  report("H2 同连接幂等打开（reused）", r.ok && get(r, "r.session_id") === sid && get(r, "r.reused") === true, "");

  r = await pcall(f, "run_shell_cmd", { session_id: sid, command: "cd /tmp", timeout_ms: 15000 });
  report("H3 会话内执行 cd", r.ok && get(r, "r.result.exit_code") === 0, (r.e || "").slice(0, 60));
  r = await pcall(f, "run_shell_cmd", { session_id: sid, command: "pwd", timeout_ms: 15000 });
  report("H4 cwd 状态跨命令保留（pwd=/tmp）", r.ok && String(get(r, "r.result.output")).trim() === "/tmp" && get(r, "r.result.cwd") === "/tmp",
    `${JSON.stringify(get(r, "r.result.output"))} / cwd=${get(r, "r.result.cwd")}`);

  r = await pcall(f, "run_shell_cmd", { session_id: sid, command: "export WT_E2E=hello42", timeout_ms: 15000 });
  r = await pcall(f, "run_shell_cmd", { session_id: sid, command: "echo $WT_E2E", timeout_ms: 15000 });
  report("H5 env 状态跨命令保留", r.ok && String(get(r, "r.result.output")).trim() === "hello42", JSON.stringify(get(r, "r.result.output")));

  r = await pcall(f, "run_shell_cmd", { session_id: sid, command: "sleep 30", timeout_ms: 3000 });
  report("H6 命令超时干净返回（timed_out 标记）", r.ok && get(r, "r.result.timed_out") === true, `${r.wall_ms}ms`);

  r = await pcall(f, "close_shell", { session_id: sid });
  report("H7 超时污染后主动关闭重建", r.ok, "");
  r = await pcall(f, "open_shell", { connection_id: cid });
  const sid2 = get(r, "r.session_id");
  report("H8 重新打开得到全新会话", r.ok && !!sid2 && get(r, "r.reused") === false, "");
  r = await pcall(f, "run_shell_cmd", { session_id: sid2, command: "echo back", timeout_ms: 15000 });
  report("H9 新会话命令正常", r.ok && String(get(r, "r.result.output")).trim() === "back", "");

  r = await pcall(f, "run_shell_cmd", { session_id: sid2, command: "exit 7", timeout_ms: 15000 });
  report("H10 远端 exit 触发会话失效检测", !r.ok && /会话已断开|已失效/.test(r.e || "") && noWouldBlock(r), (r.e || "").slice(0, 90));
  r = await pcall(f, "run_shell_cmd", { session_id: sid2, command: "echo x", timeout_ms: 8000 });
  report("H11 失效会话后续访问报错", !r.ok && /会话不存在|已闲置超时/.test(r.e || ""), (r.e || "").slice(0, 90));

  r = await pcall(f, "list_shells", {});
  report("H12 list_shells 反映状态", r.ok && (get(r, "r") || []).length === 0, `len=${(get(r, "r") || []).length}`);

  r = await pcall(f, "open_shell", { connection_id: cid });
  const sid3 = get(r, "r.session_id");
  r = await pcall(f, "close_shell", { session_id: sid3 });
  report("H13 close_shell 干净关闭", r.ok && get(r, "r.closed") === true, "");
  r = await pcall(f, "run_shell_cmd", { session_id: sid3, command: "echo x", timeout_ms: 8000 });
  report("H14 关闭后访问报会话不存在", !r.ok && /会话不存在/.test(r.e || ""), (r.e || "").slice(0, 80));
  r = await pcall(f, "list_shells", {});
  report("H15 结束时会话表为空", r.ok && (get(r, "r") || []).length === 0, "");

  console.log(`\n── 结果：${pass} 通过 / ${fail} 失败 ──`);
  return { historyBackup };
}

try {
  const { historyBackup } = await main();
  // ── 恢复与收尾 ──
  console.log("\n── 清理与恢复 ──");
  killApp(); await sleepMs(1500);
  const store = JSON.parse(fs.readFileSync(STORE, "utf8"));
  store.history = JSON.parse(fs.readFileSync(STORE + ".bak", "utf8"));
  const tmp = STORE + ".tmp";
  fs.writeFileSync(tmp, JSON.stringify(store, null, 2));
  fs.renameSync(tmp, STORE);
  fs.rmSync(STORE + ".bak", { force: true });
  console.log("  命令历史已还原（连接配置未动）");
  spawn(APP_EXE, [], { detached: true, stdio: "ignore" }).unref();
  console.log("  应用已以正常模式重启");
  process.exit(fail > 0 ? 1 : 0);
} catch (e) {
  console.error("[FATAL]", String(e).slice(0, 300));
  killApp(); await sleepMs(1500);
  // 异常路径：从落盘备份还原历史
  try {
    const bak = STORE + ".bak";
    if (fs.existsSync(bak)) {
      const store = JSON.parse(fs.readFileSync(STORE, "utf8"));
      store.history = JSON.parse(fs.readFileSync(bak, "utf8"));
      fs.writeFileSync(STORE, JSON.stringify(store, null, 2));
      fs.rmSync(bak, { force: true });
      console.log("  （异常退出）命令历史已还原");
    }
  } catch {}
  spawn(APP_EXE, [], { detached: true, stdio: "ignore" }).unref();
  process.exit(2);
}
