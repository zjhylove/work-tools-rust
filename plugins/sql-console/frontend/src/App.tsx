import { useCallback, useEffect, useRef, useState } from 'react';
import type { RefObject } from 'react';
import './App.css';
import type { ConnectionForm, ConnectionInfo, DbType, HistoryEntry, QueryResult } from './types';
import {
  runQuery,
  testConnection,
  saveConnection,
  listConnections,
  deleteConnection,
  listHistory,
  deleteHistory,
  clearHistory,
} from './api';

interface ConfirmState {
  title: string;
  message: string;
  onConfirm: () => void;
}

const DEFAULT_PORTS: Record<DbType, number> = { mysql: 3306, postgresql: 5432 };

const emptyForm = (): ConnectionForm => ({
  id: '',
  name: '',
  db_type: 'mysql',
  host: '127.0.0.1',
  port: 3306,
  database: '',
  username: 'root',
  password: '',
});

export default function App() {
  const [apiReady, setApiReady] = useState(false);
  const [connections, setConnections] = useState<ConnectionInfo[]>([]);
  const [activeId, setActiveId] = useState('');
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  // 历史面板折叠（持久化；默认收起，让主区聚焦）
  const [histOpen, setHistOpen] = useState(() => { try { return localStorage.getItem('wt_hist_open_sql') === '1'; } catch { return false; } });
  const toggleHist = () => setHistOpen((v) => { const nv = !v; try { localStorage.setItem('wt_hist_open_sql', nv ? '1' : '0'); } catch { /* 沙箱 iframe 无存储权限 */ } return nv; });
  // 连接面板折叠（持久化；默认展开）
  const [connOpen, setConnOpen] = useState(() => { try { return localStorage.getItem('wt_conn_open_sql') !== '0'; } catch { return true; } });
  const toggleConn = () => setConnOpen((v) => { const nv = !v; try { localStorage.setItem('wt_conn_open_sql', nv ? '1' : '0'); } catch { /* 沙箱 iframe 无存储权限 */ } return nv; });

  const [sql, setSql] = useState('');
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<QueryResult | null>(null);

  // 连接表单弹窗：null = 关闭；form.password 编辑时留空 = 保留原密码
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
  const databaseRef = useRef<HTMLInputElement>(null);
  const usernameRef = useRef<HTMLInputElement>(null);
  const sqlRef = useRef<HTMLTextAreaElement>(null);

  const toastError = useCallback((e: unknown) => {
    window.WorkTools?.toast.error(e instanceof Error ? e.message : String(e));
  }, []);

  useEffect(() => {
    const t = setInterval(() => {
      if (window.pluginAPI) {
        clearInterval(t);
        setApiReady(true);
      }
    }, 100);
    return () => clearInterval(t);
  }, []);

  useEffect(() => {
    if (!apiReady) return;
    listConnections().then((cs) => {
      setConnections(cs);
      if (cs.length > 0) setActiveId(cs[0].id);
    }).catch(toastError);
    listHistory().then(setHistory).catch(() => { /* 首次运行无文件 */ });
  }, [apiReady, toastError]);

  // ── 校验（逐字段，失焦触发单字段，保存/测试前全量） ──
  type FieldKey = 'name' | 'host' | 'port' | 'database' | 'username';
  const fieldRules: Record<FieldKey, (v: string) => string> = {
    name: (v) => (v.trim() ? '' : '请输入连接名称'),
    host: (v) => (v.trim() ? '' : '请输入主机地址'),
    port: (v) => (/^\d+$/.test(v.trim()) && Number(v) >= 1 && Number(v) <= 65535 ? '' : '端口须为 1-65535 的数字'),
    database: (v) => (v.trim() ? '' : '请输入数据库名'),
    username: (v) => (v.trim() ? '' : '请输入用户名'),
  };
  const fieldRefs: Record<FieldKey, RefObject<HTMLInputElement>> = {
    name: nameRef,
    host: hostRef,
    port: portRef,
    database: databaseRef,
    username: usernameRef,
  };

  const validateField = (form: ConnectionForm, key: FieldKey): boolean => {
    const msg = fieldRules[key](String(form[key]));
    const el = fieldRefs[key].current;
    if (el) {
      if (msg) window.WorkTools?.FieldError.show(el, msg);
      else window.WorkTools?.FieldError.clear(el);
    }
    return !msg;
  };

  const validateAll = (form: ConnectionForm): boolean => {
    let ok = true;
    const keys = Object.keys(fieldRules) as FieldKey[];
    for (const key of keys) {
      if (!validateField(form, key) && ok) {
        ok = false;
        fieldRefs[key].current?.focus();
        window.WorkTools?.toast.warning('请检查表单填写');
      }
    }
    return ok;
  };

  const clearFieldError = (ref: React.RefObject<HTMLInputElement | null>) => {
    if (ref.current) window.WorkTools?.FieldError.clear(ref.current);
  };

  // ── 连接 CRUD ──
  const openAdd = () => setConnModal({ form: emptyForm(), testing: false, testMsg: '', testOk: false });
  const openEdit = (c: ConnectionInfo) =>
    setConnModal({ form: { ...c, password: '' }, testing: false, testMsg: '', testOk: false });

  const setForm = (patch: Partial<ConnectionForm>) => {
    setConnModal((m) => (m ? { ...m, form: { ...m.form, ...patch } } : m));
  };

  const handleDbTypeChange = (t: DbType) => {
    setConnModal((m) => {
      if (!m) return m;
      const oldDefault = DEFAULT_PORTS[m.form.db_type];
      const port = !m.form.port || m.form.port === oldDefault ? DEFAULT_PORTS[t] : m.form.port;
      return { ...m, form: { ...m.form, db_type: t, port } };
    });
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
      setConnModal((m) => (m ? { ...m, testing: false, testMsg: e instanceof Error ? e.message : String(e), testOk: false } : m));
    }
  };

  const handleDeleteConnection = (c: ConnectionInfo) => {
    setConfirm({
      title: '删除连接',
      message: `确定删除连接「${c.name}」（${c.database}@${c.host}）吗？`,
      onConfirm: () => {
        deleteConnection(c.id)
          .then(async () => {
            const cs = await listConnections();
            setConnections(cs);
            if (activeId === c.id) {
              setActiveId(cs[0]?.id ?? '');
              setResult(null);
            }
            window.WorkTools?.toast.success('连接已删除');
          })
          .catch(toastError);
        setConfirm(null);
      },
    });
  };

  // ── 执行查询 ──
  const handleRun = useCallback(async () => {
    if (running) return;
    if (!activeId) {
      window.WorkTools?.toast.warning('请先选择左侧连接');
      return;
    }
    const text = sql.trim();
    if (!text) {
      window.WorkTools?.toast.warning('请输入 SQL 语句');
      return;
    }
    setRunning(true);
    try {
      const r = await runQuery(activeId, text);
      setResult(r.result);
      setHistory(r.history);
      window.WorkTools?.toast.success(`查询完成 · ${r.result.rows_returned} 行 · ${r.result.duration_ms}ms`);
    } catch (e) {
      toastError(e);
    } finally {
      setRunning(false);
    }
  }, [activeId, running, sql, toastError]);

  // ── 历史 ──
  const handleDeleteHistory = (h: HistoryEntry) => {
    setConfirm({
      title: '删除历史记录',
      message: `确定删除这条查询历史吗？\n${h.sql.slice(0, 80)}`,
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
      message: `确定清空全部 ${history.length} 条查询历史吗？此操作不可恢复。`,
      onConfirm: () => {
        clearHistory().then(setHistory).catch(toastError);
        setConfirm(null);
      },
    });
  };

  const cellText = (v: unknown): string => (v === null ? 'NULL' : String(v));

  const activeConn = connections.find((c) => c.id === activeId) ?? null;
  const nonEmptySql = sql.trim().length > 0;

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
                onClick={() => setActiveId(c.id)}
                title={`${c.username}@${c.host}:${c.port}/${c.database}`}
              >
                <div className="conn-line1">
                  <span className={`db-tag db-tag--${c.db_type}`}>
                    {c.db_type === 'mysql' ? 'MySQL' : 'PG'}
                  </span>
                  <span className="conn-name">{c.name}</span>
                </div>
                <div className="conn-line2">
                  {c.host}:{c.port}/{c.database}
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

      {/* ── 中：编辑器 + 结果 ── */}
      <main className="main">
        <div className="editor-wrap">
          <div className="editor-head">
            <span className="readonly-hint">只读模式：仅允许 SELECT / SHOW / DESCRIBE / EXPLAIN / WITH</span>
            {activeConn && (
              <span className="active-conn">
                {activeConn.name} · {activeConn.database}@{activeConn.host}
              </span>
            )}
          </div>
          <textarea
            ref={sqlRef}
            className="wt-form-input sql-editor"
            placeholder={
              activeConn
                ? '输入 SQL（Ctrl+Enter 执行）…'
                : '请先在左侧选择或创建连接…'
            }
            value={sql}
            disabled={!activeConn || running}
            onChange={(e) => setSql(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) handleRun();
            }}
          />
          <div className="run-row">
            <button
              className="wt-btn wt-btn--primary send-btn"
              onClick={handleRun}
              disabled={!activeConn || running || !nonEmptySql}
            >
              {running && <span className="wt-spinner" />}
              {running ? '执行中…' : '运行'}
            </button>
            <span className="run-hint">Ctrl+Enter</span>
          </div>
        </div>

        <section className="result-card">
          {result ? (
            <>
              <div className="resp-head">
                <span className="result-meta">
                  {result.rows_returned} 行 · {result.duration_ms} ms
                </span>
                {result.truncated && (
                  <span className="truncated-warn">⚠ 超出展示上限，仅显示部分行</span>
                )}
              </div>
              <div className="result-scroll">
                <table className="result-table">
                  <thead>
                    <tr>
                      {result.columns.map((c, i) => (
                        <th key={i} title={c}>{c}</th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {result.rows.map((row, ri) => (
                      <tr key={ri}>
                        {row.map((v, ci) => (
                          <td
                            key={ci}
                            className={v === null ? 'null-cell' : ''}
                            title={cellText(v)}
                          >
                            {cellText(v)}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
                {result.rows.length === 0 && <div className="wt-empty-state">查询成功，0 行结果</div>}
              </div>
            </>
          ) : (
            <div className="wt-empty-state">选择连接并执行 SQL 查看结果</div>
          )}
        </section>
      </main>

      {/* ── 右：查询历史 ── */}
      <aside className={`history-panel${histOpen ? '' : ' collapsed'}`}>
        <div className="panel-header">
          <button className="hist-toggle" title={histOpen ? '收起历史' : '展开历史'} onClick={toggleHist}>
            {histOpen ? '▾' : '▸'}
          </button>
          <span>查询历史</span>
          <button
            className="wt-btn wt-btn--ghost wt-btn--sm"
            onClick={handleClearHistory}
            disabled={history.length === 0}
          >
            清空
          </button>
        </div>
        <div className="panel-body">
          {history.length === 0 ? (
            <div className="wt-empty-state">暂无查询历史</div>
          ) : (
            history.map((h) => (
              <div className="history-item" key={h.id} onClick={() => setSql(h.sql)} title={h.sql}>
                <div className="history-sql">{h.sql}</div>
                <div className="history-meta">
                  <span>{h.connection_name}</span>
                  <span>{h.rows} 行</span>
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
                    placeholder="如：本地开发库"
                    value={connModal.form.name}
                    onChange={(e) => setForm({ name: e.target.value })}
                    onBlur={() => validateField(connModal.form, 'name')}
                    onFocus={() => clearFieldError(nameRef)}
                  />
                </div>
                <div className="form-field">
                  <label className="wt-form-label">类型</label>
                  <select
                    className="wt-form-input"
                    value={connModal.form.db_type}
                    onChange={(e) => handleDbTypeChange(e.target.value as DbType)}
                  >
                    <option value="mysql">MySQL / MariaDB</option>
                    <option value="postgresql">PostgreSQL</option>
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
                    onChange={(e) => { setForm({ host: e.target.value }); clearFieldError(hostRef); }}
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
                    onChange={(e) => { setForm({ port: Number(e.target.value) || 0 }); clearFieldError(portRef); }}
                    onBlur={() => validateField(connModal.form, 'port')}
                  />
                </div>
              </div>
              <div className="form-row">
                <div className="form-field">
                  <label className="wt-form-label">数据库</label>
                  <input
                    ref={databaseRef}
                    className="wt-form-input"
                    value={connModal.form.database}
                    onChange={(e) => { setForm({ database: e.target.value }); clearFieldError(databaseRef); }}
                    onBlur={() => validateField(connModal.form, 'database')}
                  />
                </div>
                <div className="form-field">
                  <label className="wt-form-label">用户名</label>
                  <input
                    ref={usernameRef}
                    className="wt-form-input"
                    value={connModal.form.username}
                    onChange={(e) => { setForm({ username: e.target.value }); clearFieldError(usernameRef); }}
                    onBlur={() => validateField(connModal.form, 'username')}
                  />
                </div>
              </div>
              <div className="form-row">
                <div className="form-field">
                  <label className="wt-form-label">密码（编辑时留空 = 保留原密码）</label>
                  <input
                    className="wt-form-input"
                    type="password"
                    value={connModal.form.password}
                    onChange={(e) => setForm({ password: e.target.value })}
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
