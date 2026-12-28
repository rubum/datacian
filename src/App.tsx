import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import './styles/app.css';
import {
  client,
  detectEngine,
  getActiveMode,
  setPreferLocal,
  subscribeEngineChange,
} from '@/api/client';
import type {
  ApiError,
  ApiResponse,
  CommandItem,
  EngineMode,
  FunctionInfo,
  HealthInfo,
  HistoryEntry,
  QueryResult,
  TableInfo,
  ToastItem,
} from '@/types';
import { formatSql } from '@/utils/format';
import { useHotkeys } from '@/hooks/useHotkeys';
import QueryEditor from '@/components/QueryEditor';
import ResultsPane from '@/components/ResultsPane';
import SchemaExplorer from '@/components/SchemaExplorer';
import HistoryPanel from '@/components/HistoryPanel';
import SnippetLibrary from '@/components/SnippetLibrary';
import StatusBar from '@/components/Feedback';
import { ErrorPanel, ToastHost } from '@/components/Feedback';
import DocsDrawer from '@/components/DocsDrawer';
import CommandPalette from '@/components/CommandPalette';
import { Icon } from '@/components/ui/Icons';

const STARTER_SQL = `SELECT s.common_name, COUNT(*) AS catches, ROUND(SUM(c.weight_kg), 1) AS total_kg
FROM catches c
JOIN species s ON c.species_id = s.id
GROUP BY s.common_name
ORDER BY total_kg DESC
LIMIT 10;`;

const LOCAL_SNIPPET_KEY = 'datacian.savedSnippets';

type SidebarTab = 'schema' | 'history' | 'snippets';

function isApiOk(res: ApiResponse): res is Extract<ApiResponse, { ok: true }> {
  return res.ok === true;
}

