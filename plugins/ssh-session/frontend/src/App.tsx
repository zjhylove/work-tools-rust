import { useCallback, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent, RefObject } from 'react';
import './App.css';
import type {
  AuthType,
  CommandHistoryEntry,
  ConnectionForm,
  SshConnection,
} from './types';
import {
  testConnection,
  saveConnection,
  listConnections,
  deleteConnection,
  listHistory,
  deleteHistory,
  clearHistory,
  openShell,
  runShellCmd,
  closeShell,
  listShells,
} from './api';

interface ConfirmState {
  title: string;
  message: string;
  onConfirm: () => void;
}

const emptyForm = (): ConnectionForm => ({
  id: '',
  name: '',
  host: '127.0.0.1',
  port: 22,
  username: 'root',
  auth_type: 'password',
  secret: '',
  key_path: '',
});

type FieldKey = 'name' | 'host' | 'port' | 'username' | 'key_path';

export default function App() {
  const [connections, setConnections] = useState<SshConnection[]>([]);
  const [activeId, setActiveId] = useState('');
  const [history, setHistory] = useState<CommandHistoryEntry[]>([]);
  // 历史面板折叠（持久化；默认收起，让终端区聚焦）
  const [histOpen, setHistOpen] = useState(() => { try { return localStorage.getItem('wt_hist_open_ssh') === '1'; } catch { return false; } });
  const toggleHist = () => setHistOpen((v) => { const nv = !v; try { localStorage.setItem('wt_hist_open_ssh', nv ? '1' : '0'); } catch { /* 沙箱 iframe 无存储权限 */ } return nv; });
  // 连接面板折叠（持久化；默认展开）
  const [connOpen, setConnOpen] = useState(() => { try { return localStorage.getItem('wt_conn_open_ssh') !== '0'; } catch { return true; } });
  const toggleConn = () => setConnOpen((v) => { const nv = !v; try { localStorage.setItem('wt_conn_open_ssh', nv ? '1' : '0'); } catch { /* 沙箱 iframe 无存储权限 */ } return nv; });

  const [timeoutSec, setTimeoutSec] = useState(25);
  const [cwd, setCwd] = useState('~');

  // 持久会话：shellLog 为终端滚动记录；liveShells 为各连接的活会话（列表打点 + 点击自动绑定）
  const [shell, setShell] = useState<null | {
    id: string;
    connectionId: string;
    name: string;
    user: string;
    host: string;
  }>(null);
  const [shellLog, setShellLog] = useState<{ kind: 'cmd' | 'out' | 'sys' | 'err'; text: string }[]>([]);
  const [shellCmd, setShellCmd] = useState('');
  const [shellBusy, setShellBusy] = useState(false);
  const [shellHist, setShellHist] = useState<string[]>([]);
  const [histIdx, setHistIdx] = useState(-1);
  const [liveShells, setLiveShells] = useState<
    Record<string, { sessionId: string; name: string; user: string; host: string }>
  >({});
  const logRef = useRef<HTMLPreElement>(null);
  const shellInputRef = useRef<HTMLInputElement>(null);

  // 连接表单弹窗：null = 关闭；secret 编辑时留空 = 保留原凭据
  const [connModal, setConnModal] = useState<null | {
    form: ConnectionForm;
    testing: boolean;
    testMsg: string;
    testOk: boolean;
  }>(null);
  const [saving, setSaving] = useState(false);
  const [confirm, setConfirm] = useState<ConfirmState | null>(null);

  const nameRef = useRef<HTMLInputElement>(null);
  const hostRef = useRef<HTMLInputElement>(null);
  const portRef = useRef<HTMLInputElement>(null);
  const usernameRef = useRef<HTMLInputElement>(null);
  const keyPathRef = useRef<HTMLInputElement>(null);

  const toastError = useCallback((e: unknown) => {
    window.WorkTools?.toast.error(e instanceof Error ? e.message : String(e));
  }, []);

  useEffect(() => {
    // 连接 + 活会话一起加载：默认连接若有活会话，自动恢复绑定
    Promise.all([listConnections(), listShells()])
      .then(([cs, ss]) => {
        setConnections(cs);
        const map: Record<string, { sessionId: string; name: string; user: string; host: string }> = {};
        for (const s of ss) {
          map[s.connection_id] = {
            sessionId: s.session_id,
            name: s.connection_name,
            user: s.username,
            host: s.host,
          };
        }
        setLiveShells(map);
        const first = cs[0];
        if (first) {
          setActiveId(first.id);
          if (map[first.id]) {
            const s = map[first.id];
            setShell({ id: s.sessionId, connectionId: first.id, name: s.name, user: s.user, host: s.host });
            setCwd('~');
            setTimeout(
              () =>
                setShellLog((ls) => [
                  ...ls,
                  { kind: 'sys', text: '已恢复会话绑定（页面重载后历史输出不保留）' },
                ]),
              0,
            );
          }
        }
      })
      .catch(toastError);
    listHistory().then(setHistory).catch(() => { /* 首次运行无文件 */ });
  }, []);

  // 会话日志自动滚到底部；会话绑定后聚焦输入行
  useEffect(() => {
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [shellLog]);
  useEffect(() => {
    if (shell) setTimeout(() => shellInputRef.current?.focus(), 50);
  }, [shell?.id]);

  const fieldRules: Record<FieldKey, (f: ConnectionForm) => string> = {
    name: (f) => (f.name.trim() ? '' : '请输入连接名称'),
    host: (f) => (f.host.trim() ? '' : '请输入主机地址'),
    port: (f) =>
      /^\d+$/.test(String(f.port)) && f.port >= 1 && f.port <= 65535 ? '' : '端口须为 1-65535 的数字',
    username: (f) => (f.username.trim() ? '' : '请输入用户名'),
    key_path: (f) =>
      f.auth_type === 'key' && !f.key_path.trim() ? '私钥认证需填写私钥文件路径' : '',
  };
  const fieldRefs: Record<FieldKey, RefObject<HTMLInputElement>> = {
    name: nameRef,
    host: hostRef,
    port: portRef,
    username: usernameRef,
    key_path: keyPathRef,
  };

  const validateField = (form: ConnectionForm, key: FieldKey): boolean => {
    const msg = fieldRules[key](form);
    const el = fieldRefs[key].current;
    if (el) {
      if (msg) window.WorkTools?.FieldError.show(el, msg);
      else window.WorkTools?.FieldError.clear(el);
    }
    return !msg;
  };

  const validateAll = (form: ConnectionForm): boolean => {
    const keys = Object.keys(fieldRules) as FieldKey[];
    let ok = true;
    for (const key of keys) {
      if (!validateField(form, key) && ok) {
        ok = false;
        fieldRefs[key].current?.focus();
        window.WorkTools?.toast.warning('请检查表单填写');
      }
    }
    return ok;
  };

  // ── 连接 CRUD ──
  const openAdd = () => setConnModal({ form: emptyForm(), testing: false, testMsg: '', testOk: false });
  const openEdit = (c: SshConnection) =>
    setConnModal({ form: { ...c, secret: '' }, testing: false, testMsg: '', testOk: false });

  const setForm = (patch: Partial<ConnectionForm>) => {
    setConnModal((m) => (m ? { ...m, form: { ...m.form, ...patch } } : m));
  };

  const handleSaveConnection = async () => {
    if (!connModal) return;
    if (!validateAll(connModal.form)) return;
    setSaving(true);
    try {
      const saved = await saveConnection(connModal.form);
      const cs = await listConnections();
      setConnections(cs);
      setActiveId(saved.id);
      setConnModal(null);
      window.WorkTools?.toast.success(`连接已保存：${saved.name}`);
    } catch (e) {
      toastError(e);
    } finally {
      setSaving(false);
    }
  };

  const handleTestConnection = async () => {
    if (!connModal) return;
    if (!validateAll(connModal.form)) return;
    setConnModal({ ...connModal, testing: true, testMsg: '', testOk: false });
    try {
      const r = await testConnection(connModal.form);
      setConnModal((m) => (m ? { ...m, testing: false, testMsg: r.message, testOk: r.ok } : m));
    } catch (e) {
      setConnModal((m) =>
        (m ? { ...m, testing: false, testMsg: e instanceof Error ? e.message : String(e), testOk: false } : m)
      );
    }
  };

  const handleDeleteConnection = (c: SshConnection) => {
    setConfirm({
      title: '删除连接',
      message: `确定删除连接「${c.name}」（${c.username}@${c.host}:${c.port}）吗？`,
      onConfirm: () => {
        deleteConnection(c.id)
          .then(async () => {
            const cs = await listConnections();
            setConnections(cs);
            if (activeId === c.id) {
              setActiveId(cs[0]?.id ?? '');
            }
            if (shell?.connectionId === c.id) {
              closeShell(shell.id).catch(() => {});
              setShell(null);
              setShellLog([]);
              setCwd('~');
            }
            setLiveShells((m) => {
              const n = { ...m };
              delete n[c.id];
              return n;
            });
            window.WorkTools?.toast.success('连接已删除');
          })
          .catch(toastError);
        setConfirm(null);
      },
    });
  };

  // ── 持久会话 ──
  const appendLog = (kind: 'cmd' | 'out' | 'sys' | 'err', text: string) =>
    setShellLog((ls) => [...ls, { kind, text }]);

  // 选择连接：若该连接有活会话，自动绑定（不重复建连）
  const selectConn = (c: SshConnection) => {
    setActiveId(c.id);
    const live = liveShells[c.id];
    if (live && shell?.connectionId !== c.id) {
      setShell({
        id: live.sessionId,
        connectionId: c.id,
        name: live.name,
        user: live.user,
        host: live.host,
      });
      setCwd('~');
      appendLog('sys', `已绑定到「${c.name}」的活会话（${live.user}@${live.host}）`);
    }
  };

  const openShellFor = async (connId: string) => {
    setShellBusy(true);
    try {
      const r = await openShell(connId);
      setShell({
        id: r.session_id,
        connectionId: connId,
        name: r.connection_name,
        user: r.username,
        host: r.host,
      });
      setCwd(r.cwd || '~');
      setLiveShells((m) => ({
        ...m,
        [connId]: {
          sessionId: r.session_id,
          name: r.connection_name,
          user: r.username,
          host: r.host,
        },
      }));
      appendLog('sys', `会话已打开：${r.username}@${r.host}${r.reused ? '（复用已存在的会话）' : ''}`);
      appendLog('sys', 'cd / env 状态跨命令保留；不支持交互式程序（vim/top），闲置 10 分钟自动断开');
    } catch (e) {
      toastError(e);
    } finally {
      setShellBusy(false);
    }
  };

  const openShellNow = () => {
    if (shellBusy) return;
    if (!activeId || !activeConn) {
      window.WorkTools?.toast.warning('请先选择左侧连接');
      return;
    }
    if (shell && shell.connectionId === activeId) {
      window.WorkTools?.toast.info('该连接的会话已打开');
      return;
    }
    if (shell) {
      const old = shell;
      setConfirm({
        title: '切换会话',
        message: `当前已打开「${old.name}」的会话，关闭并打开「${activeConn.name}」的新会话吗？`,
        onConfirm: () => {
          closeShell(old.id).catch(() => {});
          setShell(null);
          setShellLog([]);
          setConfirm(null);
          openShellFor(activeId);
        },
      });
      return;
    }
    openShellFor(activeId);
  };

  const runShellNow = async () => {
    if (shellBusy || !shell) return;
    const cmd = shellCmd.trim();
    if (!cmd) {
      window.WorkTools?.toast.warning('请输入命令');
      return;
    }
    appendLog('cmd', `${shell.user}@${shell.host}:${cwd}$ ${cmd}`);
    setShellHist((h) => [...h.slice(-100), cmd]);
    setHistIdx(-1);
    setShellCmd('');
    setShellBusy(true);
    try {
      const r = await runShellCmd(shell.id, cmd, timeoutSec * 1000);
      if (r.result.output) appendLog('out', r.result.output);
      setCwd(r.result.cwd || cwd);
      // 终端语义：成功不打扰，仅非零退出码/异常状态显式提示
      if (r.result.exit_code !== 0 && !r.result.timed_out) {
        appendLog('err', `exit ${r.result.exit_code} · ${r.result.duration_ms}ms`);
      }
      if (r.result.truncated) appendLog('sys', '⚠ 输出超过 512KB 已截断');
      if (r.result.timed_out) {
        appendLog('err', `⚠ 读取超时（${timeoutSec}s）：命令可能仍在远端运行，残余输出会混入下一条结果`);
      }
      setHistory(r.history);
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      appendLog('err', `✕ ${msg}`);
      if (msg.includes('会话不存在') || msg.includes('已失效') || msg.includes('已断开')) {
        setShell(null);
      }
    } finally {
      setShellBusy(false);
      setTimeout(() => shellInputRef.current?.focus(), 50);
    }
  };

  // 终端式输入：Enter 执行（中文输入法组合态不触发）、↑/↓ 翻本会话历史、Ctrl+L 清屏
  const handleShellKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing) return;
    if (e.key === 'Enter') {
      runShellNow();
    } else if (e.ctrlKey && e.key.toLowerCase() === 'l') {
      e.preventDefault();
      setShellLog([]);
    } else if (e.key === 'ArrowUp') {
      if (shellHist.length === 0) return;
      e.preventDefault();
      const idx = histIdx < 0 ? shellHist.length - 1 : Math.max(0, histIdx - 1);
      setHistIdx(idx);
      setShellCmd(shellHist[idx]);
    } else if (e.key === 'ArrowDown') {
      if (histIdx < 0) return;
      e.preventDefault();
      const idx = histIdx + 1;
      if (idx >= shellHist.length) {
        setHistIdx(-1);
        setShellCmd('');
      } else {
        setHistIdx(idx);
        setShellCmd(shellHist[idx]);
      }
    }
  };

  const closeShellNow = () => {
    if (!shell) return;
    const cur = shell;
    setConfirm({
      title: '关闭会话',
      message: `确定关闭「${cur.name}」的持久会话吗？会话内的 shell 状态将丢失。`,
      onConfirm: () => {
        closeShell(cur.id).catch(toastError);
        setShell(null);
        setShellLog([]);
        setCwd('~');
        setLiveShells((m) => {
          const n = { ...m };
          delete n[cur.connectionId];
          return n;
        });
        setConfirm(null);
      },
    });
  };

  // ── 历史 ──
  const handleDeleteHistory = (h: CommandHistoryEntry) => {
    setConfirm({
      title: '删除历史记录',
      message: `确定删除这条命令历史吗？\n${h.command.slice(0, 80)}`,
      onConfirm: () => {
        deleteHistory(h.id).then(setHistory).catch(toastError);
        setConfirm(null);
      },
    });
  };

  const handleClearHistory = () => {
    if (history.length === 0) return;
    setConfirm({
      title: '清空历史记录',
      message: `确定清空全部 ${history.length} 条命令历史吗？此操作不可恢复。`,
      onConfirm: () => {
        clearHistory().then(setHistory).catch(toastError);
        setConfirm(null);
      },
    });
  };

  const activeConn = connections.find((c) => c.id === activeId) ?? null;

  return (
    <div className="app">
      {/* ── 左：连接管理 ── */}
      <aside className={`conn-panel${connOpen ? '' : ' collapsed'}`}>
        <div className="panel-header">
          <button className="hist-toggle" title={connOpen ? '收起连接面板' : '展开连接面板'} onClick={toggleConn}>
            {connOpen ? '▾' : '▸'}
          </button>
          <span>连接</span>
          <button className="wt-btn wt-btn--secondary wt-btn--sm" onClick={openAdd}>
            + 添加
          </button>
        </div>
        <div className="panel-body">
          {connections.length === 0 ? (
            <div className="wt-empty-state">暂无连接，点击「添加」创建</div>
          ) : (
            connections.map((c) => (
              <div
                className={`conn-item ${c.id === activeId ? 'conn-item--active' : ''}`}
                key={c.id}
                onClick={() => selectConn(c)}
                title={`${c.username}@${c.host}:${c.port}`}
              >
                <div className="conn-line1">
                  <span className={`auth-tag auth-tag--${c.auth_type}`}>
                    {c.auth_type === 'key' ? 'KEY' : 'PWD'}
                  </span>
                  <span className="conn-name">{c.name}</span>
                  {liveShells[c.id] && <span className="conn-session-dot" title="该连接有活会话" />}
                </div>
                <div className="conn-line2">
                  {c.username}@{c.host}:{c.port}
                </div>
                <div className="conn-actions">
                  <button
                    className="wt-btn wt-btn--ghost wt-btn--sm"
                    title="编辑连接"
                    onClick={(e) => { e.stopPropagation(); openEdit(c); }}
                  >
                    编辑
                  </button>
                  <button
                    className="wt-btn wt-btn--ghost wt-btn--sm"
                    title="删除连接"
                    onClick={(e) => { e.stopPropagation(); handleDeleteConnection(c); }}
                  >
                    ✕
                  </button>
                </div>
              </div>
            ))
          )}
        </div>
      </aside>

      {/* ── 主区：持久会话终端 ── */}
      <main className="main">
        <div className="conn-head shell-head">
          {shell ? (
            <>
              <span className="shell-dot" />
              <span className="conn-head-name" title={shell.name}>{shell.name}</span>
              <span className="conn-head-detail">
                {shell.user}@{shell.host}:{cwd}
              </span>
              <label className="timeout-label">
                超时(秒)
                <input
                  className="wt-form-input timeout-input"
                  type="number"
                  min={1}
                  max={25}
                  value={timeoutSec}
                  onChange={(e) => setTimeoutSec(Math.min(25, Math.max(1, Number(e.target.value) || 25)))}
                />
              </label>
              <button className="wt-btn wt-btn--secondary wt-btn--sm" onClick={closeShellNow}>
                关闭会话
              </button>
            </>
          ) : (
            <>
              {activeConn ? (
                <>
                  <span className="conn-head-name">{activeConn.name}</span>
                  <span className="conn-head-detail">
                    {activeConn.username}@{activeConn.host}:{activeConn.port}
                  </span>
                </>
              ) : (
                <span className="conn-head-detail">请先在左侧选择或创建连接</span>
              )}
              <button
                className="wt-btn wt-btn--primary wt-btn--sm run-btn"
                onClick={openShellNow}
                disabled={!activeId || shellBusy}
              >
                {shellBusy && <span className="wt-spinner" />}
                打开会话
              </button>
            </>
          )}
        </div>

        <section className="term-card">
          <pre
            className="term-view shell-log"
            ref={logRef}
            onClick={() => shellInputRef.current?.focus()}
          >
            {shellLog.map((l, i) => (
              <div key={i} className={`shell-line shell-line--${l.kind}`}>{l.text}</div>
            ))}
            {shell ? (
              <div className="shell-active">
                <span className="shell-prompt">{shell.user}@{shell.host}:{cwd}$</span>
                <input
                  ref={shellInputRef}
                  className="shell-input"
                  value={shellCmd}
                  disabled={shellBusy}
                  spellCheck={false}
                  autoCapitalize="off"
                  autoComplete="off"
                  placeholder={shellBusy ? '执行中…' : '输入命令，Enter 执行；↑/↓ 历史；Ctrl+L 清屏'}
                  onChange={(e) => setShellCmd(e.target.value)}
                  onKeyDown={handleShellKey}
                />
              </div>
            ) : (
              <span className="log-hint">
                {activeConn
                  ? '点击「打开会话」，像在服务器终端上一样连续执行命令（cd/env 状态保留）'
                  : '请先在左侧选择或创建连接'}
              </span>
            )}
          </pre>
        </section>
      </main>

      {/* ── 右：命令历史 ── */}
      <aside className={`history-panel${histOpen ? '' : ' collapsed'}`}>
        <div className="panel-header">
          <button className="hist-toggle" title={histOpen ? '收起历史' : '展开历史'} onClick={toggleHist}>
            {histOpen ? '▾' : '▸'}
          </button>
          <span>命令历史</span>
          <button className="wt-btn wt-btn--ghost wt-btn--sm" onClick={handleClearHistory} disabled={history.length === 0}>
            清空
          </button>
        </div>
        <div className="panel-body">
          {history.length === 0 ? (
            <div className="wt-empty-state">暂无命令历史</div>
          ) : (
            history.map((h) => (
              <div
                className="history-item"
                key={h.id}
                onClick={() => {
                  setShellCmd(h.command);
                  setTimeout(() => shellInputRef.current?.focus(), 30);
                }}
                title={h.command}
              >
                <div className="history-cmd">{h.command}</div>
                <div className="history-meta">
                  <span className={h.exit_code === 0 ? 'exit-ok' : 'exit-err'}>exit {h.exit_code}</span>
                  <span>{h.connection_name}</span>
                  <span>{h.duration_ms}ms</span>
                </div>
                <div className="history-time">
                  {new Date(h.created_at * 1000).toLocaleString('zh-CN', { hour12: false })}
                </div>
                <button
                  className="wt-btn wt-btn--ghost wt-btn--sm history-del"
                  title="删除此记录"
                  onClick={(e) => { e.stopPropagation(); handleDeleteHistory(h); }}
                >
                  ✕
                </button>
              </div>
            ))
          )}
        </div>
      </aside>

      {/* ── 连接表单弹窗 ── */}
      {connModal && (
        <div className="wt-modal-overlay" onClick={() => setConnModal(null)}>
          <div className="wt-modal conn-modal" onClick={(e) => e.stopPropagation()}>
            <div className="wt-modal-header">
              <h3>{connModal.form.id ? '编辑连接' : '添加连接'}</h3>
            </div>
            <div className="wt-modal-body modal-form">
              <div className="form-row">
                <div className="form-field">
                  <label className="wt-form-label">名称</label>
                  <input
                    ref={nameRef}
                    className="wt-form-input"
                    placeholder="如：生产 Web 服务器"
                    value={connModal.form.name}
                    onChange={(e) => setForm({ name: e.target.value })}
                    onBlur={() => validateField(connModal.form, 'name')}
                  />
                </div>
                <div className="form-field">
                  <label className="wt-form-label">认证方式</label>
                  <select
                    className="wt-form-input"
                    value={connModal.form.auth_type}
                    onChange={(e) => setForm({ auth_type: e.target.value as AuthType })}
                  >
                    <option value="password">密码</option>
                    <option value="key">私钥文件</option>
                  </select>
                </div>
              </div>
              <div className="form-row">
                <div className="form-field">
                  <label className="wt-form-label">主机</label>
                  <input
                    ref={hostRef}
                    className="wt-form-input"
                    value={connModal.form.host}
                    onChange={(e) => setForm({ host: e.target.value })}
                    onBlur={() => validateField(connModal.form, 'host')}
                  />
                </div>
                <div className="form-field field-port">
                  <label className="wt-form-label">端口</label>
                  <input
                    ref={portRef}
                    className="wt-form-input"
                    type="number"
                    min={1}
                    max={65535}
                    value={connModal.form.port}
                    onChange={(e) => setForm({ port: Number(e.target.value) || 0 })}
                    onBlur={() => validateField(connModal.form, 'port')}
                  />
                </div>
              </div>
              <div className="form-row">
                <div className="form-field">
                  <label className="wt-form-label">用户名</label>
                  <input
                    ref={usernameRef}
                    className="wt-form-input"
                    value={connModal.form.username}
                    onChange={(e) => setForm({ username: e.target.value })}
                    onBlur={() => validateField(connModal.form, 'username')}
                  />
                </div>
              </div>
              {connModal.form.auth_type === 'key' && (
                <div className="form-row">
                  <div className="form-field">
                    <label className="wt-form-label">私钥文件路径</label>
                    <input
                      ref={keyPathRef}
                      className="wt-form-input"
                      placeholder="如 C:/Users/xx/.ssh/id_rsa"
                      value={connModal.form.key_path}
                      onChange={(e) => setForm({ key_path: e.target.value })}
                      onBlur={() => validateField(connModal.form, 'key_path')}
                    />
                  </div>
                </div>
              )}
              <div className="form-row">
                <div className="form-field">
                  <label className="wt-form-label">
                    {connModal.form.auth_type === 'password'
                      ? '密码（编辑时留空 = 保留原密码）'
                      : '私钥口令（留空 = 无口令；编辑时留空 = 保留原口令）'}
                  </label>
                  <input
                    className="wt-form-input"
                    type="password"
                    value={connModal.form.secret}
                    onChange={(e) => setForm({ secret: e.target.value })}
                  />
                </div>
              </div>
              {connModal.testMsg && (
                <div className={`test-msg ${connModal.testOk ? 'test-msg--ok' : 'test-msg--err'}`}>
                  {connModal.testMsg}
                </div>
              )}
            </div>
            <div className="wt-modal-footer">
              <button
                className="wt-btn wt-btn--secondary"
                onClick={handleTestConnection}
                disabled={connModal.testing || saving}
              >
                {connModal.testing && <span className="wt-spinner" />}
                {connModal.testing ? '测试中…' : '测试连接'}
              </button>
              <button
                className="wt-btn wt-btn--primary"
                onClick={handleSaveConnection}
                disabled={connModal.testing || saving}
              >
                {saving && <span className="wt-spinner" />}
                {saving ? '保存中…' : '保存'}
              </button>
              <button className="wt-btn wt-btn--ghost" onClick={() => setConnModal(null)}>
                取消
              </button>
            </div>
          </div>
        </div>
      )}

      {/* ── 删除/清空确认 ── */}
      {confirm && (
        <div className="wt-modal-overlay" onClick={() => setConfirm(null)}>
          <div className="wt-modal" onClick={(e) => e.stopPropagation()}>
            <div className="wt-modal-header">
              <h3>{confirm.title}</h3>
            </div>
            <div className="wt-modal-body" style={{ whiteSpace: 'pre-wrap' }}>
              {confirm.message}
            </div>
            <div className="wt-modal-footer">
              <button className="wt-btn wt-btn--secondary" onClick={() => setConfirm(null)}>
                取消
              </button>
              <button className="wt-btn wt-btn--danger" onClick={confirm.onConfirm}>
                确定
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
