import { useCallback, useEffect, useRef, useState } from 'react';
import './App.css';
import type { LineRow, RecentFile, ScanMode, ScanResult } from './types';
import {
  openFileDialog,
  readLines,
  scanLog,
  listRecent,
  removeRecent,
  clearRecent,
} from './api';

interface ConfirmState {
  title: string;
  message: string;
  onConfirm: () => void;
}

export default function App() {
  const [apiReady, setApiReady] = useState(false);
  const [recent, setRecent] = useState<RecentFile[]>([]);
  // 最近文件面板折叠（持久化；默认展开）
  const [recentOpen, setRecentOpen] = useState(() => { try { return localStorage.getItem('wt_recent_open_lv') !== '0'; } catch { return true; } });
  const toggleRecent = () => setRecentOpen((v) => { const nv = !v; try { localStorage.setItem('wt_recent_open_lv', nv ? '1' : '0'); } catch { /* 沙箱 iframe 无存储权限 */ } return nv; });
  const [activePath, setActivePath] = useState('');

  const [mode, setMode] = useState<ScanMode>('text');
  const [keyword, setKeyword] = useState('');
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [invert, setInvert] = useState(false);
  const [pageSize, setPageSize] = useState(200);
  const [matchOffset, setMatchOffset] = useState(0);

  const [scanning, setScanning] = useState(false);
  const [result, setResult] = useState<ScanResult | null>(null);
  const [tab, setTab] = useState<'matches' | 'original'>('matches');

  const [origStart, setOrigStart] = useState(1);
  const [origCount, setOrigCount] = useState(200);
  const [origRows, setOrigRows] = useState<LineRow[]>([]);
  const [origTotal, setOrigTotal] = useState(0);
  const [origLoading, setOrigLoading] = useState(false);

  const [confirm, setConfirm] = useState<ConfirmState | null>(null);
  const kwRef = useRef<HTMLInputElement>(null);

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
    listRecent().then(setRecent).catch(() => { /* 首次运行无文件 */ });
  }, [apiReady]);

  const opts = useCallback(
    () => ({ mode, keyword, case_sensitive: caseSensitive, invert, rows_limit: pageSize, match_offset: matchOffset }),
    [mode, keyword, caseSensitive, invert, pageSize, matchOffset]
  );

  const doScan = useCallback(
    async (path: string, offset: number, silent = false) => {
      setScanning(true);
      try {
        const r = await scanLog(path, { ...opts(), match_offset: offset });
        setResult(r.result);
        setRecent(r.recent);
        if (!silent) window.WorkTools?.toast.success(`扫描完成 · 匹配 ${r.result.total_matched} 行 · ${r.result.scan_ms}ms`);
      } catch (e) {
        toastError(e);
      } finally {
        setScanning(false);
      }
    },
    [opts, toastError]
  );

  /** 打开/切换文件：重置过滤窗口并立即扫描 */
  const useFile = useCallback(
    (p: string) => {
      setActivePath(p);
      setMatchOffset(0);
      setTab('matches');
      void doScan(p, 0, true);
    },
    [doScan]
  );

  const handleOpenFile = async () => {
    const p = await openFileDialog();
    if (!p) return;
    useFile(p);
  };

  const handleScan = () => {
    if (!activePath) {
      window.WorkTools?.toast.warning('请先选择日志文件');
      return;
    }
    // 正则模式前端预校验，给即时反馈
    if (mode === 'regex' && keyword.trim()) {
      try {
        new RegExp(keyword);
      } catch (e) {
        window.WorkTools?.toast.error(`正则表达式无效: ${e instanceof Error ? e.message : String(e)}`);
        return;
      }
    }
    setMatchOffset(0);
    void doScan(activePath, 0);
  };

  const handlePage = (dir: -1 | 1) => {
    const next = Math.max(0, matchOffset + dir * pageSize);
    if (next === matchOffset) return;
    setMatchOffset(next);
    void doScan(activePath, next, true);
  };

  const jumpOriginal = useCallback(
    async (start: number, count: number) => {
      if (!activePath) return;
      setOrigLoading(true);
      try {
        const r = await readLines(activePath, start, count);
        setOrigRows(r.rows);
        setOrigTotal(r.total_lines);
        setOrigStart(r.start);
      } catch (e) {
        toastError(e);
      } finally {
        setOrigLoading(false);
      }
    },
    [activePath, toastError]
  );

  const switchTab = (t: 'matches' | 'original') => {
    setTab(t);
    if (t === 'original' && origRows.length === 0 && activePath) void jumpOriginal(1, origCount);
  };

  const handleMatchClick = (row: LineRow) => {
    setTab('original');
    void jumpOriginal(Math.max(1, row.n - 25), origCount);
  };

  const handleRemoveRecent = (item: RecentFile) => {
    setConfirm({
      title: '移除最近文件',
      message: `从最近列表移除「${item.path.split(/[\\/]/).pop()}」？（不影响文件本身）`,
      onConfirm: () => {
        removeRecent(item.path).then(setRecent).catch(toastError);
        setConfirm(null);
      },
    });
  };

  const handleClearRecent = () => {
    if (recent.length === 0) return;
    setConfirm({
      title: '清空最近文件',
      message: `确定清空全部 ${recent.length} 条最近文件记录吗？`,
      onConfirm: () => {
        clearRecent().then(setRecent).catch(toastError);
        setConfirm(null);
      },
    });
  };

  // ── 高亮分段：文本模式大小写不敏感切分，正则模式 RegExp 切分；反选模式不高亮 ──
  const segsOf = (text: string): [string, boolean][] => {
    if (invert || !keyword) return [[text, false]];
    const out: [string, boolean][] = [];
    try {
      if (mode === 'regex') {
        const re = new RegExp(keyword, caseSensitive ? 'g' : 'gi');
        let last = 0;
        for (;;) {
          const m = re.exec(text);
          if (!m) break;
          if (m.index === re.lastIndex) re.lastIndex += 1; // 空匹配防护
          if (m.index > last) out.push([text.slice(last, m.index), false]);
          out.push([text.slice(m.index, re.lastIndex), true]);
          last = re.lastIndex;
          if (last >= text.length) break;
        }
        if (last < text.length) out.push([text.slice(last), false]);
      } else {
        const hay = caseSensitive ? text : text.toLowerCase();
        const needle = caseSensitive ? keyword : keyword.toLowerCase();
        let i = 0;
        for (;;) {
          const idx = hay.indexOf(needle, i);
          if (idx < 0) { out.push([text.slice(i), false]); break; }
          if (idx > i) out.push([text.slice(i, idx), false]);
          out.push([text.slice(idx, idx + needle.length), true]);
          i = idx + needle.length;
        }
      }
    } catch {
      return [[text, false]];
    }
    return out;
  };

  const formatBytes = (n: number): string => {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
    return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
  };

  const rangeText = result
    ? result.total_matched === 0
      ? '无匹配'
      : `第 ${matchOffset + 1}-${matchOffset + result.rows.length} 条 / 共 ${result.total_matched} 条`
    : '';

  return (
    <div className="app">
      {/* ── 左：最近文件 ── */}
      <aside className={`recent-panel${recentOpen ? '' : ' collapsed'}`}>
        <div className="panel-header">
          <button className="hist-toggle" title={recentOpen ? '收起最近文件' : '展开最近文件'} onClick={toggleRecent}>
            {recentOpen ? '▾' : '▸'}
          </button>
          <span>最近文件</span>
          <button className="wt-btn wt-btn--ghost wt-btn--sm" onClick={handleClearRecent} disabled={recent.length === 0}>
            清空
          </button>
        </div>
        <div className="panel-body">
          <button className="wt-btn wt-btn--primary open-btn" onClick={handleOpenFile}>
            📂 打开文件
          </button>
          {recent.length === 0 ? (
            <div className="wt-empty-state">暂无最近文件</div>
          ) : (
            recent.map((r) => (
              <div className={`recent-item ${r.path === activePath ? 'recent-item--active' : ''}`} key={r.path}
                onClick={() => useFile(r.path)} title={r.path}>
                <div className="recent-name">{r.path.split(/[\\/]/).pop()}</div>
                <div className="recent-meta">
                  <span>{formatBytes(r.size)}</span>
                  <span>{new Date(r.opened_at * 1000).toLocaleString('zh-CN', { hour12: false })}</span>
                </div>
                <button
                  className="wt-btn wt-btn--ghost wt-btn--sm recent-del"
                  title="移除此记录"
                  onClick={(e) => { e.stopPropagation(); handleRemoveRecent(r); }}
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
        <div className="file-bar">
          <span className="file-path" title={activePath}>
            {activePath || '未选择文件 —— 点击左侧「打开文件」或选择最近文件'}
          </span>
          {result && (
            <span className="file-size">{formatBytes(result.file_size)}</span>
          )}
        </div>

        <div className="filter-bar">
          <select
            className="wt-form-input app-mode-select"
            value={mode}
            onChange={(e) => setMode(e.target.value as ScanMode)}
          >
            <option value="text">文本</option>
            <option value="regex">正则</option>
          </select>
          <input
            ref={kwRef}
            className="wt-form-input filter-input"
            placeholder={mode === 'text' ? '关键字（留空显示全部）' : '正则表达式（留空显示全部）'}
            value={keyword}
            onChange={(e) => setKeyword(e.target.value)}
            onKeyDown={(e) => { if (e.key === 'Enter') handleScan(); }}
          />
          <label className="cb-label">
            <input type="checkbox" checked={caseSensitive} onChange={(e) => setCaseSensitive(e.target.checked)} />
            区分大小写
          </label>
          <label className="cb-label">
            <input type="checkbox" checked={invert} onChange={(e) => setInvert(e.target.checked)} />
            反选
          </label>
          <select
            className="wt-form-input app-limit-select"
            value={pageSize}
            onChange={(e) => setPageSize(Number(e.target.value))}
          >
            <option value={200}>200 行</option>
            <option value={500}>500 行</option>
            <option value={1000}>1000 行</option>
          </select>
          <button className="wt-btn wt-btn--primary scan-btn" onClick={handleScan} disabled={scanning || !activePath}>
            {scanning && <span className="wt-spinner" />}
            {scanning ? '扫描中…' : '扫描'}
          </button>
        </div>

        {result && (
          <div className="stats-bar">
            <span>总行数 {result.total_lines.toLocaleString()}</span>
            <span>匹配 {result.total_matched.toLocaleString()}</span>
            <span>耗时 {result.scan_ms} ms</span>
            {result.truncated && <span className="truncated-warn">⚠ 匹配超出窗口，用分页查看更多</span>}
          </div>
        )}

        <div className="tabs">
          <button className={`tab-btn ${tab === 'matches' ? 'tab-btn--active' : ''}`} onClick={() => switchTab('matches')}>
            匹配结果
          </button>
          <button className={`tab-btn ${tab === 'original' ? 'tab-btn--active' : ''}`} onClick={() => switchTab('original')}>
            原始视图
          </button>
        </div>

        <section className="view-card">
          {tab === 'matches' ? (
            <>
              {result && result.total_matched > 0 && (
                <div className="pager">
                  <button className="wt-btn wt-btn--secondary wt-btn--sm" onClick={() => handlePage(-1)} disabled={matchOffset === 0 || scanning}>
                    上一页
                  </button>
                  <span className="pager-text">{rangeText}</span>
                  <button
                    className="wt-btn wt-btn--secondary wt-btn--sm"
                    onClick={() => handlePage(1)}
                    disabled={scanning || !result.truncated}
                  >
                    下一页
                  </button>
                </div>
              )}
              <div className="line-scroll">
                {!result ? (
                  <div className="wt-empty-state">选择文件并扫描后查看匹配结果</div>
                ) : result.rows.length === 0 ? (
                  <div className="wt-empty-state">无匹配行</div>
                ) : (
                  result.rows.map((row) => (
                    <div className="line-row" key={row.n} onClick={() => handleMatchClick(row)} title="点击在原始视图中定位">
                      <span className="line-no">{row.n}</span>
                      <span className="line-text">
                        {segsOf(row.text).map(([seg, hit], i) =>
                          hit ? <mark key={i}>{seg}</mark> : <span key={i}>{seg}</span>
                        )}
                      </span>
                    </div>
                  ))
                )}
              </div>
            </>
          ) : (
            <>
              <div className="orig-controls">
                <span>起始行</span>
                <input
                  className="wt-form-input orig-start"
                  type="number"
                  min={1}
                  value={origStart}
                  onChange={(e) => setOrigStart(Math.max(1, Number(e.target.value) || 1))}
                  onKeyDown={(e) => { if (e.key === 'Enter') void jumpOriginal(origStart, origCount); }}
                />
                <select
                  className="wt-form-input app-orig-count"
                  value={origCount}
                  onChange={(e) => {
                    const c = Number(e.target.value);
                    setOrigCount(c);
                    void jumpOriginal(origStart, c);
                  }}
                >
                  <option value={200}>200 行</option>
                  <option value={500}>500 行</option>
                  <option value={1000}>1000 行</option>
                </select>
                <button className="wt-btn wt-btn--secondary wt-btn--sm" onClick={() => void jumpOriginal(origStart, origCount)} disabled={origLoading || !activePath}>
                  {origLoading && <span className="wt-spinner" />}
                  跳转
                </button>
                {origTotal > 0 && <span className="orig-total">共 {origTotal.toLocaleString()} 行</span>}
              </div>
              <div className="line-scroll">
                {origRows.length === 0 ? (
                  <div className="wt-empty-state">输入起始行后跳转浏览原始内容</div>
                ) : (
                  origRows.map((row) => (
                    <div className="line-row" key={row.n}>
                      <span className="line-no">{row.n}</span>
                      <span className="line-text">{row.text}</span>
                    </div>
                  ))
                )}
              </div>
            </>
          )}
        </section>
      </main>

      {/* ── 确认弹窗 ── */}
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