function readSavedSnippets(): string[] {
  try {
    const raw = window.localStorage.getItem(LOCAL_SNIPPET_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((item): item is string => typeof item === 'string') : [];
  } catch {
    return [];
  }
}

export default function App() {
  const [sql, setSql] = useState(STARTER_SQL);
  const [results, setResults] = useState<QueryResult[]>([]);
  const [activeIndex, setActiveIndex] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ApiError | null>(null);
  const [lastSql, setLastSql] = useState<string>(STARTER_SQL);

  const [tables, setTables] = useState<TableInfo[]>([]);
  const [schemaLoading, setSchemaLoading] = useState(true);
  const [functions, setFunctions] = useState<FunctionInfo[]>([]);
  const [health, setHealth] = useState<HealthInfo | null>(null);
  const [engine, setEngine] = useState<EngineMode>('detecting');

  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [sidebarTab, setSidebarTab] = useState<SidebarTab>('schema');
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [docsOpen, setDocsOpen] = useState(false);
  const [fontSize, setFontSize] = useState(13);
  const [selectedTable, setSelectedTable] = useState<string | null>(null);
  const [savedSnippets, setSavedSnippets] = useState<string[]>(() => readSavedSnippets());
  const toastSeq = useRef(0);

  const pushToast = useCallback((kind: ToastItem['kind'], message: string) => {
    toastSeq.current += 1;
    const id = `toast-${toastSeq.current}`;
    setToasts((prev) => [...prev.slice(-3), { id, kind, message }]);
  }, []);

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const refreshSchema = useCallback(async () => {
    setSchemaLoading(true);
    try {
      const snapshot = await client.schema();
      setTables(snapshot.tables);
    } catch {
      setTables([]);
    } finally {
      setSchemaLoading(false);
    }
  }, []);

  const refreshMeta = useCallback(async () => {
    const [h, fns] = await Promise.all([client.health(), client.functions()]);
    setHealth(h);
    setFunctions(fns);
  }, []);

  /* ---------------- boot ---------------- */
  useEffect(() => {
    let alive = true;

    const boot = async () => {
      try {
        const detected = await detectEngine();
        if (!alive) return;
        setEngine(detected);
        await Promise.all([refreshSchema(), refreshMeta()]);
      } catch (err) {
        // A 401 on /api/health when a token is configured, or a native server
        // that drops mid-boot, must not strand the header on "Detecting…"
        // with an empty schema and function list.
        if (alive) pushToast('error', err instanceof Error ? err.message : String(err));
      } finally {
        if (alive) setEngine(getActiveMode());
      }
    };

    void boot();

    const unsubscribe = subscribeEngineChange((mode) => {
      if (alive) setEngine(mode);
    });

    return () => {
      alive = false;
      unsubscribe();
    };
  }, [refreshSchema, refreshMeta, pushToast]);

  /* ---------------- run ---------------- */
  const run = useCallback(
    async (explicit?: string) => {
      const statement = (explicit ?? sql).trim();
      if (!statement) {
        pushToast('info', 'Nothing to run: the editor is empty.');
        return;
      }
      setBusy(true);
      setError(null);
      setLastSql(statement);

      const startedAt = Date.now();
      try {
        const response = await client.execute(statement);
        if (isApiOk(response)) {
          setResults(response.results);
          setActiveIndex(0);
          setEngine(response.engine);
          const totalRows = response.results.reduce(
            (sum, r) => sum + (r.kind === 'select' ? r.rows.length : r.rows_affected),
            0,
          );
          const elapsed = Date.now() - startedAt;
          setHistory((prev) =>
            [
              {
                id: `${startedAt}-${Math.random().toString(36).slice(2, 8)}`,
                sql: statement,
                ok: true,
                at: startedAt,
                elapsedMs: elapsed,
                rows: totalRows,
                engine: response.engine,
              },
              ...prev,
            ].slice(0, 60),
          );
          pushToast('success', `Executed in ${elapsed} ms · ${totalRows} rows`);
          void refreshSchema();
        } else {
          setError(response.error);
          setEngine(response.engine);
          setResults([]);
          setHistory((prev) =>
            [
              {
                id: `${startedAt}-${Math.random().toString(36).slice(2, 8)}`,
                sql: statement,
                ok: false,
                at: startedAt,
                elapsedMs: Date.now() - startedAt,
                rows: 0,
                engine: response.engine,
              },
              ...prev,
            ].slice(0, 60),
          );
          pushToast('error', `${response.error.code}: ${response.error.message}`);
        }
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        setError({ code: 'CLIENT_ERROR', message, line: null, column: null });
        pushToast('error', message);
      } finally {
        setBusy(false);
      }
    },
    [sql, pushToast, refreshSchema],
  );

  /* ---------------- editor helpers ---------------- */
  const insertText = useCallback((text: string) => {
    setSql((prev) => {
      const trimmed = prev.replace(/\s+$/, '');
      return trimmed ? `${trimmed}\n${text}` : text;
    });
  }, []);

  const handleFormat = useCallback(() => {
    setSql((prev) => formatSql(prev));
    pushToast('info', 'Statement formatted.');
  }, [pushToast]);

  const saveSnippet = useCallback(() => {
    const trimmed = sql.trim();
    if (!trimmed) return;
    const next = [trimmed, ...savedSnippets.filter((s) => s !== trimmed)].slice(0, 20);
    setSavedSnippets(next);
    try {
      window.localStorage.setItem(LOCAL_SNIPPET_KEY, JSON.stringify(next));
      pushToast('success', 'Query saved to snippet library.');
    } catch {
      pushToast('error', 'Saved for this session only: browser storage is unavailable.');
    }
  }, [sql, savedSnippets, pushToast]);

  const toggleLocalMode = useCallback(async () => {
    const next = getActiveMode() === 'browser' ? false : true;
    setPreferLocal(next);
    const mode = await detectEngine(true);
    setEngine(mode);
    await Promise.all([refreshSchema(), refreshMeta()]);
    pushToast('info', next ? 'Using the in-browser engine.' : 'Re-probing the native server.');
  }, [refreshSchema, refreshMeta, pushToast]);

  /* ---------------- hotkeys ---------------- */
  useHotkeys({
    onRun: () => void run(),
    onPalette: () => setPaletteOpen((v) => !v),
    onSave: saveSnippet,
    onFormat: handleFormat,
    onDocs: () => setDocsOpen((open) => !open),
    onEscape: () => {
      setPaletteOpen(false);
      setDocsOpen(false);
    },
  });

  /* ---------------- commands ---------------- */
  const commands = useMemo<CommandItem[]>(
    () => [
      { id: 'run', label: 'Run query', hint: '⌘/Ctrl+Enter', group: 'Query', run: () => void run() },
      { id: 'format', label: 'Format statement', hint: 'Shift+Alt+F', group: 'Query', run: handleFormat },
      { id: 'save', label: 'Save to snippet library', hint: '⌘/Ctrl+S', group: 'Query', run: saveSnippet },
      { id: 'docs', label: 'Open Datacql reference', hint: 'F1', group: 'View', run: () => setDocsOpen(true) },
      {
        id: 'schema',
        label: 'Show schema explorer',
        group: 'View',
        run: () => setSidebarTab('schema'),
      },
      { id: 'history', label: 'Show query history', group: 'View', run: () => setSidebarTab('history') },
      { id: 'snippets', label: 'Show snippet library', group: 'View', run: () => setSidebarTab('snippets') },
      {
        id: 'font-up',
        label: 'Increase editor font size',
        group: 'View',
        run: () => setFontSize((s) => Math.min(20, s + 1)),
      },
      {
        id: 'font-down',
        label: 'Decrease editor font size',
        group: 'View',
        run: () => setFontSize((s) => Math.max(11, s - 1)),
      },
      {
        id: 'engine',
        label: 'Toggle browser / native engine',
        group: 'Engine',
        run: () => void toggleLocalMode(),
      },
      {
        id: 'refresh',
        label: 'Refresh schema',
        group: 'Engine',
        run: () => void refreshSchema(),
      },
      {
        id: 'clear',
        label: 'Clear editor',
        group: 'Query',
        run: () => {
          setSql('');
          setError(null);
        },
      },
    ],
    [run, handleFormat, saveSnippet, toggleLocalMode, refreshSchema],
  );

  const activeResult = results[activeIndex] ?? results[0] ?? null;
  const rowsReturned = activeResult ? activeResult.rows.length : 0;
  const connected = health?.ok === true || engine === 'browser';
  const version = health?.version ?? '0.1.0';
  const lastElapsed = activeResult ? Math.round(activeResult.elapsed_ms) : null;

  return (
    <div className="app-shell">
      <header className="app-header">
        <div className="app-brand">
          <span className="app-mark" aria-hidden="true">
            <Icon name="brand" size={22} />
          </span>
          <span className="app-title">Datacian</span>
          <span className="app-sub mono">workbench · Datacql</span>
        </div>
        <div className="app-header-actions">
          <span className={`engine-pill pill ${engine === 'native' ? 'pill-teal' : engine === 'browser' ? 'pill-amber' : ''}`}>
            {engine === 'native' ? 'Rust engine' : engine === 'browser' ? 'Browser engine' : 'Detecting…'}
          </span>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            onClick={() => setDocsOpen(true)}
            title="Datacql reference (F1)"
          >
            <Icon name="book" size={13} /> Docs
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            onClick={() => setPaletteOpen(true)}
            title="Command palette (Ctrl/Cmd+K)"
          >
            <Icon name="command" size={13} /> Commands
          </button>
        </div>
      </header>

      <div className="app-main">
        <div className="app-sidebar">
          <div className="sidebar-tabs tabs" role="tablist" aria-label="Sidebar sections">
            <button
              type="button"
              role="tab"
              aria-selected={sidebarTab === 'schema'}
              className="tab"
              onClick={() => setSidebarTab('schema')}
            >
              <Icon name="database" size={13} /> Schema
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={sidebarTab === 'history'}
              className="tab"
              onClick={() => setSidebarTab('history')}
            >
              <Icon name="history" size={13} /> History
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={sidebarTab === 'snippets'}
              className="tab"
              onClick={() => setSidebarTab('snippets')}
            >
              <Icon name="bookmark" size={13} /> Snippets
            </button>
          </div>

          {sidebarTab === 'schema' && (
            <SchemaExplorer
              tables={tables}
              loading={schemaLoading}
              onInsertText={insertText}
              onRefresh={() => void refreshSchema()}
              selectedTable={selectedTable}
              onSelectTable={setSelectedTable}
            />
          )}

          {sidebarTab === 'history' && (
            <div className="panel sidebar-panel">
              <div className="panel-body scroll-y">
                <HistoryPanel
                  history={history}
                  onPick={(next) => setSql(next)}
                  onClear={() => setHistory([])}
                />
              </div>
            </div>
          )}

          {sidebarTab === 'snippets' && (
            <div className="panel sidebar-panel">
              <div className="panel-body scroll-y">
                <SnippetLibrary onPick={(next) => setSql(next)} saved={savedSnippets} />
              </div>
            </div>
          )}
        </div>

        <div className="app-workspace">
          <QueryEditor
            value={sql}
            onChange={setSql}
            onRun={(explicit) => void run(explicit)}
            onFormat={handleFormat}
            errorLine={error?.line ?? null}
            errorMessage={error?.message ?? null}
            busy={busy}
            tables={tables}
            fontSize={fontSize}
          />

          {error && <ErrorPanel error={error} sql={lastSql} />}

          <ResultsPane
            results={results}
            activeIndex={activeIndex}
            onSelectTab={setActiveIndex}
            busy={busy}
            error={error}
          />
        </div>
      </div>

      <StatusBar
        engine={engine}
        connected={connected}
        lastElapsedMs={lastElapsed}
        rowsReturned={rowsReturned}
        tableCount={tables.length}
        busy={busy}
        version={version}
      />

      <ToastHost toasts={toasts} onDismiss={dismissToast} />
      <CommandPalette open={paletteOpen} onClose={() => setPaletteOpen(false)} commands={commands} />
      <DocsDrawer open={docsOpen} onClose={() => setDocsOpen(false)} functions={functions} />
    </div>
  );
}
