import { useState } from 'react';
import type { SchemaExplorerProps } from '@/types';
import { Icon } from './ui/Icons';

// Mirrors RESERVED_KEYWORDS in crates/datacian/src/ast.rs: a bare word that
// matches one is read as a keyword, so it has to be delimited.
const RESERVED = new Set([
  'SELECT', 'FROM', 'WHERE', 'INSERT', 'INTO', 'VALUES', 'UPDATE', 'SET', 'DELETE', 'CREATE',
  'TABLE', 'DROP', 'INDEX', 'UNIQUE', 'PRIMARY', 'KEY', 'NOT', 'NULL', 'DEFAULT', 'AND', 'OR',
  'ORDER', 'GROUP', 'BY', 'HAVING', 'LIMIT', 'OFFSET', 'ASC', 'DESC', 'JOIN', 'INNER', 'LEFT',
  'RIGHT', 'CROSS', 'ON', 'AS', 'DISTINCT', 'IS', 'IN', 'BETWEEN', 'LIKE', 'CASE', 'WHEN', 'THEN',
  'ELSE', 'END', 'CAST', 'EXPLAIN', 'BEGIN', 'COMMIT', 'ROLLBACK', 'SHOW', 'TABLES', 'DESCRIBE',
  'FUNCTIONS', 'IF', 'EXISTS', 'TRUNCATE', 'TRUE', 'FALSE',
]);

/** Delimits an identifier only when a bare word would change its meaning. */
function quoteIdent(name: string): string {
  const bare = /^[A-Za-z_][A-Za-z0-9_]*$/.test(name) && !RESERVED.has(name.toUpperCase());
  return bare ? name : `"${name.replace(/"/g, '""')}"`;
}

export function SchemaExplorer({
  tables,
  loading,
  onInsertText,
  onRefresh,
  selectedTable,
  onSelectTable,
}: SchemaExplorerProps) {
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});

  const toggle = (name: string) => {
    setExpanded((prev) => ({ ...prev, [name]: !prev[name] }));
    onSelectTable?.(name);
  };

  return (
    <aside className="schema-explorer panel" aria-label="Schema explorer">
      <header className="panel-head">
        <h2 className="panel-title">
          <Icon name="database" size={14} /> Schema
        </h2>
        <div className="panel-actions">
          <button
            type="button"
            className="icon-btn icon-btn-sm"
            onClick={onRefresh}
            disabled={loading}
            aria-label="Refresh schema"
            title="Refresh schema"
          >
            <Icon name="refresh" size={14} />
          </button>
        </div>
      </header>

      <div className="panel-body scroll-y">
        {loading && tables.length === 0 && (
          <div className="empty-state">
            <span className="spinner" aria-hidden="true" /> Loading schema…
          </div>
        )}

        {!loading && tables.length === 0 && (
          <div className="empty-state">
            <Icon name="table-plus" size={24} />
            <strong>No tables yet</strong>
            <span>Run a CREATE TABLE statement to get started.</span>
          </div>
        )}

        {tables.map((table) => {
          const open = expanded[table.name] ?? table.name === selectedTable;
          return (
            <div className={`schema-table${open ? ' is-open' : ''}`} key={table.name}>
              <div className="schema-table-head">
                <button
                  type="button"
                  className="schema-table-toggle"
                  onClick={() => toggle(table.name)}
                  aria-expanded={open}
                >
                  <span className={`schema-caret${open ? ' is-open' : ''}`} aria-hidden="true">
                    ▸
                  </span>
                  <Icon name="table" size={14} />
                  <span className="schema-table-name mono">{table.name}</span>
                  <span className="pill schema-count">{table.row_count}</span>
                </button>
                <button
                  type="button"
                  className="icon-btn icon-btn-sm"
                  title={`Insert SELECT for ${table.name}`}
                  aria-label={`Insert SELECT for ${table.name}`}
                  onClick={() => onInsertText(`SELECT * FROM ${quoteIdent(table.name)} LIMIT 25;`)}
                >
                  <Icon name="plus" size={13} />
                </button>
              </div>

              {open && (
                <ul className="schema-cols">
                  {table.columns.map((col) => (
                    <li key={col.name}>
                      <button
                        type="button"
                        className="schema-col"
                        title={`Insert ${col.name}`}
                        onClick={() => onInsertText(quoteIdent(col.name))}
                      >
                        <span className="schema-col-name mono">{col.name}</span>
                        <span className="schema-col-type mono">{col.data_type}</span>
                        {col.primary_key && <span className="pill pill-amber">PK</span>}
                        {col.unique && !col.primary_key && <span className="pill">UQ</span>}
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          );
        })}
      </div>
    </aside>
  );
}

export default SchemaExplorer;
