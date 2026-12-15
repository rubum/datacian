# Datacian / Datacql: Shared Contracts

Frozen interfaces every worker pod codes against. **Do not edit files you do not own.**
`crates/datacian/src/types.rs`, `src/ast.rs`, `src/lib.rs`, `src/main.rs`, `Cargo.toml`,
`CONTRACTS.md`, `package.json`, `index.html`, `src/main.tsx`, `src/App.tsx` and `src/styles/tokens.css`
are owned by the orchestrator.

## 1. What we are building

- **Datacian**: an embeddable, zero-dependency Rust database engine (tables, typed columns,
  constraints, journal persistence, transactions) served over HTTP.
- **Datacql**: the SQL-like query language it speaks (see the grammar summary in section 3).
- **UI editor**: a Vite + React + TypeScript workbench with a Datacql editor, live schema explorer,
  result grid, charts, history, docs, and an in-browser fallback engine so the app is fully
  interactive even with no native server running.

Rust crate root: `crates/datacian`. Frontend root: `src/`. Build output: `dist/`.

## 2. Rust module ownership and required signatures

| Module | Owner | Required public API |
| --- | --- | --- |
| `src/types.rs` | orchestrator | frozen (see file) |
| `src/ast.rs` | orchestrator | frozen (see file) |
| `src/lexer.rs` | D01 | `pub fn tokenize(sql: &str) -> DbResult<Vec<Token>>` |
| `src/parser.rs` | D02 | `pub fn parse(sql: &str) -> DbResult<Vec<Statement>>`, `pub fn parse_from_tokens(tokens: &[Token]) -> DbResult<Vec<Statement>>` |
| `src/functions.rs` | D03 | `pub fn call_scalar(name: &str, args: &[Value]) -> DbResult<Value>`, `pub fn is_aggregate(name: &str) -> bool`, `pub fn call_aggregate(name: &str, values: &[Value]) -> DbResult<Value>`, `pub fn catalog() -> Vec<FunctionInfo>` |
| `src/storage.rs` | D04 | `Database` struct + methods listed in 2.1 |
| `src/executor.rs` | D05 | `pub fn execute(db: &mut Database, stmt: &Statement) -> DbResult<QueryResult>`, `pub fn explain(db: &Database, stmt: &Statement) -> DbResult<QueryResult>` |
| `src/server.rs` | D06 | `pub struct ServerConfig { pub addr: String, pub data_path: Option<PathBuf>, pub web_root: Option<PathBuf> }` (+ `impl Default`), `pub fn serve(config: ServerConfig) -> DbResult<()>` |
| `src/bin/datashell.rs` | D07 | binary `datashell` |
| `tests/engine_tests.rs` | D08 | integration tests |

Every module starts with `use crate::types::{...};` and `use crate::ast::{...};`. No third-party
crates, no `unsafe`, no `unwrap()`/`expect()`/`panic!()` on user-reachable paths (tests may unwrap).
`std` only: `std::net`, `std::io`, `std::collections`, `std::sync`, `std::thread`, `std::time`.

### 2.1 `storage::Database`

```rust
pub struct Database { /* fields private to storage.rs */ }

impl Database {
    pub fn new() -> Self;                                        // in-memory
    pub fn open(path: impl Into<PathBuf>) -> DbResult<Self>;      // journal file; loads lines into recovery buffer
    pub fn set_journal_enabled(&mut self, enabled: bool);
    pub fn take_recovery_script(&mut self) -> Vec<String>;        // drains buffered journal lines (one per line)
    pub fn journal(&mut self, sql: &str) -> DbResult<()>;         // append one escaped single-line record; no-op when disabled/in-memory
    pub fn has_table(&self, name: &str) -> bool;
    pub fn table(&self, name: &str) -> DbResult<&Table>;          // DbError::NotFound when missing
    pub fn table_mut(&mut self, name: &str) -> DbResult<&mut Table>;
    pub fn table_names(&self) -> Vec<String>;                     // sorted
    pub fn create_table(&mut self, schema: TableSchema, if_not_exists: bool) -> DbResult<QueryResult>;
    pub fn drop_table(&mut self, name: &str, if_exists: bool) -> DbResult<QueryResult>;
    pub fn truncate_table(&mut self, name: &str) -> DbResult<QueryResult>;
    pub fn create_index(&mut self, name: &str, table: &str, column: &str, unique: bool) -> DbResult<QueryResult>;
    pub fn drop_index(&mut self, name: &str, if_exists: bool) -> DbResult<QueryResult>;
    pub fn find_index(&self, name: &str) -> Option<Index>;
    pub fn begin(&mut self) -> DbResult<()>;
    pub fn commit(&mut self) -> DbResult<()>;
    pub fn rollback(&mut self) -> DbResult<()>;
    pub fn in_transaction(&self) -> bool;
    pub fn tables_sorted(&self) -> Vec<&Table>;                   // for schema introspection
}
```
Rules: table names and index names are case-insensitive; the canonical key is lowercase.
`Database` must be `Send` (no interior `Rc`/`RefCell`). Constraint checks (NOT NULL, PRIMARY KEY
uniqueness, UNIQUE, type coercion through `Value::coerce_to`, DEFAULT application) are the
**executor's** responsibility; `create_table` only validates duplicate table names, resolves column
defaults, and rejects a table with zero columns or duplicate column names. `begin` snapshots all
tables into memory; `rollback` restores it; nested `BEGIN` returns `DbError::Semantic`.

