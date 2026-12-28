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

const KEYWORDS_SORTED = [
  'LEFT JOIN', 'INNER JOIN', 'GROUP BY', 'ORDER BY', 'CREATE TABLE', 'DROP TABLE',
  'DELETE FROM', 'INSERT INTO', 'SELECT', 'FROM', 'WHERE', 'HAVING', 'LIMIT', 'OFFSET',
  'VALUES', 'UPDATE', 'SET', 'JOIN', 'ON', 'DISTINCT', 'AND', 'OR', 'NOT', 'IN', 'LIKE',
  'BETWEEN', 'IS', 'NULL', 'ASC', 'DESC', 'AS', 'TRUE', 'FALSE', 'EXPLAIN', 'SHOW', 'TABLES',
  'FUNCTIONS', 'DESCRIBE',
];

const CLAUSE_KEYWORDS = [
  'SELECT', 'FROM', 'WHERE', 'GROUP BY', 'HAVING', 'ORDER BY', 'LIMIT', 'OFFSET',
  'JOIN', 'INNER JOIN', 'LEFT JOIN', 'ON', 'INSERT INTO', 'VALUES', 'UPDATE', 'SET',
  'DELETE FROM', 'CREATE TABLE', 'DROP TABLE', 'EXPLAIN',
];

// One left-to-right scan so a quote inside a comment, a comment marker inside
// a string, or a doubled quote stays part of its own token.
const TOKEN_PATTERN = /--[^\n]*|\/\*[\s\S]*?\*\/|'(?:[^']|'')*'|"(?:[^"]|"")*"/g;

const KEYWORD_PATTERNS: Array<readonly [string, RegExp]> = KEYWORDS_SORTED.map((kw) => [
  kw,
  new RegExp(`\\b${kw.replace(/ /g, '\\s+')}\\b`, 'gi'),
]);

// Longest alternatives first so "DELETE FROM" wins over "FROM" and "LEFT JOIN"
// over "JOIN" in a single pass, with no split keywords to re-join.
const CLAUSE_PATTERN = new RegExp(
  `\\s*\\b(?:${[...CLAUSE_KEYWORDS]
    .sort((a, b) => b.length - a.length)
    .map((kw) => kw.replace(/ /g, '\\s+'))
    .join('|')})\\b`,
  'gi',
);

/** Lightweight keyword formatter: uppercases keywords and puts major clauses on their own line. */
export function formatSql(sql: string): string {
  const protected_: string[] = [];

  // Strings, quoted identifiers and comments are masked before any whitespace
  // or case rewrite so their contents survive verbatim.
  const input = sql.replace(/\r\n?/g, '\n');
  let masked = input.replace(TOKEN_PATTERN, (token) => {
    protected_.push(token);
    return `\u0000${protected_.length - 1}\u0000`;
  });

  masked = masked.replace(/[ \t]+/g, ' ').replace(/ *\n */g, '\n').trim();
  if (!masked) return sql;

  for (const [kw, re] of KEYWORD_PATTERNS) {
    masked = masked.replace(re, kw);
  }

  masked = masked.replace(CLAUSE_PATTERN, (match) => `\n${match.trim().toUpperCase()}`);
  masked = masked.replace(/^\n+/, '').replace(/\n{2,}/g, '\n');
  masked = masked.replace(/\nON\b/g, '\n  ON');

  return masked.replace(/\u0000(\d+)\u0000/g, (_, i) => protected_[Number(i)]);
}

export function resultSummary(result: QueryResult | null): string {
  if (!result) return 'No result yet';
  if (result.kind === 'select') return `${result.rows.length} row${result.rows.length === 1 ? '' : 's'} in ${formatMs(result.elapsed_ms)}`;
  if (result.kind === 'mutation' || result.kind === 'ddl') return result.message;
  return result.message || result.kind;
}

const CSV_SPECIAL = /[",\r\n]/;

function csvField(v: CellValue): string {
  if (v == null) return '';
  const raw = typeof v === 'string' ? v : String(v);
  if (!CSV_SPECIAL.test(raw)) return raw;
  return `"${raw.replace(/"/g, '""')}"`;
}

/** RFC 4180 CSV: header row plus one record per row, fields quoted only when needed. */
export function toCsv(columns: string[], rows: CellValue[][]): string {
  const lines = [columns.map((c) => csvField(c)).join(',')];
  for (const row of rows) {
    lines.push(row.map((cell) => csvField(cell)).join(','));
  }
  return lines.join('\r\n');
}

export function downloadCsv(filename: string, columns: string[], rows: CellValue[][]): void {
  if (typeof document === 'undefined') return;
  const blob = new Blob([toCsv(columns, rows)], { type: 'text/csv;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = filename;
  anchor.style.display = 'none';
  document.body.appendChild(anchor);
  anchor.click();
  document.body.removeChild(anchor);
  URL.revokeObjectURL(url);
}

/** Compact duration label: sub-ms shows fractional ms, sub-second whole ms, else seconds. */
export function formatDuration(ms: number): string {
  if (!Number.isFinite(ms)) return '-';
  if (ms < 1) return `${ms.toFixed(2)} ms`;
  if (ms < 1000) {
    const rounded = Math.round(ms);
    if (rounded < 1000) return `${rounded} ms`;
  }
  return `${(ms / 1000).toFixed(2)} s`;
}
