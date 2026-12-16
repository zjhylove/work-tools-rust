import { useState, useEffect, useCallback, useRef } from "react";
import { useEscClose } from "../useEscClose";
import type { KuboardStatus, ServiceInfo, NodeInfo, K8sForwardInfo, ForwardRule, ProxyMapping, LoginResult, SshStatus } from "../types";

declare global {
  interface Window { WorkTools: { toast: { success(m:string):void; error(m:string):void; info(m:string):void; warning(m:string):void }; FieldError: { show(el:HTMLElement, m:string):void; clear(el:HTMLElement):void; clearAll(f:HTMLElement):void } } }
}

const PLUGIN_ID = "k8s-forward";

export default function TabK8sForward() {
  const [kstatus, setKstatus] = useState<KuboardStatus>({ logged_in: false });
  const [mfaRequired, setMfaRequired] = useState(false);
  const [loginForm, setLoginForm] = useState({ url: "", username: "", password: "" });
  const [passcode, setPasscode] = useState("");
  const [clusters, setClusters] = useState<string[]>([]);
  const [selCluster, setSelCluster] = useState("");
  const [namespaces, setNamespaces] = useState<string[]>([]);
  const [selNs, setSelNs] = useState("");
  const [services, setServices] = useState<ServiceInfo[]>([]);
  const [svcSearch, setSvcSearch] = useState<string>("");
  const [nodes, setNodes] = useState<NodeInfo[]>([]);
  const [selNodeIp, setSelNodeIp] = useState<string>("");
  const [forwarding, setForwarding] = useState(false);
  const [localPortInput, setLocalPortInput] = useState<string>("");
  const savedUiRef = useRef<{ cluster?: string; namespace?: string; node_ip?: string; ssh_connection_id?: string; local_port?: number } | null>(null);
  const sshRestoredRef = useRef(false);
  const saveUi = (patch: Record<string, unknown>) => {
    savedUiRef.current = { ...(savedUiRef.current || {}), ...patch };
    call("save_ui_state", patch).catch(() => {});
  };
  const [forwards, setForwards] = useState<K8sForwardInfo>({ rules: [], mappings: [] });
  const [editingForward, setEditingForward] = useState<{ rule_id: string; domain: string; local_port: number; rule: ForwardRule } | null>(null);
  const [sshStatus, setSshStatus] = useState<SshStatus>({ connected: false, status: "Disconnected" });
  const [sshConnections, setSshConnections] = useState<SshStatus[]>([]);
  const [selectedSshId, setSelectedSshId] = useState<string>("");

  const call = useCallback(async (method: string, params?: unknown) => {
    return await window.pluginAPI.call(PLUGIN_ID, method, (params ?? {}) as Record<string, unknown>);
  }, []);
  // 请求序号守卫：切命名空间后先前命名空间的慢响应不得覆盖当前列表
  const servicesReq = useRef(0);
  const namespacesReq = useRef(0);
  const nodesReq = useRef(0);

  const loadStatus = async () => { setKstatus(await call("kuboard_status") as KuboardStatus); };
  const loadForwards = async () => { setForwards(await call("list_k8s_forwards") as K8sForwardInfo); };
  const loadSshStatus = async () => {
    try {
      setSshStatus(await call("ssh_status") as SshStatus);
    } catch { /* ignore */ }
  };
  const loadSshConnections = async () => {
    try {
      const list = await call("ssh_list_connections") as SshStatus[];
      setSshConnections(list);
    } catch { /* ignore */ }
  };

  useEffect(() => {
    const init = async () => {
      try {
        const cfg = await call("get_config") as Record<string, unknown>;
        const kb = cfg.kuboard as Record<string, unknown> | undefined;
        if (kb) {
          setLoginForm({
            url: (kb.url as string) || "",
            username: (kb.username as string) || "",
            password: (kb.password as string) || "",
          });
        }
        if (cfg.ui) savedUiRef.current = cfg.ui as typeof savedUiRef.current;
        if (savedUiRef.current?.local_port) setLocalPortInput(String(savedUiRef.current.local_port));
      } catch { /* ignore */ }
      const results = await Promise.allSettled([loadStatus(), loadForwards(), loadSshConnections()]);
      results.forEach((r, i) => { if (r.status === "rejected") console.warn(`init call ${i} failed:`, r.reason); });
    };
    init();
  }, []);

  // 定期轮询 SSH 状态（仅在需要时）
  useEffect(() => {
    if (sshStatus.status !== "Reconnecting") return;
    const timer = setInterval(loadSshStatus, 5000);
    return () => clearInterval(timer);
  }, [sshStatus.status]);

  // 周期刷新 SSH 连接列表：连接/断开发生在 SSH端口转发 页，本页下拉需要看到最新状态
  useEffect(() => {
    const timer = setInterval(() => { loadSshConnections(); }, 5000);
    return () => clearInterval(timer);
  }, []);

  // 恢复上次使用的 SSH 连接（列表就绪且包含时应用一次；手动切换后不再自动改）
  useEffect(() => {
    if (sshRestoredRef.current) return;
    const want = savedUiRef.current?.ssh_connection_id;
    if (!want) return;
    const hit = sshConnections.find(c => c.connection_id === want && c.connected);
    if (hit) { setSelectedSshId(want); sshRestoredRef.current = true; }
  }, [sshConnections]);

  const handleLogin = async () => {
    const urlInput = document.querySelector(".kuboard-url-input") as HTMLInputElement;
    if (!loginForm.url.trim()) {
      window.WorkTools.FieldError.show(urlInput, "Kuboard 地址不能为空");
      return;
    }
    try {
      const r = await call("kuboard_login", loginForm) as LoginResult;
      if (r.mfa_required) { setMfaRequired(true); window.WorkTools.toast.info("请输入 MFA 验证码"); }
      else if (r.success) {
        window.WorkTools.toast.success("登录成功");
        await Promise.allSettled([loadStatus(), loadClusters()]);
        loadForwards();
      }
      else { window.WorkTools.toast.error(r.message || "登录失败"); }
    } catch (e: unknown) { window.WorkTools.toast.error(`登录失败: ${e}`); }
  };

  const handleMfa = async () => {
    try {
      await call("kuboard_mfa", { passcode });
      setMfaRequired(false); setPasscode("");
      window.WorkTools.toast.success("登录成功");
      await Promise.allSettled([loadStatus(), loadClusters()]);
      loadForwards();
    } catch (e: unknown) { window.WorkTools.toast.error(`MFA 验证失败: ${e}`); }
  };

  const handleLogout = async () => {
    await call("kuboard_logout");
    setKstatus({ logged_in: false });
    setClusters([]); setNamespaces([]); setServices([]);
  };

  const loadClusters = async () => {
    try {
      const c = await call("list_clusters") as string[];
      setClusters(c);
      if (c.length > 0) {
        const want = savedUiRef.current?.cluster;
        const pick = want && c.includes(want) ? want : c[0];
        setSelCluster(pick); loadNamespaces(pick); loadNodes(pick); saveUi({ cluster: pick });
      }
    } catch (e: unknown) { window.WorkTools.toast.error(`获取集群失败: ${e}`); }
  };

  const loadNamespaces = async (cluster: string) => {
    const seq = ++namespacesReq.current;
    try {
      const ns = await call("list_namespaces", { cluster }) as string[];
      if (seq !== namespacesReq.current) return; // 已有更新请求，丢弃过期响应
      setNamespaces(ns);
      if (ns.length > 0) {
        const want = savedUiRef.current?.namespace;
        const pick = want && ns.includes(want) ? want : ns[0];
        setSelNs(pick); loadServices(cluster, pick);
      }
    } catch (e: unknown) { if (seq === namespacesReq.current) window.WorkTools.toast.error(`获取命名空间失败: ${e}`); }
  };

  const loadServices = async (cluster: string, ns: string) => {
    const seq = ++servicesReq.current;
    try {
      const s = await call("list_services", { cluster, namespace: ns }) as ServiceInfo[];
      if (seq !== servicesReq.current) return; // 过期响应丢弃
      setServices(s);
    } catch (e: unknown) { if (seq === servicesReq.current) window.WorkTools.toast.error(`获取服务失败: ${e}`); }
  };

  const loadNodes = async (cluster: string) => {
    const seq = ++nodesReq.current;
    try {
      const n = await call("list_nodes", { cluster }) as NodeInfo[];
      if (seq !== nodesReq.current) return; // 已有更新请求，丢弃过期响应
      setNodes(n);
      const want = savedUiRef.current?.node_ip;
      setSelNodeIp(prev => {
        if (want && n.some(x => x.ip === want)) return want;
        return n.some(x => x.ip === prev) ? prev : (n[0]?.ip || "");
      });
    } catch { /* 未登录等场景忽略 */ }
  };

  const handleUnforward = async (ruleId: string) => {
    try {
      await call("unforward_pod", { rule_id: ruleId });
      window.WorkTools.toast.success("已取消转发");
      loadForwards();
    } catch (e: unknown) { window.WorkTools.toast.error(`取消失败: ${e}`); }
  };

  const handleForwardService = async (serviceName: string, servicePort: number, nodePort?: number) => {
    if (forwarding) return;
    if (!selectedSshId) { window.WorkTools.toast.warning("请先选择一个已连接的 SSH 连接"); return; }
    if (!selNodeIp) { window.WorkTools.toast.warning("请先选择转发节点"); return; }
    if (!nodePort) { window.WorkTools.toast.warning("该服务端口未配置 NodePort，请在集群侧将 Service 类型改为 NodePort 后重试"); return; }
    setForwarding(true);
    try {
      const r = await call("forward_service", {
        cluster: selCluster, namespace: selNs, service_name: serviceName,
        service_port: servicePort, node_ip: selNodeIp, ssh_connection_id: selectedSshId,
        local_port: localPortInput ? Number(localPortInput) : undefined,
      }) as { local_port: number };
      window.WorkTools.toast.success(`已转发 ${serviceName} → ${selNodeIp}:${nodePort}，本地端口 ${r.local_port}（127.0.0.1:${r.local_port}）`);
      loadForwards();
    } catch (e: unknown) { window.WorkTools.toast.error(`转发失败: ${e}`); }
    finally { setForwarding(false); }
  };

  const handleUpdateForward = async () => {
    if (!editingForward) return;
    try {
      await call("update_proxy_mapping", { rule_id: editingForward.rule_id, domain: editingForward.domain });
      await call("update_forward_rule", { ...editingForward.rule, local_port: editingForward.local_port });
      window.WorkTools.toast.success("已更新");
      setEditingForward(null);
      loadForwards();
    } catch (e: unknown) { window.WorkTools.toast.error(`更新失败: ${e}`); }
  };

  const clearUrlError = () => {
    const urlInput = document.querySelector(".kuboard-url-input") as HTMLInputElement;
    if (urlInput) window.WorkTools.FieldError.clear(urlInput);
  };

  const getConnectionName = (connId: string) => {
    const conn = sshConnections.find(c => c.connection_id === connId);
    return conn?.connection_name || "-";
  };

  // 复制到剪贴板：优先 Clipboard API，沙箱 iframe 内降级 execCommand
  const copyText = async (text: string) => {
    try { await navigator.clipboard.writeText(text); }
    catch {
      try {
        const ta = document.createElement("textarea");
        ta.value = text; ta.style.position = "fixed"; ta.style.opacity = "0";
        document.body.appendChild(ta); ta.select();
        document.execCommand("copy"); ta.remove();
      } catch { window.WorkTools.toast.info(`请手动复制：${text}`); return; }
    }
    window.WorkTools.toast.success(`已复制 ${text}`);
  };

  // 跳转到 SSH端口转发 页
  const gotoSshTab = () => {
    const el = [...document.querySelectorAll(".tab")].find(b => b.textContent.trim() === "SSH端口转发") as HTMLElement | undefined;
    if (el) el.click();
  };
  useEscClose(!!editingForward, () => setEditingForward(null));
  const hasConnectedSsh = sshConnections.some(c => c.connected);

  const filteredServices = services.filter(s => s.name.toLowerCase().includes(svcSearch.toLowerCase()));

  const findServiceRule = (serviceName: string, nodePort?: number) =>
    nodePort ? forwards.rules.find(r => r.service_name === serviceName && r.remote_port === nodePort) : undefined;

  return (
    <div>
      <div className="card">
        <div className="card-header">Kuboard 连接</div>
        <div className="form-row">
          <div className="form-group"><label className="wt-form-label">Kuboard 地址</label><input className="kuboard-url-input wt-form-input" value={loginForm.url} onChange={e => { setLoginForm({...loginForm, url: e.target.value}); clearUrlError(); }} style={{minWidth:220}} /></div>
          <div className="form-group"><label className="wt-form-label">用户名</label><input className="wt-form-input" value={loginForm.username} onChange={e => setLoginForm({...loginForm, username: e.target.value})} /></div>
          <div className="form-group"><label className="wt-form-label">密码</label><input className="wt-form-input" type="password" value={loginForm.password} onChange={e => setLoginForm({...loginForm, password: e.target.value})} /></div>
          {kstatus.logged_in
            ? <button className="wt-btn wt-btn--danger" onClick={handleLogout}>登出</button>
            : <button className="wt-btn wt-btn--primary" onClick={handleLogin}>登录</button>
          }
        </div>
        <div style={{marginTop:8}}>
          <span className={`status-dot ${kstatus.logged_in ? "online" : "offline"}`}></span>
          {kstatus.logged_in ? `已登录 → ${kstatus.username}@${kstatus.url}` : "未登录"}
        </div>
        {!kstatus.logged_in && (
          <div className="wt-empty-state kuboard-guide" style={{padding:"20px 16px",marginTop:8}}>
            <div>首次使用，三步开启服务转发：</div>
            <div>① 填写上方 Kuboard 地址并登录（支持 MFA）→ ② 选择集群与命名空间 → ③ 在服务列表点击「转发」，
            通过 SSH 隧道将节点 NodePort 映射到本地</div>
          </div>
        )}
      </div>

      {mfaRequired && (
        <div className="card card-warning">
          <div className="card-header">双因子认证</div>
          <div className="form-row">
            <div className="form-group"><label className="wt-form-label">验证码</label><input className="wt-form-input" value={passcode} onChange={e => setPasscode(e.target.value)} placeholder="6位验证码" maxLength={6} /></div>
            <button className="wt-btn wt-btn--primary" onClick={handleMfa}>验证</button>
          </div>
        </div>
      )}

      {kstatus.logged_in && (
        <>
          <div className="card">
            <div className="card-header">集群 & 命名空间</div>
            <div className="form-row">
              <div className="form-group">
                <label className="wt-form-label">集群</label>
                <select className="wt-form-input" value={selCluster} onChange={e => { setSelCluster(e.target.value); loadNamespaces(e.target.value); loadNodes(e.target.value); saveUi({ cluster: e.target.value }); }}>
                  {clusters.length === 0 && <option>-- 点击加载 --</option>}
                  {clusters.map(c => <option key={c} value={c}>{c}</option>)}
                </select>
              </div>
              <div className="form-group">
                <label className="wt-form-label">命名空间</label>
                <select className="wt-form-input" value={selNs} onChange={e => { setSelNs(e.target.value); loadServices(selCluster, e.target.value); saveUi({ namespace: e.target.value }); }}>
                  {namespaces.length === 0 && <option>-- 选择集群后加载 --</option>}
                  {namespaces.map(n => <option key={n} value={n}>{n}</option>)}
                </select>
              </div>
              <button className="wt-btn wt-btn--primary wt-btn--sm" onClick={loadClusters}>加载集群</button>
              <button className="wt-btn wt-btn--secondary wt-btn--sm" onClick={() => loadServices(selCluster, selNs)}>刷新</button>
            </div>
          </div>

          <div className="card">
            <div className="card-header">SSH 连接选择</div>
            <div className="form-row">
              <div className="form-group">
                <label className="wt-form-label">通过 SSH 转发</label>
                <select className="wt-form-input" value={selectedSshId} onChange={e => { setSelectedSshId(e.target.value); saveUi({ ssh_connection_id: e.target.value }); }} onFocus={loadSshConnections}>
                  <option value="">
                    {sshConnections.length === 0
                      ? "-- 尚无 SSH 连接，请到「SSH端口转发」页添加 --"
                      : hasConnectedSsh
                        ? "-- 选择 SSH 连接 --"
                        : "-- 无已连接的 SSH，请先连接 --"}
                  </option>
                  {sshConnections.filter(c => c.connected).map(c => (
                    <option key={c.connection_id} value={c.connection_id}>{c.connection_name} ({c.host}:{c.port})</option>
                  ))}
                </select>
              </div>
              <div className="form-group">
                <label className="wt-form-label">本地端口（留空自动）</label>
                <input className="wt-form-input" type="number" placeholder="留空自动分配" value={localPortInput}
                  onChange={e => setLocalPortInput(e.target.value)}
                  onBlur={() => { if (!localPortInput) return; const n = Number(localPortInput);
                    if (!Number.isFinite(n) || n < 1 || n > 65535) { window.WorkTools.toast.warning("本地端口需为 1-65535，已清空"); setLocalPortInput(""); return; }
                    saveUi({ local_port: n }); }}
                  style={{width:140}} />
              </div>
              <div className="form-group">
                <label className="wt-form-label">服务转发节点</label>
                <select className="wt-form-input" value={selNodeIp} onChange={e => { setSelNodeIp(e.target.value); saveUi({ node_ip: e.target.value }); }}>
                  {nodes.length === 0 && <option>-- 登录后自动加载 --</option>}
                  {nodes.map(n => <option key={n.ip} value={n.ip}>{n.ip}</option>)}
                </select>
              </div>
            </div>
            <div className="hint-line">
              <span className={`status-dot ${hasConnectedSsh ? "online" : "offline"}`}></span>
              {hasConnectedSsh
                ? `已连接 ${sshConnections.filter(c => c.connected).length}/${sshConnections.length} 台`
                : "未连接任何 SSH，转发前需先建立隧道"}
              {!hasConnectedSsh && sshConnections.length > 0 && (
                <button className="wt-btn wt-btn--secondary wt-btn--sm" onClick={gotoSshTab}>去连接 →</button>
              )}
            </div>
          </div>

          <div className="card">
            <div className="card-header" style={{display:"flex",justifyContent:"space-between"}}>
              <span>服务转发 ({filteredServices.length})</span>
              <input placeholder="搜索服务..." value={svcSearch} onChange={e => setSvcSearch(e.target.value)} className="search-input-sm" />
            </div>
            <div style={{maxHeight:400,overflow:"auto"}}>
              <table>
                <thead><tr><th>服务名</th><th>类型</th><th>ClusterIP</th><th>端口</th><th>操作</th></tr></thead>
                <tbody>
                  {filteredServices.map(s => (
                    s.ports.map((pt, pi) => {
                      const rule = findServiceRule(s.name, pt.node_port);
                      return (
                        <tr key={`${s.name}-${pi}`}>
                          {pi === 0 && <td rowSpan={Math.max(s.ports.length, 1)}>{s.name}</td>}
                          {pi === 0 && <td rowSpan={Math.max(s.ports.length, 1)}>{s.service_type}</td>}
                          {pi === 0 && <td rowSpan={Math.max(s.ports.length, 1)}>{s.cluster_ip}</td>}
                          <td>{pt.port}/{pt.protocol}{pt.node_port ? ` (NodePort ${pt.node_port})` : " (无 NodePort)"}</td>
                          <td>
                            {rule
                              ? <button className="wt-btn wt-btn--danger wt-btn--sm" onClick={() => handleUnforward(rule.id)}>取消</button>
                              : <button className="wt-btn wt-btn--primary wt-btn--sm" disabled={!pt.node_port || forwarding} onClick={() => handleForwardService(s.name, pt.port, pt.node_port)}>
                                  {forwarding && <span className="wt-spinner"></span>}
                                  {forwarding ? "转发中" : "转发"}
                                </button>
                            }
                          </td>
                        </tr>
                      );
                    })
                  ))}
                  {filteredServices.length === 0 && <tr><td colSpan={5} className="empty-cell">无服务</td></tr>}
                </tbody>
              </table>
            </div>
          </div>

          {forwards.rules.length > 0 && (
            <>
              {sshStatus.status === "Reconnecting" && (
                <div className="reconnect-banner">
                  SSH 重连中 (第 {sshStatus.reconnect_info?.retry_count ?? 0}/{sshStatus.reconnect_info?.max_retries ?? 10} 次)...
                </div>
              )}
              {sshStatus.status === "Disconnected" && sshStatus.reconnect_info && sshStatus.reconnect_info.retry_count === sshStatus.reconnect_info.max_retries && (
                <div className="reconnect-banner error">
                  SSH 重连失败（已重试 {sshStatus.reconnect_info.max_retries} 次），请前往 SSH端口转发 页面点击连接
                </div>
              )}
              <div className="card">
              <div className="card-header">已转发列表</div>
              <table>
                <thead><tr><th>名称</th><th>服务地址</th><th>本地端口</th><th>目标</th><th>SSH连接</th><th>操作</th></tr></thead>
                <tbody>
                  {forwards.rules.map(r => {
                    const m = forwards.mappings.find(m => m.rule_id === r.id && m.editable);
                    return (
                      <tr key={r.id}>
                        <td>{r.service_name || "-"}</td>
                        <td>{m?.domain || `${r.remote_host}:${r.remote_port}`}</td>
                        <td>
                          <code style={{marginRight:6}}>{r.local_port}</code>
                          <button
                            className="wt-btn wt-btn--secondary wt-btn--sm"
                            style={{padding:"1px 6px",fontSize:11}}
                            title={`复制 127.0.0.1:${r.local_port}`}
                            onClick={() => copyText(`127.0.0.1:${r.local_port}`)}
                          >复制</button>
                        </td>
                        <td>{r.remote_host}:{r.remote_port}</td>
                        <td>{getConnectionName(r.ssh_connection_id)}</td>
                        <td>
                          <button className="wt-btn wt-btn--secondary wt-btn--sm" style={{marginRight:4}} onClick={() => { const alias = forwards.mappings.find(mm => mm.rule_id === r.id && !mm.editable);
    setEditingForward({ rule_id: r.id, domain: m?.domain || alias?.domain || r.service_name || `${r.remote_host}:${r.remote_port}`, local_port: r.local_port, rule: r }); }}>编辑</button>
                          <button className="wt-btn wt-btn--danger wt-btn--sm" onClick={() => handleUnforward(r.id)}>取消</button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
            </>
          )}
        </>
      )}

      {editingForward && (
        <div className="wt-modal-overlay" onClick={() => setEditingForward(null)}>
          <div className="wt-modal" onClick={e => e.stopPropagation()}>
            <div className="wt-modal-header"><h3>编辑转发</h3></div><div className="wt-modal-body">
            <div className="form-row">
              <div className="form-group"><label className="wt-form-label">服务域名</label><input className="wt-form-input" value={editingForward.domain} onChange={e => setEditingForward({...editingForward, domain: e.target.value})} /></div>
              <div className="form-group"><label className="wt-form-label">本地端口</label><input className="wt-form-input" type="number" value={editingForward.local_port} onChange={e => setEditingForward({...editingForward, local_port: +e.target.value})} /></div>
            </div>
            <div className="modal-actions">
              <button className="wt-btn wt-btn--secondary" onClick={() => setEditingForward(null)}>取消</button>
              <button className="wt-btn wt-btn--primary" onClick={handleUpdateForward}>保存</button>
            </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