### 2.2 Journal format (D04)

One record per line, prefix-escaped so multi-line scripts survive: newlines inside a script are
written as `\n` and backslashes as `\\`. Lines starting with `#` are comments and skipped on load.
Torn trailing lines (no terminating newline at EOF) are ignored on load.

## 3. Datacql language summary (D01, D02, D05, D08, D11)

Case-insensitive keywords, `--` line comments, `/* */` block comments, single-quoted strings with
`''` escapes, double-quoted/backticked/`[]` identifiers, `;` statement terminator optional on the
last statement.

```sql
CREATE TABLE [IF NOT EXISTS] name (col TYPE [PRIMARY KEY] [NOT NULL] [UNIQUE] [DEFAULT expr], ...);
DROP TABLE [IF EXISTS] name;
TRUNCATE TABLE name;
CREATE [UNIQUE] INDEX name ON table (column);
DROP INDEX [IF EXISTS] name;
SHOW TABLES;
DESCRIBE name;
SHOW FUNCTIONS;
EXPLAIN <statement>;
BEGIN; COMMIT; ROLLBACK;

INSERT INTO name [(col, ...)] VALUES (expr, ...), (...);
UPDATE name SET col = expr, ... [WHERE expr];
DELETE FROM name [WHERE expr];

SELECT [DISTINCT] item [AS alias], ...
  [FROM table [AS alias]
   [INNER|LEFT|RIGHT|CROSS JOIN table [AS alias] [ON expr]] ...]
  [WHERE expr] [GROUP BY expr, ...] [HAVING expr]
  [ORDER BY expr [ASC|DESC], ...]
  [LIMIT n] [OFFSET n];
```

Types: `INTEGER` (aliases INT/BIGINT/SERIAL), `FLOAT` (REAL/DOUBLE/DECIMAL), `TEXT`
(VARCHAR/CHAR/STRING), `BOOLEAN` (BOOL), `TIMESTAMP` (DATETIME/DATE).

Expressions: literals (numbers, strings, `TRUE`/`FALSE`, `NULL`), column refs (`col`, `t.col`),
arithmetic (`+ - * / %`, unary `-`), `||` string concat, comparisons (`= != <> < <= > >=` to
`IS [NOT] NULL`, `[NOT] BETWEEN`, `[NOT] IN (list)`, `[NOT] LIKE` with `%`/`_`), `AND`/`OR`/`NOT`,
`CASE [operand] WHEN ... THEN ... [ELSE ...] END`, `CAST(expr AS TYPE)`, and function calls
including aggregates (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `GROUP_CONCAT`, `STDDEV`).

Three-valued logic: comparisons with `NULL` evaluate to `NULL` (treated as false by `WHERE`),
`NULL AND FALSE` is `FALSE`, `NULL OR TRUE` is `TRUE`, and `IS NULL`/`IS NOT NULL` always return
`BOOLEAN`. `SELECT *` expands in schema order. `ORDER BY` may reference output aliases and 1-based
positional ordinals. Aggregate queries without `GROUP BY` produce exactly one row.

## 4. HTTP API (D06) and its JSON mirror (D11)

`POST /api/query` with body `{"sql": "..."}` returns

```json
{ "ok": true, "engine": "native", "results": [ /* QueryResult::to_json() objects */ ] }
```
or on error `{ "ok": false, "engine": "native", "error": { "code": "PARSE_ERROR", "message": "..." } }`
with the matching 4xx/5xx status (parse/lex/semantic/not-found/constraint => 400, other => 500).

`GET /api/schema` -> `{ "ok": true, "version": "0.1.0", "tables": [ { "name", "row_count",
"columns": [ { "name", "data_type", "nullable", "primary_key", "unique", "default" } ],
"indexes": [ { "name", "column", "unique" } ] } ] }` (alphabetical tables and columns in schema order).

`GET /api/health` -> `{ "ok": true, "engine": "datacian", "version": "0.1.0", "runtime": "native" }`

`GET /api/functions` -> `{ "ok": true, "functions": [ { "name", "kind", "signature", "description" } ] }`

Static files from `web_root` (default `./dist`) are served for `GET`, with `index.html` as the SPA
fallback for non-`/api` paths. Path traversal outside `web_root` must 403. CORS headers allow `*`
for `POST`/`GET`/`OPTIONS`. Request body limit 1 MiB, 15 s read timeout. State is shared behind
`Arc<Mutex<Database>>`, one thread per connection, and a failed request must never poison the
mutex (recover with `unwrap_or_else(|e| e.into_inner())`).

## 5. Frontend contracts

