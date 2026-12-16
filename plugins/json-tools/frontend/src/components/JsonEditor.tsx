import { useCallback, useMemo, useRef } from 'react';
import type { UIEvent } from 'react';
import type { ValidationError } from '../utils/jsonUtils';

interface JsonEditorProps {
  value: string;
  onChange: (value: string) => void;
  error: ValidationError | null;
}

export default function JsonEditor({ value, onChange }: JsonEditorProps) {
  const gutterRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  // 行号一次性拼接为单串渲染，大 JSON（数千行）也只产生一个文本节点
  const lineCount = useMemo(() => value.split('\n').length, [value]);
  const gutterText = useMemo(
    () => Array.from({ length: lineCount }, (_, i) => i + 1).join('\n'),
    [lineCount]
  );

  const handleScroll = useCallback((e: UIEvent<HTMLTextAreaElement>) => {
    const ta = e.currentTarget;
    if (gutterRef.current) {
      gutterRef.current.scrollTop = ta.scrollTop;
    }
  }, []);

  return (
    <div className="json-editor-panel">
      <div className="json-editor-inner">
        <div className="json-editor-gutter" ref={gutterRef}>
          {gutterText}
        </div>
        <textarea
          className="json-editor"
          ref={textareaRef}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onScroll={handleScroll}
          placeholder="在此输入或粘贴 JSON..."
          spellCheck={false}
          wrap="off"
        />
      </div>
    </div>
  );
}
