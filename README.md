# Datacian

An embeddable, zero-dependency Rust database engine with its own SQL-like query language,
**Datacql**, plus a React workbench for writing and exploring queries.

- **Engine**: pure `std` Rust. No third-party crates, no `unsafe`, no async runtime.
- **Persistence**: single-file escaped journal with torn-line recovery, plus snapshot rollback
  for transactions.
- **Workbench**: Vite + React + TypeScript with a Datacql editor, schema explorer, result grid,
  charts, query history, snippets, `EXPLAIN` plans, and an in-browser fallback engine so the UI
  stays fully interactive when no native server is running.

## Layout

```
crates/datacian/            Rust engine crate
  src/lexer.rs              Datacql tokenizer
  src/parser.rs             recursive-descent parser with line/column diagnostics
  src/ast.rs                frozen AST types
  src/executor.rs           execution engine
  src/functions.rs          scalar and aggregate function catalog
  src/storage.rs            tables, constraints, journal, transactions
  src/server.rs             HTTP API + static asset host
  src/bin/datashell.rs      datashell CLI and REPL
  tests/engine_tests.rs     integration suite
src/                        Workbench frontend
  api/client.ts             engine detection (native first, browser fallback)
  api/localEngine.ts        in-browser Datacql engine
  components/               editor, results, charts, schema, history, docs, palette
  components/ui/Icons.tsx   icon set
  styles/                   deep-sea terminal design system
CONTRACTS.md                module interfaces and ownership notes
```

## Quickstart

Engine tests:

```bash
cargo test --offline
```

Run the server (serves the API and, when `dist/` exists, the built workbench):

```bash
cargo run --bin datacian -- --port 8787 --data datacian.log --web-root dist
```

Interactive shell:

```bash
cargo run --bin datashell
cargo run --bin datashell -- -e "SELECT 1 + 1 AS two"
```

Workbench:

```bash
npm install
npm run dev      # dev server
npm run build    # production bundle into dist/
npm run typecheck
```

## HTTP API

| Method | Route | Description |
| --- | --- | --- |
| POST | `/api/query` | Execute a Datacql script; body `{ "sql": "..." }` |
| GET | `/api/schema` | Current tables, columns, indexes |
| GET | `/api/functions` | Built-in function catalog |
| GET | `/api/health` | Engine identity and runtime (`native` or `browser`) |

## Datacql in sixty seconds

```sql
CREATE TABLE crew (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  shell TEXT,
  depth REAL DEFAULT 0,
  active BOOLEAN
);

INSERT INTO crew (id, name, shell, depth, active)
VALUES (1, 'Nautilus', 'chambered', 412.5, true),
       (2, 'Mantis', 'smashing', 18.0, true),
       (3, 'Fiddler', 'burrowing', 0.2, false);

SELECT shell, COUNT(*) AS members, ROUND(AVG(depth), 2) AS avg_depth
FROM crew
WHERE active = true
GROUP BY shell
HAVING COUNT(*) >= 1
ORDER BY avg_depth DESC
LIMIT 5;
```

Supported statements: `CREATE TABLE`, `DROP TABLE`, `TRUNCATE`, `CREATE INDEX`, `DROP INDEX`,
`INSERT`, `UPDATE`, `DELETE`, `SELECT` (joins including `LEFT JOIN`, `GROUP BY`, `HAVING`,
`DISTINCT`, `ORDER BY` by alias or ordinal, `LIMIT`/`OFFSET`),
`BEGIN`/`COMMIT`/`ROLLBACK`, `EXPLAIN`, `SHOW TABLES`, `SHOW FUNCTIONS`, `DESCRIBE`.

## Limits

Datacian targets small-to-medium datasets held in memory, with durability from an append-only
journal. It is not a replacement for a page-cached B-tree store: large tables are scanned
linearly, and indexes exist for uniqueness checks and lookups rather than for cost-based
query planning.

## License

MIT
