import { useMemo, useRef } from 'react';
import type { QueryEditorProps } from '@/types';
import { Icon } from './ui/Icons';

const BASE_LINE_HEIGHT = 20;

export function QueryEditor({
  value,
  onChange,
  onRun,
  onFormat,
  errorLine,
  errorMessage,
  busy,
  tables,
  fontSize = 13,
}: QueryEditorProps) {
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const gutterRef = useRef<HTMLDivElement>(null);

  const lineCount = useMemo(() => Math.max(1, value.split('\n').length), [value]);
  const lineHeight = Math.round(BASE_LINE_HEIGHT * (fontSize / 13));

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Tab') {
      e.preventDefault();
      const el = e.currentTarget;
      const start = el.selectionStart;
      const end = el.selectionEnd;
      const next = `${value.slice(0, start)}  ${value.slice(end)}`;
      onChange(next);
      window.requestAnimationFrame(() => {
        if (!textareaRef.current) return;
        textareaRef.current.selectionStart = start + 2;
        textareaRef.current.selectionEnd = start + 2;
      });
    }
  };

  const runCurrent = () => {
    const el = textareaRef.current;
    if (!el) {
      onRun();
      return;
    }
    const { selectionStart, selectionEnd } = el;
    const selected = value.slice(selectionStart, selectionEnd).trim();
    onRun(selected.length > 0 ? selected : undefined);
  };

  return (
    <section className="query-editor panel" aria-label="Datacql editor">
      <header className="panel-head">
        <h2 className="panel-title">
          <Icon name="terminal" size={14} /> Query
          <span className="editor-table-hint mono">
            {tables.length ? `${tables.length} tables loaded` : 'no tables yet'}
          </span>
        </h2>
        <div className="panel-actions">
          {onFormat && (
            <button type="button" className="btn btn-ghost btn-sm" onClick={onFormat} title="Format (Shift+Alt+F)">
              <Icon name="code" size={13} /> Format
            </button>
          )}
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={runCurrent}
            disabled={busy}
            title="Run (Ctrl/Cmd+Enter)"
          >
            {busy ? <span className="spinner" aria-hidden="true" /> : <Icon name="play" size={13} />}
            {busy ? 'Running' : 'Run'}
          </button>
        </div>
      </header>

      <div className="editor-body">
        <div
          className="editor-gutter mono"
          ref={gutterRef}
          aria-hidden="true"
          style={{ lineHeight: `${lineHeight}px`, fontSize: `${fontSize - 1}px` }}
        >
          {Array.from({ length: lineCount }, (_, i) => (
            <div
              key={i}
              className={`editor-gutter-line${errorLine === i + 1 ? ' is-error' : ''}`}
            >
              {i + 1}
            </div>
          ))}
        </div>

        <div className="editor-scroll">
          {errorLine !== null && errorLine !== undefined && errorLine >= 1 && (
            <div
              className="editor-error-band"
              style={{ top: `${(errorLine - 1) * lineHeight + 6}px`, height: `${lineHeight}px` }}
              aria-hidden="true"
            />
          )}
          <textarea
            ref={textareaRef}
            className="editor-textarea mono"
            value={value}
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            wrap="off"
            aria-label="Datacql statement"
            aria-invalid={errorLine !== null && errorLine !== undefined ? true : undefined}
            style={{ lineHeight: `${lineHeight}px`, fontSize: `${fontSize}px` }}
            onChange={(e) => onChange(e.target.value)}
            onKeyDown={handleKeyDown}
            onScroll={(e) => {
              if (gutterRef.current) gutterRef.current.scrollTop = e.currentTarget.scrollTop;
            }}
          />
        </div>
      </div>

      {errorMessage && (
        <div className="editor-error mono" role="alert">
          {errorMessage}
        </div>
      )}
    </section>
  );
}

export default QueryEditor;
