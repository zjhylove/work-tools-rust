import { useCallback, useEffect, useRef, useState } from 'react';
import './App.css';
import type { Delimiter, PreviewResult } from './types';
import {
  previewCsv,
  previewXlsx,
  csvToJson,
  csvToSql,
  jsonToCsv,
  splitCsv,
  openFileDialog,
} from './api';

type Tab = 'preview' | 'tojson' | 'tosql' | 'fromjson' | 'split';

const isXlsxPath = (p: string) => /\.(xlsx|xls|xlsm|ods)$/i.test(p.trim());
const baseName = (p: string) => p.split(/[\\/]/).pop() ?? p;

export default function App() {
  const [path, setPath] = useState('');
  // 长路径展示：非编辑态用 div（ellipsis + title）承载，点击进入编辑态换回 input
  const [editingPath, setEditingPath] = useState(false);
  const [delimiter, setDelimiter] = useState<Delimiter>('auto');
  const [hasHeader, setHasHeader] = useState(true);
  const [sheet, setSheet] = useState('');
  const [sheets, setSheets] = useState<string[]>([]);
  const [preview, setPreview] = useState<PreviewResult | null>(null);
  const [loading, setLoading] = useState(false);

  const [tab, setTab] = useState<Tab>('preview');
  const [outText, setOutText] = useState('');
  const [outMeta, setOutMeta] = useState('');
  const [tableName, setTableName] = useState('imported_data');
  const [jsonInput, setJsonInput] = useState('');
  const [working, setWorking] = useState(false);
  const [linesPer, setLinesPer] = useState(10000);
  const [outDir, setOutDir] = useState('');
  const [splitFiles, setSplitFiles] = useState<string[]>([]);

  const pathRef = useRef<HTMLInputElement>(null);
  const tableRef = useRef<HTMLInputElement>(null);

  const toastError = useCallback((e: unknown) => {
    window.WorkTools?.toast.error(e instanceof Error ? e.message : String(e));
  }, []);

  const kindOf = (p: string) => (isXlsxPath(p) ? 'xlsx' : 'csv');

  /** 加载预览（xlsx 顺带刷新 sheet 列表） */
  const loadPreview = useCallback(async () => {
    const p = path.trim();
    if (!p) {
      if (pathRef.current) window.WorkTools?.FieldError.show(pathRef.current, '请输入或选择文件路径');
      return;
    }
    if (pathRef.current) window.WorkTools?.FieldError.clear(pathRef.current);
    setLoading(true);
    try {
      const r =
        kindOf(p) === 'xlsx'
          ? await previewXlsx(p, sheet || undefined)
          : await previewCsv(p, delimiter, hasHeader);
      setPreview(r);
      if (r.kind === 'xlsx' && r.sheets.length) {
        setSheets(r.sheets);
        if (!r.sheets.includes(sheet)) setSheet(r.sheets[0]);
      } else {
        setSheets([]);
      }
      window.WorkTools?.toast.success(`已加载：${r.total_rows} 行数据 · ${r.duration_ms}ms`);
    } catch (e) {
      setPreview(null);
      toastError(e);
    } finally {
      setLoading(false);
    }
  }, [path, delimiter, hasHeader, sheet, toastError]);

  const handlePickFile = async () => {
    const p = await openFileDialog();
    if (!p) return;
    setPath(p);
    setSheet('');
    setSheets([]);
    setPreview(null);
    setSplitFiles([]);
    // xlsx 自动预览首个工作表并刷新 sheet 列表
    if (isXlsxPath(p)) void loadPreview();
  };

  const runConvert = useCallback(
    async (fn: () => Promise<{ output: string; rows: number; truncated: boolean; columns: string[] }>) => {
      setWorking(true);
      try {
        const r = await fn();
        setOutText(r.output);
        setOutMeta(
          `${r.rows} 行 · ${r.truncated ? '已按上限截断' : '完整输出'} · 列: ${r.columns.join(', ')}`
        );
        window.WorkTools?.toast.success(`转换完成 · ${r.rows} 行`);
      } catch (e) {
        toastError(e);
      } finally {
        setWorking(false);
      }
    },
    [toastError]
  );

  const validateTable = (): boolean => {
    const el = tableRef.current;
    const msg = tableName.trim() ? '' : '请输入目标表名';
    if (el) {
      if (msg) window.WorkTools?.FieldError.show(el, msg);
      else window.WorkTools?.FieldError.clear(el);
    }
    return !msg;
  };

  const handleSplit = async () => {
    const p = path.trim();
    if (!p) {
      window.WorkTools?.toast.warning('请先选择 CSV 文件');
      return;
    }
    setWorking(true);
    try {
      const r = await splitCsv(p, linesPer, outDir || undefined, hasHeader);
      setSplitFiles(r.files);
      window.WorkTools?.toast.success(`拆分完成：${r.files.length} 个文件 · 共 ${r.total_data_lines} 行`);
    } catch (e) {
      toastError(e);
    } finally {
      setWorking(false);
    }
  };

  const handlePickDir = async () => {
    const d = await window.pluginAPI.open_folder_dialog('选择拆分输出目录');
    if (d) setOutDir(d);
  };

  const copyOut = async () => {
    try {
      await navigator.clipboard.writeText(outText);
      window.WorkTools?.toast.success('已复制到剪贴板');
    } catch {
      const ta = document.createElement('textarea');
      ta.value = outText;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
      window.WorkTools?.toast.success('已复制到剪贴板');
    }
  };

  const cellText = (v: string): string => (v === '' ? '' : v);

  const tabs: [Tab, string][] = [
    ['preview', '预览'],
    ['tojson', '转 JSON'],
    ['tosql', '转 SQL'],
    ['fromjson', 'JSON→CSV'],
    ['split', '拆分'],
  ];

  const isXlsx = kindOf(path) === 'xlsx';
  const isCsv = path.trim() !== '' && !isXlsx;

  // path input 非编辑态会被 div 替换卸载；宿主 FieldError 的错误节点挂在
  // .file-row 上，锚点 input 卸载后成为孤儿且无法再定位，需主动清理
  useEffect(() => {
    if (path && !editingPath) {
      document.querySelectorAll('.file-row .wt-field-error').forEach((el) => el.remove());
    }
  }, [path, editingPath]);

  return (
    <div className="app">
      <div className="top-wrap">
        {/* ── 文件与选项栏 ── */}
        <div className="file-row">
          {editingPath || !path ? (
            <input
              ref={pathRef}
              className="wt-form-input path-input"
              placeholder="CSV/XLSX 文件路径（支持 .csv .xlsx .xls .ods）"
              value={path}
              title={path || undefined}
              onChange={(e) => setPath(e.target.value)}
              onFocus={() => setEditingPath(true)}
              onBlur={() => setEditingPath(false)}
              autoFocus={path !== ''}
            />
          ) : (
            <div
              className="wt-form-input path-display"
              title={path}
              tabIndex={0}
              role="button"
              onClick={() => setEditingPath(true)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') setEditingPath(true);
              }}
            >
              {path}
            </div>
          )}
          <button className="wt-btn wt-btn--secondary pick-btn" onClick={handlePickFile}>
            📂 选择文件
          </button>
        </div>
        <div className="opts-row">
          {isXlsx && (
            <label className="opt-label">
              工作表
              <select
                className="wt-form-input app-sheet-select"
                value={sheet}
                onChange={(e) => setSheet(e.target.value)}
              >
                {(sheets.length ? sheets : [sheet || 'Sheet1']).map((s) => (
                  <option key={s} value={s}>
                    {s}
                  </option>
                ))}
              </select>
            </label>
          )}
          {isCsv && (
            <>
              <label className="opt-label">
                分隔符
                <select
                  className="wt-form-input app-delim-select"
                  value={delimiter}
                  onChange={(e) => setDelimiter(e.target.value as Delimiter)}
                >
                  <option value="auto">自动识别</option>
                  <option value=",">逗号 ,</option>
                  <option value=";">分号 ;</option>
                  <option value={'\t'}>制表符 \t</option>
                  <option value="|">竖线 |</option>
                </select>
              </label>
              <label className="cb-label">
                <input type="checkbox" checked={hasHeader} onChange={(e) => setHasHeader(e.target.checked)} />
                含表头
              </label>
            </>
          )}
          <button className="wt-btn wt-btn--primary load-btn" onClick={loadPreview} disabled={loading || !path.trim()}>
            {loading && <span className="wt-spinner" />}
            {loading ? '加载中…' : '加载预览'}
          </button>
        </div>

        {/* ── 动作 tabs ── */}
        <div className="tabs">
          {tabs.map(([t, label]) => (
            <button key={t} className={`tab-btn ${tab === t ? 'tab-btn--active' : ''}`} onClick={() => setTab(t)}>
              {label}
            </button>
          ))}
        </div>

        {/* ── 内容区 ── */}
        <div className="content-wrap">
          {tab === 'preview' && (
            <div className="view-card full">
              {preview ? (
                <>
                  <div className="stats-bar">
                    <span>数据行 {preview.total_rows.toLocaleString()}</span>
                    {preview.kind === 'csv' && <span>分隔符 {preview.delimiter_used}</span>}
                    <span>耗时 {preview.duration_ms} ms</span>
                    {preview.truncated && <span className="truncated-warn">⚠ 仅展示前 500 行</span>}
                  </div>
                  <div className="result-scroll">
                    <table className="result-table">
                      {preview.headers.length > 0 && (
                        <thead>
                          <tr>
                            {preview.headers.map((h, i) => (
                              <th key={i} title={h}>
                                {h}
                              </th>
                            ))}
                          </tr>
                        </thead>
                      )}
                      <tbody>
                        {preview.rows.map((row, ri) => (
                          <tr key={ri}>
                            {row.map((c, ci) => (
                              <td key={ci} title={cellText(c)}>
                                {cellText(c)}
                              </td>
                            ))}
                          </tr>
                        ))}
                      </tbody>
                    </table>
                    {preview.rows.length === 0 && <div className="wt-empty-state">无数据行</div>}
                  </div>
                </>
              ) : (
                <div className="wt-empty-state">选择文件后点击「加载预览」</div>
              )}
            </div>
          )}

          {tab === 'tojson' && (
            <div className="view-card">
              <div className="action-row">
                <button
                  className="wt-btn wt-btn--primary"
                  disabled={working || !path.trim() || !isCsv}
                  onClick={() => runConvert(() => csvToJson(path.trim(), delimiter, hasHeader))}
                >
                  {working && <span className="wt-spinner" />}
                  生成 JSON
                </button>
                <span className="action-hint">CSV → JSON 对象数组（表头为键，空值转 null，上限 1 万行）</span>
              </div>
              <textarea className="wt-form-input out-text" readOnly value={outText} placeholder="转换结果…" />
              <div className="action-row">
                <span className="action-hint">{outMeta}</span>
                <button className="wt-btn wt-btn--secondary copy-btn" onClick={copyOut} disabled={!outText}>
                  复制
                </button>
              </div>
            </div>
          )}

          {tab === 'tosql' && (
            <div className="view-card">
              <div className="action-row">
                <label className="opt-label">
                  目标表名
                  <input
                    ref={tableRef}
                    className="wt-form-input table-input"
                    value={tableName}
                    onChange={(e) => {
                      setTableName(e.target.value);
                      if (tableRef.current) window.WorkTools?.FieldError.clear(tableRef.current);
                    }}
                    placeholder="如 imported_data"
                  />
                </label>
                <button
                  className="wt-btn wt-btn--primary"
                  disabled={working || !path.trim() || !isCsv}
                  onClick={() => {
                    if (!validateTable()) {
                      window.WorkTools?.toast.warning('请检查表名');
                      return;
                    }
                    void runConvert(() => csvToSql(path.trim(), tableName.trim(), delimiter, hasHeader));
                  }}
                >
                  {working && <span className="wt-spinner" />}
                  生成 SQL
                </button>
                <span className="action-hint">生成 INSERT 语句（'' 转义、空值→NULL，上限 1 万行）</span>
              </div>
              <textarea className="wt-form-input out-text" readOnly value={outText} placeholder="转换结果…" />
              <div className="action-row">
                <span className="action-hint">{outMeta}</span>
                <button className="wt-btn wt-btn--secondary copy-btn" onClick={copyOut} disabled={!outText}>
                  复制
                </button>
              </div>
            </div>
          )}

          {tab === 'fromjson' && (
            <div className="view-card">
              <div className="action-row">
                <span className="action-hint">粘贴 JSON 对象数组 → CSV（列取所有 key 首见顺序）</span>
              </div>
              <textarea
                className="wt-form-input in-text"
                value={jsonInput}
                onChange={(e) => setJsonInput(e.target.value)}
                placeholder='[{"id":1,"name":"alice"}, …]'
              />
              <div className="action-row">
                <button
                  className="wt-btn wt-btn--primary"
                  disabled={working || !jsonInput.trim()}
                  onClick={() => runConvert(() => jsonToCsv(jsonInput, delimiter))}
                >
                  {working && <span className="wt-spinner" />}
                  生成 CSV
                </button>
                <span className="action-hint">{outMeta}</span>
                <button className="wt-btn wt-btn--secondary copy-btn" onClick={copyOut} disabled={!outText}>
                  复制
                </button>
              </div>
              <textarea className="wt-form-input out-text" readOnly value={outText} placeholder="CSV 结果…" />
            </div>
          )}

          {tab === 'split' && (
            <div className="view-card">
              <div className="action-row">
                <label className="opt-label">
                  每片行数
                  <input
                    className="wt-form-input lines-input"
                    type="number"
                    min={1}
                    max={1000000}
                    value={linesPer}
                    onChange={(e) => setLinesPer(Math.max(1, Number(e.target.value) || 10000))}
                  />
                </label>
                <label className="opt-label">
                  输出目录
                  <input
                    className="wt-form-input dir-input"
                    value={outDir}
                    placeholder="留空 = 源文件所在目录"
                    onChange={(e) => setOutDir(e.target.value)}
                  />
                </label>
                <button className="wt-btn wt-btn--secondary" onClick={handlePickDir} disabled={!isCsv}>
                  选择目录
                </button>
                <button
                  className="wt-btn wt-btn--primary"
                  disabled={working || !isCsv}
                  onClick={handleSplit}
                >
                  {working && <span className="wt-spinner" />}
                  拆分
                </button>
                <span className="action-hint">按原始行无损拆分（分片均带表头，命名 xxx.part001.csv）</span>
              </div>
              {splitFiles.length > 0 && (
                <div className="split-list">
                  {splitFiles.map((f) => (
                    <div className="split-file" key={f} title={f}>
                      {baseName(f)}
                    </div>
                  ))}
                </div>
              )}
              {splitFiles.length === 0 && <div className="wt-empty-state">选择 CSV 并设置行数后拆分</div>}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
