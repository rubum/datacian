import { useMemo, useState } from 'react';
import type { ResultsPaneProps } from '@/types';
import DataGrid from './DataGrid';
import ChartPanel from './ChartPanel';
import PlanView from './PlanView';
import { formatMs } from '@/utils/format';

type View = 'table' | 'chart' | 'plan';

export function ResultsPane({ results, activeIndex, onSelectTab, busy, error }: ResultsPaneProps) {
  const [view, setView] = useState<View>('table');
  const active = results[activeIndex] ?? results[0] ?? null;

  const hasPlan = useMemo(() => (active ? active.plan.length > 0 : false), [active]);

  if (busy && !active) {
    return (
      <div className="results-pane panel">
        <div className="empty-state">
          <span className="spinner" aria-hidden="true" />
          Running query…
        </div>
      </div>
    );
  }

  if (error && !active) {
    return (
      <div className="results-pane panel">
        <div className="empty-state">
          <strong>Query failed</strong>
          <span className="mono">{error.message}</span>
        </div>
      </div>
    );
  }

  if (!active) {
    return (
      <div className="results-pane panel">
        <div className="empty-state">
          <strong>No results yet</strong>
          <span>Write a Datacql statement and press Ctrl/Cmd + Enter to run it.</span>
        </div>
      </div>
    );
  }

  const showTabs = results.length > 1;

  return (
    <section className="results-pane panel" aria-label="Results">
      <header className="panel-head">
        <div className="results-tabs tabs" role="tablist">
          {results.map((r, i) => (
            <button
              key={i}
              type="button"
              role="tab"
              aria-selected={i === activeIndex}
              className="tab"
              onClick={() => onSelectTab(i)}
            >
              {r.kind === 'select' ? `Result ${i + 1}` : r.kind === 'explain' ? 'Plan' : `Statement ${i + 1}`}
            </button>
          ))}
        </div>
        <div className="panel-actions">
          <span className="pill">{formatMs(active.elapsed_ms)}</span>
          <span className="pill pill-accent">
            {active.kind === 'select' ? `${active.rows.length} rows` : `${active.rows_affected} affected`}
          </span>
          <div className="tabs" role="tablist" aria-label="Result view">
            <button type="button" role="tab" aria-selected={view === 'table'} className="tab" onClick={() => setView('table')}>
              Table
            </button>
            <button type="button" role="tab" aria-selected={view === 'chart'} className="tab" onClick={() => setView('chart')}>
              Chart
            </button>
            {hasPlan && (
              <button type="button" role="tab" aria-selected={view === 'plan'} className="tab" onClick={() => setView('plan')}>
                Plan
              </button>
            )}
          </div>
        </div>
      </header>

      {active.message && (
        <div className="results-message mono">{active.message}</div>
      )}
      {showTabs && <div className="results-subhint mono">Statement {activeIndex + 1} of {results.length}</div>}

      <div className="panel-body">
        {view === 'table' && (
          <DataGrid columns={active.columns} columnTypes={active.column_types} rows={active.rows} />
        )}
        {view === 'chart' && <ChartPanel result={active} />}
        {view === 'plan' && <PlanView plan={active.plan} elapsedMs={active.elapsed_ms} />}
      </div>
    </section>
  );
}

export default ResultsPane;
