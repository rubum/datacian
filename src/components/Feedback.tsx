import { useEffect } from 'react';
import type { ApiError, ErrorPanelProps, StatusBarProps, ToastHostProps } from '@/types';
import { Icon } from './ui/Icons';

export function StatusBar({
  engine,
  connected,
  lastElapsedMs,
  rowsReturned,
  tableCount,
  busy,
  version,
}: StatusBarProps) {
  const engineLabel =
    engine === 'native' ? 'Rust engine' : engine === 'browser' ? 'Browser engine' : 'Detecting…';

  return (
    <footer className="status-bar" role="status" aria-live="polite">
      <span className={`status-dot${connected ? ' is-online' : ''}`} aria-hidden="true" />
      <span className="status-engine">
        {engineLabel}
        <span className="status-version mono">v{version}</span>
      </span>
      <span className="status-sep" aria-hidden="true">·</span>
      <span className="status-item mono">{tableCount} table{tableCount === 1 ? '' : 's'}</span>
      <span className="status-sep" aria-hidden="true">·</span>
      <span className="status-item mono">{rowsReturned} rows</span>
      <span className="status-sep" aria-hidden="true">·</span>
      <span className="status-item mono">{lastElapsedMs === null ? 'idle' : `${lastElapsedMs} ms`}</span>
      <span className="u-grow" />
      {busy && (
        <span className="status-busy mono">
          <span className="spinner" aria-hidden="true" /> running
        </span>
      )}
      <span className="status-hint mono">⌘/Ctrl+Enter run · ⌘/Ctrl+K commands · F1 docs</span>
    </footer>
  );
}

export function ToastHost({ toasts, onDismiss }: ToastHostProps) {
  return (
    <div className="toast-host" aria-live="polite" aria-atomic="true">
      {toasts.map((t) => (
        <Toast key={t.id} id={t.id} kind={t.kind} message={t.message} onDismiss={onDismiss} />
      ))}
    </div>
  );
}

function Toast({
  id,
  kind,
  message,
  onDismiss,
}: {
  id: string;
  kind: 'success' | 'error' | 'info';
  message: string;
  onDismiss: (id: string) => void;
}) {
  useEffect(() => {
    const timer = window.setTimeout(() => onDismiss(id), kind === 'error' ? 6000 : 3200);
    return () => window.clearTimeout(timer);
  }, [id, kind, onDismiss]);

  const icon = kind === 'success' ? 'check' : kind === 'error' ? 'x' : 'info';

  return (
    <div className={`toast toast-${kind}`} role={kind === 'error' ? 'alert' : 'status'}>
      <Icon name={icon} size={14} />
      <span className="toast-message">{message}</span>
      <button
        type="button"
        className="icon-btn icon-btn-sm"
        aria-label="Dismiss notification"
        onClick={() => onDismiss(id)}
      >
        <Icon name="x" size={12} />
      </button>
    </div>
  );
}

export function ErrorPanel({ error, sql }: ErrorPanelProps) {
  if (!error) return null;

  const line = error.line ?? null;
  const column = error.column ?? null;
  const sqlLines = (sql ?? '').split('\n');
  const contextLine = line !== null && line >= 1 && line <= sqlLines.length ? sqlLines[line - 1] : null;
  const caretPad = column !== null && column >= 1 ? column - 1 : 0;

  return (
    <div className="error-panel" role="alert">
      <div className="error-head">
        <span className="pill pill-danger">{error.code}</span>
        <span className="error-message">{error.message}</span>
        {(line !== null || column !== null) && (
          <span className="error-loc mono">
            {line !== null ? `line ${line}` : ''}
            {column !== null ? `${line !== null ? ', ' : ''}col ${column}` : ''}
          </span>
        )}
      </div>
      {contextLine !== null && (
        <pre className="error-context mono">
          {contextLine}
          {column !== null && `\n${' '.repeat(Math.max(0, caretPad))}^`}
        </pre>
      )}
    </div>
  );
}

export function errorToApiError(err: unknown): ApiError {
  if (err && typeof err === 'object' && 'message' in err) {
    const e = err as { code?: string; message?: string; line?: number | null; column?: number | null };
    return {
      code: e.code ?? 'ERROR',
      message: e.message ?? 'Unknown error',
      line: e.line ?? null,
      column: e.column ?? null,
    };
  }
  return { code: 'ERROR', message: String(err), line: null, column: null };
}

export default StatusBar;
