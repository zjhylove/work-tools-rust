import { useCallback, useEffect, useRef, useState } from 'react';
import './App.css';
import type { HeaderPair, HistoryEntry, HttpMethod, HttpResponse, SendRequestParams } from './types';
import { sendRequest, listHistory, deleteHistory, clearHistory } from './api';

const METHODS: HttpMethod[] = ['GET', 'POST', 'PUT', 'DELETE', 'PATCH', 'HEAD', 'OPTIONS'];

type AuthType = 'none' | 'basic' | 'bearer';

interface ConfirmState {
  title: string;
  message: string;
  onConfirm: () => void;
}

export default function App() {
  const [method, setMethod] = useState<HttpMethod>('GET');
  const [url, setUrl] = useState('https://');
  const [headers, setHeaders] = useState<HeaderPair[]>([{ key: '', value: '' }]);
  const [body, setBody] = useState('');
  const [authType, setAuthType] = useState<AuthType>('none');
  const [basicUser, setBasicUser] = useState('');
  const [basicPass, setBasicPass] = useState('');
  const [bearerToken, setBearerToken] = useState('');
  const [timeoutSec, setTimeoutSec] = useState(30);

  const [loading, setLoading] = useState(false);
  const [response, setResponse] = useState<HttpResponse | null>(null);
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  // 历史面板折叠（持久化；默认收起，让主区聚焦）
  const [histOpen, setHistOpen] = useState(() => { try { return localStorage.getItem('wt_hist_open_http') === '1'; } catch { return false; } });
  const toggleHist = () => setHistOpen((v) => { const nv = !v; try { localStorage.setItem('wt_hist_open_http', nv ? '1' : '0'); } catch { /* 沙箱 iframe 无存储权限 */ } return nv; });
  const [reqTab, setReqTab] = useState<'headers' | 'body'>('headers');
  const [respTab, setRespTab] = useState<'body' | 'headers'>('body');
  const [pretty, setPretty] = useState(true);
  const [confirm, setConfirm] = useState<ConfirmState | null>(null);

  const urlInputRef = useRef<HTMLInputElement>(null);

  const toastError = useCallback((e: unknown) => {
    window.WorkTools?.toast.error(e instanceof Error ? e.message : String(e));
  }, []);

  useEffect(() => {
    listHistory()
      .then(setHistory)
      .catch(() => {
        /* 首次运行无历史文件，静默 */
      });
  }, []);

  // ── 校验：URL 必填 + http(s) 前缀；失焦触发，输入清除 ──
  const validateUrlField = useCallback((): boolean => {
    const el = urlInputRef.current;
    const value = url.trim();
    let msg = '';
    if (!value || value === 'https://') msg = '请输入请求 URL';
    else if (!/^https?:\/\//i.test(value)) msg = 'URL 必须以 http:// 或 https:// 开头';
    if (el) {
      if (msg) window.WorkTools?.FieldError.show(el, msg);
      else window.WorkTools?.FieldError.clear(el);
    }
    return !msg;
  }, [url]);

  const handleUrlChange = (v: string) => {
    setUrl(v);
    if (urlInputRef.current) window.WorkTools?.FieldError.clear(urlInputRef.current);
  };

  // ── 请求头 KV 编辑 ──
  const updateHeader = (i: number, field: keyof HeaderPair, v: string) => {
    setHeaders((hs) => hs.map((h, idx) => (idx === i ? { ...h, [field]: v } : h)));
  };
  const addHeader = () => setHeaders((hs) => [...hs, { key: '', value: '' }]);
  const removeHeader = (i: number) =>
    setHeaders((hs) => (hs.length > 1 ? hs.filter((_, idx) => idx !== i) : [{ key: '', value: '' }]));

  const handleSend = async () => {
    if (!validateUrlField()) return;
    const params: SendRequestParams = {
      method,
      url: url.trim(),
      headers: headers.filter((h) => h.key.trim() !== ''),
      timeout_ms: Math.min(Math.max(timeoutSec, 1), 300) * 1000,
    };
    if (body.trim() && method !== 'GET' && method !== 'HEAD') params.body = body;
    if (authType === 'basic') params.auth = { type: 'basic', username: basicUser, password: basicPass };
    if (authType === 'bearer') params.auth = { type: 'bearer', token: bearerToken };

    setLoading(true);
    try {
      const r = await sendRequest(params);
      setResponse(r.response);
      setHistory(r.history);
      window.WorkTools?.toast.success(`请求完成 · HTTP ${r.response.status}`);
    } catch (e) {
      toastError(e);
    } finally {
      setLoading(false);
    }
  };

  const handleHistoryClick = (h: HistoryEntry) => {
    if ((METHODS as string[]).includes(h.method)) setMethod(h.method as HttpMethod);
    setUrl(h.url);
    if (urlInputRef.current) window.WorkTools?.FieldError.clear(urlInputRef.current);
  };

  const handleDeleteHistory = (h: HistoryEntry) => {
    setConfirm({
      title: '删除历史记录',
      message: `确定删除这条请求历史吗？\n${h.method} ${h.url}`,
      onConfirm: () => {
        deleteHistory(h.id)
          .then(setHistory)
          .catch(toastError);
        setConfirm(null);
      },
    });
  };

  const handleClearHistory = () => {
    if (history.length === 0) return;
    setConfirm({
      title: '清空历史记录',
      message: `确定清空全部 ${history.length} 条请求历史吗？此操作不可恢复。`,
      onConfirm: () => {
        clearHistory()
          .then(setHistory)
          .catch(toastError);
        setConfirm(null);
      },
    });
  };

  // ── 响应展示 ──
  const bodyIsJson = (() => {
    if (!response) return false;
    try {
      JSON.parse(response.body);
      return true;
    } catch {
      return false;
    }
  })();

  const displayBody = (): string => {
    if (!response) return '';
    if (!pretty || !bodyIsJson) return response.body;
    try {
      return JSON.stringify(JSON.parse(response.body), null, 2);
    } catch {
      return response.body;
    }
  };

  const copyText = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      window.WorkTools?.toast.success('已复制到剪贴板');
    } catch {
      // sandbox iframe 可能禁用 async clipboard，退回 execCommand
      const ta = document.createElement('textarea');
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
      window.WorkTools?.toast.success('已复制到剪贴板');
    }
  };

  const formatBytes = (n: number): string => {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / 1024 / 1024).toFixed(2)} MB`;
  };

  const statusClass = (s: number): string => (s < 300 ? 'ok' : s < 400 ? 'warn' : 'err');
  const nonEmptyHeaders = headers.filter((h) => h.key.trim() !== '').length;

  return (
    <div className="app">
      {/* ── 历史侧栏 ── */}
      <aside className={`history-panel${histOpen ? '' : ' collapsed'}`}>
        <div className="history-header">
          <button className="hist-toggle" title={histOpen ? '收起历史' : '展开历史'} onClick={toggleHist}>
            {histOpen ? '▾' : '▸'}
          </button>
          <span>请求历史</span>
          <button
            className="wt-btn wt-btn--ghost wt-btn--sm"
            onClick={handleClearHistory}
            disabled={history.length === 0}
          >
            清空
          </button>
        </div>
        <div className="history-list">
          {history.length === 0 ? (
            <div className="wt-empty-state">暂无请求历史</div>
          ) : (
            history.map((h) => (
              <div className="history-item" key={h.id} onClick={() => handleHistoryClick(h)}>
                <div className="history-main">
                  <div className="history-line1">
                    <span className="method-tag">{h.method}</span>
                    <span className="history-url" title={h.url}>
                      {h.url}
                    </span>
                  </div>
                  <div className="history-meta">
                    <span>HTTP {h.status}</span>
                    <span>{h.duration_ms} ms</span>
                    <span>{new Date(h.created_at * 1000).toLocaleString('zh-CN', { hour12: false })}</span>
                  </div>
                </div>
                <button
                  className="wt-btn wt-btn--ghost wt-btn--sm history-del"
                  title="删除此记录"
                  onClick={(e) => {
                    e.stopPropagation();
                    handleDeleteHistory(h);
                  }}
                >
                  ✕
                </button>
              </div>
            ))
          )}
        </div>
      </aside>

      {/* ── 主区 ── */}
      <main className="main">
        <div className="request-bar">
          <select
            className="wt-form-input method-select"
            value={method}
            onChange={(e) => setMethod(e.target.value as HttpMethod)}
          >
            {METHODS.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
          <div className="url-wrap">
            <input
              ref={urlInputRef}
              className="wt-form-input"
              placeholder="https://api.example.com/path"
              value={url}
              onChange={(e) => handleUrlChange(e.target.value)}
              onBlur={validateUrlField}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !loading) handleSend();
              }}
            />
          </div>
          <button className="wt-btn wt-btn--primary send-btn" onClick={handleSend} disabled={loading}>
            {loading && <span className="wt-spinner" />}
            {loading ? '发送中…' : '发送'}
          </button>
        </div>

        <div className="auth-row">
          <span className="auth-label">鉴权</span>
          <select
            className="wt-form-input auth-select"
            value={authType}
            onChange={(e) => setAuthType(e.target.value as AuthType)}
          >
            <option value="none">无</option>
            <option value="basic">Basic</option>
            <option value="bearer">Bearer Token</option>
          </select>
          {authType === 'basic' && (
            <>
              <input
                className="wt-form-input"
                placeholder="用户名"
                value={basicUser}
                onChange={(e) => setBasicUser(e.target.value)}
              />
              <input
                className="wt-form-input"
                type="password"
                placeholder="密码"
                value={basicPass}
                onChange={(e) => setBasicPass(e.target.value)}
              />
            </>
          )}
          {authType === 'bearer' && (
            <input
              className="wt-form-input auth-wide"
              type="password"
              placeholder="Token"
              value={bearerToken}
              onChange={(e) => setBearerToken(e.target.value)}
            />
          )}
          <span className="auth-label auth-right">超时(秒)</span>
          <input
            className="wt-form-input timeout-input"
            type="number"
            min={1}
            max={300}
            value={timeoutSec}
            onChange={(e) => setTimeoutSec(Number(e.target.value) || 30)}
          />
        </div>

        <div className="tabs">
          <button
            className={`tab-btn ${reqTab === 'headers' ? 'tab-btn--active' : ''}`}
            onClick={() => setReqTab('headers')}
          >
            请求头{nonEmptyHeaders > 0 && <span className="tab-count">({nonEmptyHeaders})</span>}
          </button>
          <button
            className={`tab-btn ${reqTab === 'body' ? 'tab-btn--active' : ''}`}
            onClick={() => setReqTab('body')}
          >
            请求体
          </button>
        </div>

        {reqTab === 'headers' ? (
          <div>
            {headers.map((h, i) => (
              <div className="kv-row" key={i}>
                <input
                  className="wt-form-input kv-key"
                  placeholder="Header 名称"
                  value={h.key}
                  onChange={(e) => updateHeader(i, 'key', e.target.value)}
                />
                <input
                  className="wt-form-input kv-value"
                  placeholder="值"
                  value={h.value}
                  onChange={(e) => updateHeader(i, 'value', e.target.value)}
                />
                <button
                  className="wt-btn wt-btn--ghost wt-btn--sm"
                  title="删除此请求头"
                  onClick={() => removeHeader(i)}
                >
                  ✕
                </button>
              </div>
            ))}
            <button className="wt-btn wt-btn--secondary wt-btn--sm" onClick={addHeader}>
              + 添加请求头
            </button>
          </div>
        ) : (
          <div>
            <textarea
              className="body-textarea"
              placeholder={method === 'GET' || method === 'HEAD' ? 'GET/HEAD 请求不携带请求体' : '请求体内容（原样发送）'}
              value={body}
              disabled={method === 'GET' || method === 'HEAD'}
              onChange={(e) => setBody(e.target.value)}
            />
            <div className="tab-hint">请求体原样发送；如需 JSON，请自行添加 Content-Type: application/json 请求头</div>
          </div>
        )}

        {response && (
          <section className="response-card">
            <div className="resp-head">
              <span className={`status-pill status-pill--${statusClass(response.status)}`}>
                {response.status} {response.status_text}
              </span>
              <span className="resp-meta">
                <span>{response.duration_ms} ms</span>
                <span>{formatBytes(response.size_bytes)}</span>
              </span>
              <div className="resp-actions">
                {bodyIsJson && (
                  <button
                    className={`wt-btn wt-btn--sm ${pretty ? 'wt-btn--secondary' : 'wt-btn--ghost'}`}
                    onClick={() => setPretty((p) => !p)}
                  >
                    {pretty ? '原始' : '格式化'}
                  </button>
                )}
                <button className="wt-btn wt-btn--ghost wt-btn--sm" onClick={() => copyText(response.body)}>
                  复制响应体
                </button>
              </div>
            </div>
            {response.body_truncated && (
              <div className="truncated-warn">⚠ 响应体超过 2 MB，已截断显示</div>
            )}
            <div className="tabs">
              <button
                className={`tab-btn ${respTab === 'body' ? 'tab-btn--active' : ''}`}
                onClick={() => setRespTab('body')}
              >
                响应体
              </button>
              <button
                className={`tab-btn ${respTab === 'headers' ? 'tab-btn--active' : ''}`}
                onClick={() => setRespTab('headers')}
              >
                响应头 ({response.headers.length})
              </button>
            </div>
            {respTab === 'body' ? (
              <pre className="body-view">{displayBody()}</pre>
            ) : (
              <div className="resp-headers">
                {response.headers.map((h, i) => (
                  <div className="kv-static" key={i}>
                    <b>{h.key}</b>: {h.value}
                  </div>
                ))}
              </div>
            )}
          </section>
        )}
      </main>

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
