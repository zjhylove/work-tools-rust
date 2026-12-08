import { useState, useCallback, useEffect, useRef } from 'react';
import './App.css';

declare global {
  interface Window {
    pluginAPI?: {
      call: (pluginId: string, method: string, params?: Record<string, unknown>) => Promise<unknown>;
    };
  }
}

interface Preset { label: string; expr: string; }

const FIELD_LABELS_BY_COUNT: Record<number, string[]> = {
  5: ['分钟', '小时', '日', '月', '周'],
  6: ['秒', '分钟', '小时', '日', '月', '周'],
  7: ['秒', '分钟', '小时', '日', '月', '周', '年'],
};

// 引导脚本注入的全局工具（toast 等）
declare global {
  interface Window {
    WorkTools: { toast: { success(m: string): void; error(m: string): void; info(m: string): void; warning(m: string): void } };
  }
}

function App() {
  const [expr, setExpr] = useState('*/5 * * * *');
  const [description, setDescription] = useState('');
  const [valid, setValid] = useState(true);
  const [execTimes, setExecTimes] = useState<string[]>([]);
  const [presets, setPresets] = useState<Preset[]>([]);
  const [viewTab, setViewTab] = useState<'parse' | 'build'>('parse');
  const [fields, setFields] = useState(['*/5', '*', '*', '*', '*']);
  const [detectedFormat, setDetectedFormat] = useState('');
  const parseTimer = useRef<ReturnType<typeof setTimeout>>();

  const copyText = useCallback(async (text: string, label: string) => {
    try {
      await navigator.clipboard.writeText(text);
      window.WorkTools?.toast?.success(`${label}已复制`);
    } catch {
      window.WorkTools?.toast?.error(`${label}复制失败`);
    }
  }, []);

  // Auto-parse after typing stops
  const autoParse = useCallback((expression: string) => {
    if (parseTimer.current) clearTimeout(parseTimer.current);
    parseTimer.current = setTimeout(async () => {
      try {
        const [parseR, execR] = await Promise.all([
          window.pluginAPI?.call('cron-tools', 'parse_cron', { expr: expression.trim() }),
          window.pluginAPI?.call('cron-tools', 'next_executions', { expr: expression.trim(), count: 5 }),
        ]);
        if (parseR && typeof parseR === 'object') {
          const r = parseR as { valid: boolean; description: string; error: string | null; format?: string };
          setValid(r.valid);
          setDescription(r.description);
          setDetectedFormat(r.format || '');
        }
        if (execR && typeof execR === 'object' && 'times' in execR) {
          setExecTimes((execR as { times: string[] }).times);
        }
      } catch { /* ignore */ }
    }, 300);
  }, []);

  // Initial parse on mount
  useEffect(() => {
    autoParse(expr);
    window.pluginAPI?.call('cron-tools', 'get_presets', {}).then(result => {
      if (result && typeof result === 'object' && 'presets' in result) {
        setPresets((result as { presets: Preset[] }).presets);
      }
    });
    return () => { if (parseTimer.current) clearTimeout(parseTimer.current); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleExprChange = useCallback((newExpr: string) => {
    setExpr(newExpr);
    const parts = newExpr.trim().split(/\s+/);
    if (parts.length >= 5 && parts.length <= 7) {
      setFields(parts);
      autoParse(newExpr);
    }
  }, [autoParse]);

  const handleFieldChange = useCallback((index: number, value: string) => {
    const newFields = [...fields];
    newFields[index] = value;
    setFields(newFields);
    const newExpr = newFields.join(' ');
    setExpr(newExpr);
    autoParse(newExpr);
  }, [fields, autoParse]);

  const handlePresetClick = useCallback((preset: Preset) => {
    handleExprChange(preset.expr);
  }, [handleExprChange]);

  const formatExecTime = (iso: string) => {
    try {
      const d = new Date(iso);
      return d.toLocaleString('zh-CN', {
        month: '2-digit', day: '2-digit',
        hour: '2-digit', minute: '2-digit', second: '2-digit',
      });
    } catch {
      return iso;
    }
  };

  return (
    <div className="cron-tools">
      {/* Expression Input */}
      <div className="expr-section">
        <label className="section-label">Cron 表达式</label>
        <div className={`expr-input-wrapper ${!valid ? 'invalid' : ''}`}>
          <span className="expr-prefix">$</span>
          <input
            type="text"
            value={expr}
            onChange={e => handleExprChange(e.target.value)}
            placeholder="*/5 * * * *"
            className="expr-input"
            spellCheck={false}
          />
        </div>
      </div>

      {/* 视图切换：解析 / 构建 */}
      <div className="view-tabs">
        <button className={`view-tab ${viewTab === 'parse' ? 'active' : ''}`} onClick={() => setViewTab('parse')}>解析结果</button>
        <button className={`view-tab ${viewTab === 'build' ? 'active' : ''}`} onClick={() => setViewTab('build')}>可视化构建</button>
      </div>

      {viewTab === 'parse' && (
      <>
      {/* Description Banner */}
      {description && (
        <div className={`desc-banner ${valid ? 'valid' : 'invalid'}`}>
          <span className="desc-icon">{valid ? '✓' : '✗'}</span>
          <span className="desc-text">{description}</span>
          {valid && detectedFormat && (
            <span className="format-badge">{detectedFormat}</span>
          )}
          {valid && (
            <span className="desc-actions">
              <button className="copy-btn" title="复制表达式" onClick={() => copyText(expr.trim(), '表达式')}>复制表达式</button>
              <button className="copy-btn" title="复制人类可读描述" onClick={() => copyText(description, '描述')}>复制描述</button>
            </span>
          )}
        </div>
      )}

      {/* Execution Timeline */}
      {execTimes.length > 0 && (
        <div className="timeline-section">
          <label className="section-label">下次执行</label>
          <div className="timeline">
            {execTimes.map((t, i) => (
              <div key={i} className="timeline-item">
                <div className="timeline-dot" />
                {i < execTimes.length - 1 && <div className="timeline-line" />}
                <span className="timeline-index">{i + 1}</span>
                <code className="timeline-time">{formatExecTime(t)}</code>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Presets */}
      {presets.length > 0 && (
        <div className="presets-section">
          <label className="section-label">快速模板</label>
          <div className="preset-chips">
            {presets.map(p => (
              <button
                key={p.label}
                className={`chip ${expr.trim() === p.expr ? 'active' : ''}`}
                onClick={() => handlePresetClick(p)}
              >
                {p.label}
              </button>
            ))}
          </div>
        </div>
      )}

      </>
      )}

      {viewTab === 'build' && (
      <div className="builder-section">
        <div className="builder-panel open">
          <div className="field-grid">
            {fields.map((value, i) => {
              const labels = FIELD_LABELS_BY_COUNT[fields.length] || FIELD_LABELS_BY_COUNT[5];
              const isDomOrDow = (fields.length === 7 && (i === 3 || i === 5))
                || (fields.length === 6 && (i === 3 || i === 5))
                || (fields.length === 5 && (i === 2 || i === 4));
              return (
                <div key={i} className="field-item">
                  <label>{labels[i]}</label>
                  <select value={value} onChange={e => handleFieldChange(i, e.target.value)}>
                    <option value="*">* (每{labels[i]})</option>
                    {isDomOrDow && <option value="?">? (不指定)</option>}
                    {((fields.length === 6 && i === 0) || (fields.length === 7 && i === 0)) && Array.from({length: 60}, (_, n) => (
                      <option key={n} value={String(n)}>{n}</option>
                    ))}
                    {((fields.length === 5 && i === 0) || (fields.length >= 6 && i === 1)) && Array.from({length: 60}, (_, n) => (
                      <option key={n} value={String(n)}>{n}</option>
                    ))}
                    {((fields.length === 5 && i === 1) || (fields.length >= 6 && i === 2)) && Array.from({length: 24}, (_, n) => (
                      <option key={n} value={String(n)}>{n}</option>
                    ))}
                    {((fields.length === 5 && i === 2) || (fields.length >= 6 && i === 3)) && Array.from({length: 31}, (_, n) => (
                      <option key={n+1} value={String(n+1)}>{n+1}</option>
                    ))}
                    {((fields.length === 5 && i === 3) || (fields.length >= 6 && i === 4)) && Array.from({length: 12}, (_, n) => (
                      <option key={n+1} value={String(n+1)}>{n+1}</option>
                    ))}
                    {((fields.length === 5 && i === 4) || (fields.length >= 6 && i === 5)) && [
                      {v: '0', l: '0 (周日)'}, {v: '1', l: '1 (周一)'},
                      {v: '2', l: '2 (周二)'}, {v: '3', l: '3 (周三)'},
                      {v: '4', l: '4 (周四)'}, {v: '5', l: '5 (周五)'},
                      {v: '6', l: '6 (周六)'},
                    ].map(o => <option key={o.v} value={o.v}>{o.l}</option>)}
                  </select>
                </div>
              );
            })}
          </div>
        </div>
      </div>
      )}

    </div>
  );
}

export default App;
