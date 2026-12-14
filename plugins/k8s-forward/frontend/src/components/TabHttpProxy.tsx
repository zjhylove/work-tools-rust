import { useState, useEffect, useCallback } from "react";
import type { ProxyStatus, ProxyMapping } from "../types";

declare global {
  interface Window { WorkTools: { toast: { success(m:string):void; error(m:string):void; info(m:string):void; warning(m:string):void }; FieldError: { show(el:HTMLElement, m:string):void; clear(el:HTMLElement):void; clearAll(f:HTMLElement):void } } }
}

const PLUGIN_ID = "k8s-forward";

interface MappingGroup {
  name: string;
  addr: string;
  target: string;
  rule_id: string;
}

export default function TabHttpProxy() {
  const [status, setStatus] = useState<ProxyStatus>({ running: false, port: 8080, mapping_count: 0 });
  const [mappings, setMappings] = useState<ProxyMapping[]>([]);
  const [port, setPort] = useState(8080);

  const call = useCallback(async (method: string, params?: unknown) => {
    return await window.pluginAPI.call(PLUGIN_ID, method, (params ?? {}) as Record<string, unknown>);
  }, []);

  const refresh = async () => {
    const s = await call("proxy_status") as ProxyStatus;
    setStatus(s);
    if (s.running) {
      const m = await call("list_proxy_mappings") as ProxyMapping[];
      setMappings(m);
    }
  };

  useEffect(() => { try { refresh(); } catch { /* ignore */ } }, []);

  const handleStart = async () => {
    const portInput = document.querySelector(".proxy-port-input") as HTMLInputElement;
    if (!port || port < 1 || port > 65535) {
      window.WorkTools.FieldError.show(portInput, "请输入有效的端口号 (1-65535)");
      return;
    }
    try {
      await call("proxy_start", { port });
      window.WorkTools.toast.success(`代理已启动: 127.0.0.1:${port}`);
      refresh();
    } catch (e: unknown) { window.WorkTools.toast.error(`启动失败: ${e}`); }
  };

  const handleStop = async () => {
    await call("proxy_stop");
    window.WorkTools.toast.info("代理已停止");
    refresh();
  };

  // 按 rule_id 分组：每个转发有一条服务名（别名）和一条服务地址
  const groups = mappings.reduce<Record<string, MappingGroup>>((acc, m) => {
    if (!acc[m.rule_id]) {
      acc[m.rule_id] = { name: "", addr: "", target: m.target, rule_id: m.rule_id };
    }
    if (m.editable) {
      acc[m.rule_id].addr = m.domain;
    } else {
      acc[m.rule_id].name = m.domain;
    }
    return acc;
  }, {});

  return (
    <div>
      <div className="card">
        <div className="card-header">HTTP 代理服务器</div>
        <div className="form-row">
          <div className="form-group">
            <label className="wt-form-label">代理端口</label>
            <input className="proxy-port-input wt-form-input" type="number" value={port} onChange={e => { const el = document.querySelector(".proxy-port-input") as HTMLElement | null; if (el) window.WorkTools?.FieldError.clear(el); setPort(+e.target.value); }} disabled={status.running} style={{width:80}} />
          </div>
          {status.running
            ? <button className="wt-btn wt-btn--danger" onClick={handleStop}>停止</button>
            : <button className="wt-btn wt-btn--primary" onClick={handleStart}>启动</button>
          }
        </div>
        <div className="hint-line">
          <span className={`status-dot ${status.running ? "online" : "offline"}`}></span>
          {status.running ? `运行中 → 127.0.0.1:${status.port} (${status.mapping_count} 条映射)` : "已停止"}
        </div>
        <div className="hint-line" style={{color:"var(--text-tertiary)"}}>
          浏览器代理指向 127.0.0.1:端口 后，可通过 服务名 或 服务地址 直接访问转发的服务；域名在 K8s服务转发 页「已转发列表 → 编辑」修改
        </div>
      </div>

      {status.running && (
        <div className="card">
          <div className="card-header">代理映射表</div>
          <table>
            <thead><tr><th>服务名</th><th>服务地址</th><th>目标地址</th><th>本地端口</th></tr></thead>
            <tbody>
              {Object.values(groups).map(g => (
                <tr key={g.rule_id}>
                  <td><code>{g.name}</code></td>
                  <td className="td-ellipsis" title={g.addr}><code>{g.addr}</code></td>
                  <td>{g.target}</td>
                  <td><code>{g.target.split(":").pop()}</code></td>
                </tr>
              ))}
              {Object.keys(groups).length === 0 && <tr><td colSpan={4} className="empty-cell">暂无映射（在 K8s服务转发 页创建转发后自动注册）</td></tr>}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
