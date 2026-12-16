import type { ChangeEvent } from 'react';
import './Toolbar.css';

interface ToolbarProps {
  originalFileName: string;
  modifiedFileName: string;
  onOpenOriginal: () => void;
  onOpenModified: () => void;
  onSwap: () => void;
  ignoreWhitespace: boolean;
  ignoreCase: boolean;
  onToggleIgnoreWhitespace: (checked: boolean) => void;
  onToggleIgnoreCase: (checked: boolean) => void;
}

export function Toolbar({
  originalFileName,
  modifiedFileName,
  onOpenOriginal,
  onOpenModified,
  onSwap,
  ignoreWhitespace,
  ignoreCase,
  onToggleIgnoreWhitespace,
  onToggleIgnoreCase
}: ToolbarProps) {
  return (
    <div className="toolbar">
      {/* 左侧文件选择 */}
      <button
        onClick={onOpenOriginal}
        className="wt-btn wt-btn--secondary wt-btn--sm file-select-btn"
        title="打开原始文件"
      >
        <span className="icon">+</span>
        <span className="label">原始</span>
        <span className="filename">{originalFileName || '未选择'}</span>
      </button>

      {/* 交换两侧 */}
      <button
        onClick={onSwap}
        className="wt-btn wt-btn--ghost wt-btn--sm"
        title="交换原始与修改内容"
        aria-label="交换原始与修改内容"
      >
        ⇄
      </button>

      {/* 比较选项 */}
      <label className="toolbar-option" title="比较前去除行尾空白并压缩连续空白">
        <input
          type="checkbox"
          checked={ignoreWhitespace}
          onChange={(e: ChangeEvent<HTMLInputElement>) => onToggleIgnoreWhitespace(e.target.checked)}
        />
        <span>忽略空白</span>
      </label>
      <label className="toolbar-option" title="比较前将文本统一转为小写">
        <input
          type="checkbox"
          checked={ignoreCase}
          onChange={(e: ChangeEvent<HTMLInputElement>) => onToggleIgnoreCase(e.target.checked)}
        />
        <span>忽略大小写</span>
      </label>

      {/* 右侧文件选择 */}
      <button
        onClick={onOpenModified}
        className="wt-btn wt-btn--secondary wt-btn--sm file-select-btn"
        title="打开修改后的文件"
      >
        <span className="icon">~</span>
        <span className="label">修改</span>
        <span className="filename">{modifiedFileName || '未选择'}</span>
      </button>
    </div>
  );
}
