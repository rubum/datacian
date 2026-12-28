import type { HistoryPanelProps } from '@/types';
import { relativeTime } from '@/utils/format';

export function HistoryPanel({ history, onPick, onClear }: HistoryPanelProps) {
  if (!history.length) {
    return (
      <div className="empty-state">
        <strong>No history yet</strong>
        <span>Statements you run appear here so you can replay them.</span>
      </div>
    );
  }

  return (
    <div className="history-panel">
      <div className="history-toolbar">
        <span className="mono history-count">{history.length} statement{history.length === 1 ? '' : 's'}</span>
        <button type="button" className="btn btn-ghost btn-sm" onClick={onClear}>
          Clear
        </button>
      </div>
      <ul className="history-list">
        {history.map((entry) => (
          <li key={entry.id}>
            <button
              type="button"
              className={`history-item${entry.ok ? '' : ' is-failed'}`}
              onClick={() => onPick(entry.sql)}
              title="Load this statement into the editor"
            >
              <span className="history-sql mono">{entry.sql.replace(/\s+/g, ' ').slice(0, 140)}</span>
              <span className="history-meta mono">
                <span className={`pill ${entry.ok ? 'pill-success' : 'pill-danger'}`}>
                  {entry.ok ? `${entry.rows} rows` : 'error'}
                </span>
                <span>{relativeTime(entry.at)}</span>
                <span>{entry.elapsedMs} ms</span>
                <span>{entry.engine}</span>
              </span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

export default HistoryPanel;
