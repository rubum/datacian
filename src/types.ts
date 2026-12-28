/**
 * Datacian Workbench shared TypeScript contracts (orchestrator-owned, frozen).
 * Mirrors the JSON emitted by the Rust server in crates/datacian/src/types.rs.
 */

export type CellValue = string | number | boolean | null;

export type ResultKind = 'select' | 'mutation' | 'ddl' | 'info' | 'explain' | 'empty';

/** One statement result. Field names mirror `QueryResult::to_json` in Rust. */
export interface QueryResult {
  kind: ResultKind;
  columns: string[];
  column_types: string[];
  rows: CellValue[][];
  rows_affected: number;
  message: string;
  elapsed_ms: number;
  plan: string[];
}

export interface ApiError {
  code: string;
  message: string;
  line?: number | null;
  column?: number | null;
}

export type EngineMode = 'native' | 'browser' | 'detecting';

export interface ApiOk {
  ok: true;
  engine: 'native' | 'browser';
  results: QueryResult[];
}

export interface ApiErr {
  ok: false;
  engine: 'native' | 'browser';
  error: ApiError;
}

export type ApiResponse = ApiOk | ApiErr;

export interface ColumnInfo {
  name: string;
  data_type: string;
  nullable: boolean;
  primary_key: boolean;
  unique: boolean;
  default: CellValue;
}

export interface IndexInfo {
  name: string;
  column: string;
  unique: boolean;
}

export interface TableInfo {
  name: string;
  row_count: number;
  columns: ColumnInfo[];
  indexes: IndexInfo[];
}

export interface SchemaSnapshot {
  tables: TableInfo[];
  version: string;
}

export interface HealthInfo {
  ok: boolean;
  engine: string;
  version: string;
  runtime: string;
}

export interface FunctionInfo {
  name: string;
  kind: 'scalar' | 'aggregate';
  signature: string;
  description: string;
}

/** The contract every engine backend (native Rust server or in-browser fallback) satisfies. */
export interface EngineClient {
  mode(): EngineMode;
  execute(sql: string): Promise<ApiResponse>;
  schema(): Promise<SchemaSnapshot>;
  health(): Promise<HealthInfo>;
  functions(): Promise<FunctionInfo[]>;
}

export interface HistoryEntry {
  id: string;
  sql: string;
  ok: boolean;
  at: number;
  elapsedMs: number;
  rows: number;
  engine: 'native' | 'browser';
}

export type SnippetCategory = 'basics' | 'filter' | 'aggregate' | 'joins' | 'schema' | 'advanced';

export interface Snippet {
  id: string;
  title: string;
  description: string;
  sql: string;
  category: SnippetCategory;
}

export interface ToastItem {
  id: string;
  kind: 'success' | 'error' | 'info';
  message: string;
}

export interface CommandItem {
  id: string;
  label: string;
  hint?: string;
  group?: string;
  run: () => void;
}

/* ------------------------------------------------------------------ */
/* Component prop contracts (every pod must match these exactly).      */
/* ------------------------------------------------------------------ */

export interface QueryEditorProps {
  value: string;
  onChange: (next: string) => void;
  onRun: (sql?: string) => void;
  onFormat?: () => void;
  errorLine?: number | null;
  errorMessage?: string | null;
  busy: boolean;
  tables: TableInfo[];
  fontSize?: number;
}

export interface ResultsPaneProps {
  results: QueryResult[];
  activeIndex: number;
  onSelectTab: (index: number) => void;
  busy: boolean;
  error?: ApiError | null;
}

export interface SchemaExplorerProps {
  tables: TableInfo[];
  loading: boolean;
  onInsertText: (text: string) => void;
  onRefresh: () => void;
  selectedTable?: string | null;
  onSelectTable?: (name: string) => void;
}

export interface HistoryPanelProps {
  history: HistoryEntry[];
  onPick: (sql: string) => void;
  onClear: () => void;
}

export interface SnippetLibraryProps {
  onPick: (sql: string) => void;
  /** Queries saved from the editor, shown above the built-in snippets. */
  saved?: string[];
}

export interface ChartPanelProps {
  result: QueryResult | null;
}

export interface StatusBarProps {
  engine: EngineMode;
  connected: boolean;
  lastElapsedMs: number | null;
  rowsReturned: number;
  tableCount: number;
  busy: boolean;
  version: string;
}

export interface ToastHostProps {
  toasts: ToastItem[];
  onDismiss: (id: string) => void;
}

export interface ErrorPanelProps {
  error: ApiError | null;
  sql?: string;
}

export interface DocsDrawerProps {
  open: boolean;
  onClose: () => void;
  functions: FunctionInfo[];
}

export interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  commands: CommandItem[];
}

export interface PlanViewProps {
  plan: string[];
  elapsedMs: number;
}

export interface HotkeyHandlers {
  onRun?: () => void;
  onPalette?: () => void;
  onSave?: () => void;
  onFormat?: () => void;
  onDocs?: () => void;
  onEscape?: () => void;
  onFocusEditor?: () => void;
}