Stack: React 18 + Vite 5 + TypeScript strict. No UI or state libraries, no CSS frameworks.
Imports use `@/` -> `src/`. Shared types live in `src/types.ts` (orchestrator-owned).
Every component owns its own CSS file next to it and imports it directly. **All colours, fonts,
spacing and radii come from `src/styles/tokens.css` CSS variables** (never raw hex values).

Component files must export named symbols with exactly these props:

| Owner | File(s) | Exports |
| --- | --- | --- |
| D09 | `src/styles/global.css`, `src/styles/ui.css`, `src/components/ui/Icons.tsx` | `Icon(props: {name: string; size?: number; className?: string})`; utility classes `.btn`, `.btn-primary`, `.btn-ghost`, `.icon-btn`, `.panel`, `.panel-title`, `.pill`, `.kbd`, `.empty-state`, `.spinner`, `.scroll-y`, `.sr-only` |
| D10 | `src/api/client.ts` | `export const client: EngineClient`, `export function configureClient(opts?: { baseUrl?: string }): void` |
| D11 | `src/api/localEngine.ts` | `export function createLocalEngine(): EngineClient` (self-contained Datacql lexer/parser/executor in TypeScript + seeded demo dataset) |
| D12 | `src/components/QueryEditor.tsx` | `QueryEditor(props: QueryEditorProps)` |
| D13 | `src/components/ResultsPane.tsx`, `src/components/DataGrid.tsx` | `ResultsPane(props: ResultsPaneProps)`, `DataGrid(props: DataGridProps)` |
| D14 | `src/components/SchemaExplorer.tsx` | `SchemaExplorer(props: SchemaExplorerProps)` |
| D15 | `src/components/HistoryPanel.tsx`, `src/components/SnippetLibrary.tsx` | `HistoryPanel(props)`, `SnippetLibrary(props)` |
| D16 | `src/components/ChartPanel.tsx` | `ChartPanel(props: { result: QueryResult | null })` |
| D17 | `src/components/Feedback.tsx`, `src/components/ErrorPanel.tsx` | `StatusBar(props)`, `ToastHost(props)`, `ErrorPanel(props: { error: ApiError | null; sql?: string })` |
| D18 | `src/components/DocsDrawer.tsx`, `src/data/snippets.ts` | `DocsDrawer(props)`, `SNIPPETS: Snippet[]`, `KEYWORDS: string[]`, `FUNCTIONS_META: FunctionInfo[]` |
| D19 | `src/components/CommandPalette.tsx`, `src/hooks/useHotkeys.ts` | `CommandPalette(props)`, `useHotkeys(handlers)` |
| D20 | `src/components/PlanView.tsx`, `src/utils/format.ts` | `PlanView(props: { plan: string[] })`, `ResultMetrics(props: { result: QueryResult | null })`, `formatCell`, `toCsv`, `downloadCsv`, `formatNumber`, `formatDuration` |

**Prop shapes: `src/types.ts` is the single source of truth.** Every component MUST
`import type { <Name>Props } from '@/types'` and use that interface verbatim (do not redeclare prop
interfaces locally). The frozen interfaces are: `QueryEditorProps`, `ResultsPaneProps`,
`SchemaExplorerProps`, `HistoryPanelProps`, `SnippetLibraryProps`, `StatusBarProps`,
`ToastHostProps`, `ErrorPanelProps`, `DocsDrawerProps`, `CommandPaletteProps`, `ChartPanelProps`,
`PlanViewProps`, `HotkeyHandlers`. `DataGrid` (in `DataGrid.tsx`) and `ResultMetrics` /
`PlanView` declare their own props inline as shown below:

```ts
interface DataGridProps { columns: string[]; columnTypes: string[]; rows: CellValue[][]; maxRows?: number; }
// PlanView:  ({ plan }: { plan: string[]; elapsedMs?: number })
// ResultMetrics: ({ result }: { result: QueryResult | null })
```

Keyboard contract (D19): `Ctrl/Cmd+Enter` run, `Ctrl/Cmd+K` command palette, `Ctrl/Cmd+S` save
snippet, `Shift+Alt+F` format, `F1` docs, `Esc` closes overlays. Never fire when focus is inside
an input, textarea or contenteditable **except** for `Cmd+Enter`, `Cmd+K` and `Esc`.

## 6. Visual direction (all frontend pods)

"Deep-sea terminal" aesthetic: abyssal navy surfaces, coral/amber accents, monospace data
typography. Dense desktop workbench layout (sidebar 280px, editor top, results bottom, status bar
48px). No purple gradients, no glassmorphism blur soup, no emoji as UI icons (the icon set in D09
uses inline SVG paths). Focus states must be visible with a 2px accent ring. Body text 13px,
grid cells 12.5px monospace, panel titles 11px uppercase with `letter-spacing: 0.08em`.
Motion: 120-180ms ease-out transitions only, and respect `prefers-reduced-motion`.

## 7. Review pods

Reviewers write `reviews/<id>-<slug>.md` with a `Verdict: PASS | CHANGES_REQUESTED` line, then
findings ordered by severity, each with `file:line`, the concrete failure trigger, and a
copy-pasteable fix. Reviewers never edit source files; the orchestrator applies fixes.
