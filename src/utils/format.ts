import type { CellValue, QueryResult } from '@/types';

export function formatCell(v: CellValue): string {
  if (v == null) return 'NULL';
  if (typeof v === 'boolean') return v ? 'true' : 'false';
  if (typeof v === 'number') {
    if (Number.isInteger(v)) return String(v);
    return v.toFixed(Math.abs(v) < 10 ? 2 : 1);
  }
  return v;
}

export function formatNumber(n: number): string {
  if (!Number.isFinite(n)) return String(n);
  if (Number.isInteger(n)) return n.toLocaleString('en-US');
  return n.toLocaleString('en-US', { maximumFractionDigits: 2 });
}

export function formatMs(ms: number): string {
  if (!Number.isFinite(ms)) return '-';
  if (ms < 1) return `${ms.toFixed(2)} ms`;
  if (ms < 1000) return `${ms.toFixed(1)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

export function relativeTime(ts: number): string {
  const diff = Math.max(0, Date.now() - ts);
  const s = Math.floor(diff / 1000);
  if (s < 5) return 'just now';
  if (s < 60) return `${s}s ago`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  return new Date(ts).toLocaleDateString();
}

const CLAUSE_KEYWORDS = [
  'SELECT', 'FROM', 'WHERE', 'GROUP BY', 'HAVING', 'ORDER BY', 'LIMIT', 'OFFSET',
  'JOIN', 'INNER JOIN', 'LEFT JOIN', 'ON', 'INSERT INTO', 'VALUES', 'UPDATE', 'SET',
  'DELETE FROM', 'CREATE TABLE', 'DROP TABLE', 'EXPLAIN',
];

/** Lightweight keyword formatter: uppercases keywords and puts major clauses on their own line. */
export function formatSql(sql: string): string {
  const tokens = sql.replace(/\s+/g, ' ').trim();
  if (!tokens) return sql;

  const protected_: string[] = [];
  let masked = tokens.replace(/'(?:[^']|'')*'/g, (m) => {
    protected_.push(m);
    return `\u0000${protected_.length - 1}\u0000`;
  });

  const upper = masked.toUpperCase();
  for (const kw of KEYWORDS_SORTED) {
    const re = new RegExp(`\\b${kw.replace(/ /g, '\\s+')}\\b`, 'g');
    masked = masked.replace(re, kw);
  }
  void upper;

  for (const kw of CLAUSE_KEYWORDS) {
    const re = new RegExp(`\\s*\\b${kw.replace(/ /g, '\\s+')}\\b`, 'g');
    masked = masked.replace(re, `\n${kw}`);
  }
  // Re-join multi-word keywords that got split across lines.
  masked = masked.replace(/\nGROUP\nBY/g, '\nGROUP BY').replace(/\nORDER\nBY/g, '\nORDER BY');
  masked = masked.replace(/\nINNER\nJOIN/g, '\nINNER JOIN').replace(/\nLEFT\nJOIN/g, '\nLEFT JOIN');
  masked = masked.replace(/\nINSERT\nINTO/g, '\nINSERT INTO').replace(/\nDELETE\nFROM/g, '\nDELETE FROM');
  masked = masked.replace(/\nCREATE\nTABLE/g, '\nCREATE TABLE').replace(/\nDROP\nTABLE/g, '\nDROP TABLE');

  masked = masked.replace(/^\n/, '');
  masked = masked.replace(/\n+ON\b/g, '\n  ON');

  return masked.replace(/\u0000(\d+)\u0000/g, (_, i) => protected_[Number(i)]);
}

const KEYWORDS_SORTED = [
  'LEFT JOIN', 'INNER JOIN', 'GROUP BY', 'ORDER BY', 'CREATE TABLE', 'DROP TABLE',
  'DELETE FROM', 'INSERT INTO', 'SELECT', 'FROM', 'WHERE', 'HAVING', 'LIMIT', 'OFFSET',
  'VALUES', 'UPDATE', 'SET', 'JOIN', 'ON', 'DISTINCT', 'AND', 'OR', 'NOT', 'IN', 'LIKE',
  'BETWEEN', 'IS', 'NULL', 'ASC', 'DESC', 'AS', 'TRUE', 'FALSE', 'EXPLAIN', 'SHOW', 'TABLES',
  'FUNCTIONS', 'DESCRIBE',
];

export function resultSummary(result: QueryResult | null): string {
  if (!result) return 'No result yet';
  if (result.kind === 'select') return `${result.rows.length} row${result.rows.length === 1 ? '' : 's'} in ${formatMs(result.elapsed_ms)}`;
  if (result.kind === 'mutation' || result.kind === 'ddl') return result.message;
  return result.message || result.kind;
}
