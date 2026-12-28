/**
 * In-browser fallback engine for the Datacian workbench.
 *
 * Implements the `EngineClient` contract (see `@/types`) without a server: a
 * self-contained Datacql tokenizer, recursive-descent parser and executor over
 * an in-memory catalogue seeded with the demo dataset (species, reefs, catches)
 * that the snippet library and the starter query expect.
 *
 * The engine is intentionally a subset of the Rust one: it covers the read path
 * (SELECT with joins, grouping, aggregates, HAVING, ORDER BY, LIMIT/OFFSET),
 * the write path (INSERT, UPDATE, DELETE), DDL (tables and indexes), explicit
 * transactions and the introspection statements (SHOW TABLES, SHOW FUNCTIONS,
 * DESCRIBE, EXPLAIN).
 */

import type {
  ApiResponse,
  CellValue,
  ColumnInfo,
  EngineClient,
  EngineMode,
  FunctionInfo,
  HealthInfo,
  IndexInfo,
  QueryResult,
  ResultKind,
  SchemaSnapshot,
  TableInfo,
} from '@/types';

type ErrorCode =
  | 'PARSE_ERROR'
  | 'SEMANTIC_ERROR'
  | 'NOT_FOUND'
  | 'CONSTRAINT'
  | 'UNSUPPORTED'
  | 'INTERNAL_ERROR';

export class DatacqlError extends Error {
  readonly code: ErrorCode;
  readonly line: number | null;
  readonly column: number | null;

  constructor(code: ErrorCode, message: string, line: number | null = null, column: number | null = null) {
    super(message);
    this.name = 'DatacqlError';
    this.code = code;
    this.line = line;
    this.column = column;
  }
}

/* -------------------------------------------------------------------------- */
/* Tokens                                                                      */
/* -------------------------------------------------------------------------- */

type TokenKind = 'word' | 'quoted' | 'number' | 'string' | 'symbol';

interface Token {
  kind: TokenKind;
  value: string;
  line: number;
  column: number;
}

const RESERVED = new Set([
  'SELECT', 'FROM', 'WHERE', 'GROUP', 'ORDER', 'BY', 'HAVING', 'LIMIT', 'OFFSET',
  'AS', 'AND', 'OR', 'NOT', 'IN', 'IS', 'NULL', 'LIKE', 'BETWEEN', 'ASC', 'DESC',
  'DISTINCT', 'JOIN', 'INNER', 'LEFT', 'RIGHT', 'FULL', 'OUTER', 'CROSS', 'ON',
  'INSERT', 'INTO', 'VALUES', 'UPDATE', 'SET', 'DELETE', 'CREATE', 'DROP', 'TABLE',
  'INDEX', 'UNIQUE', 'IF', 'EXISTS', 'PRIMARY', 'KEY', 'DEFAULT', 'TRUE', 'FALSE',
  'BEGIN', 'COMMIT', 'ROLLBACK', 'TRANSACTION', 'START', 'SHOW', 'TABLES',
  'FUNCTIONS', 'DESCRIBE', 'EXPLAIN', 'CASE', 'WHEN', 'THEN', 'ELSE', 'END', 'CAST',
]);

const TWO_CHAR_SYMBOLS = ['<>', '!=', '<=', '>=', '||'];

function tokenize(sql: string): Token[] {
  const tokens: Token[] = [];
  const n = sql.length;
  let i = 0;
  let line = 1;
  let lineStart = 0;

  const push = (kind: TokenKind, value: string, start: number, startLine: number): void => {
    tokens.push({ kind, value, line: startLine, column: start - lineStart + 1 });
  };

  while (i < n) {
    const ch = sql[i];

    if (ch === '\n') {
      i += 1;
      line += 1;
      lineStart = i;
      continue;
    }
    if (ch === ' ' || ch === '\t' || ch === '\r') {
      i += 1;
      continue;
    }
    if (ch === '-' && sql[i + 1] === '-') {
      while (i < n && sql[i] !== '\n') i += 1;
      continue;
    }
    if (ch === '/' && sql[i + 1] === '*') {
      const startLine = line;
      let depth = 1;
      i += 2;
      while (i < n && depth > 0) {
        if (sql[i] === '/' && sql[i + 1] === '*') {
          depth += 1;
          i += 2;
        } else if (sql[i] === '*' && sql[i + 1] === '/') {
          depth -= 1;
          i += 2;
        } else {
          if (sql[i] === '\n') {
            line += 1;
            lineStart = i + 1;
          }
          i += 1;
        }
      }
      if (depth > 0) {
        throw new DatacqlError('PARSE_ERROR', `unterminated block comment at line ${startLine}`, startLine, 1);
      }
      continue;
    }

    const start = i;
    const startLine = line;

    if (ch === "'" || ch === '"') {
      const quote = ch;
      let value = '';
      let closed = false;
      i += 1;
      while (i < n) {
        const c = sql[i];
        if (c === quote) {
          if (sql[i + 1] === quote) {
            value += quote;
            i += 2;
            continue;
          }
          i += 1;
          closed = true;
          break;
        }
        if (c === '\n') {
          line += 1;
          lineStart = i + 1;
        }
        value += c;
        i += 1;
      }
      if (!closed) {
        throw new DatacqlError('PARSE_ERROR', `unterminated ${quote === "'" ? 'string' : 'identifier'} at line ${startLine}`, startLine, start - lineStart + 1);
      }
      push(quote === "'" ? 'string' : 'quoted', value, start, startLine);
      continue;
    }

    if (ch >= '0' && ch <= '9') {
      const rest = sql.slice(i);
      const match = /^\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(rest);
      const text = match ? match[0] : ch;
      i += text.length;
      push('number', text, start, startLine);
      continue;
    }

    if (/[A-Za-z_]/.test(ch)) {
      const rest = sql.slice(i);
      const match = /^[A-Za-z_][A-Za-z0-9_]*/.exec(rest);
      const text = match ? match[0] : ch;
      i += text.length;
      push('word', text, start, startLine);
      continue;
    }

    const two = sql.slice(i, i + 2);
    if (TWO_CHAR_SYMBOLS.includes(two)) {
      i += 2;
      push('symbol', two, start, startLine);
      continue;
    }

    if ('(),;.*+-/%=<>'.includes(ch)) {
      i += 1;
      push('symbol', ch, start, startLine);
      continue;
    }

    throw new DatacqlError('PARSE_ERROR', `unexpected character '${ch}' at line ${line}`, line, start - lineStart + 1);
  }

  return tokens;
}

/* -------------------------------------------------------------------------- */
/* AST                                                                        */
/* -------------------------------------------------------------------------- */

export type Expr =
  | { kind: 'lit'; value: CellValue }
  | { kind: 'col'; qualifier: string | null; name: string }
  | { kind: 'unary'; op: 'NOT' | '-'; expr: Expr }
  | { kind: 'binary'; op: string; left: Expr; right: Expr }
  | { kind: 'call'; name: string; args: Expr[]; star: boolean; distinct: boolean }
  | { kind: 'case'; operand: Expr | null; whens: { when: Expr; then: Expr }[]; else: Expr | null }
  | { kind: 'cast'; expr: Expr; dataType: string }
  | { kind: 'isnull'; expr: Expr; negated: boolean }
  | { kind: 'in'; expr: Expr; list: Expr[]; negated: boolean }
  | { kind: 'between'; expr: Expr; low: Expr; high: Expr; negated: boolean }
  | { kind: 'like'; expr: Expr; pattern: Expr; negated: boolean };

type SelectItem =
  | { kind: 'star'; qualifier: string | null }
  | { kind: 'expr'; expr: Expr; alias: string | null };

interface TableRef {
  name: string;
  alias: string;
}

interface JoinClause {
  join: 'inner' | 'left' | 'right' | 'cross';
  table: TableRef;
  on: Expr | null;
}

interface SelectStmt {
  kind: 'select';
  distinct: boolean;
  items: SelectItem[];
  from: TableRef | null;
  joins: JoinClause[];
  where: Expr | null;
  groupBy: Expr[];
  having: Expr | null;
  orderBy: { expr: Expr; desc: boolean }[];
  limit: number | null;
  offset: number | null;
}

interface ColumnSpec {
  name: string;
  dataType: string;
  nullable: boolean;
  primaryKey: boolean;
  unique: boolean;
  defaultValue: Expr | null;
}

type Statement =
  | SelectStmt
  | { kind: 'insert'; table: string; columns: string[] | null; rows: Expr[][] }
  | { kind: 'update'; table: string; assignments: { column: string; expr: Expr }[]; where: Expr | null }
  | { kind: 'delete'; table: string; where: Expr | null }
  | { kind: 'create_table'; name: string; columns: ColumnSpec[]; ifNotExists: boolean }
  | { kind: 'drop_table'; name: string; ifExists: boolean }
  | { kind: 'create_index'; name: string; table: string; column: string; unique: boolean }
  | { kind: 'drop_index'; name: string; ifExists: boolean }
  | { kind: 'begin' }
  | { kind: 'commit' }
  | { kind: 'rollback' }
  | { kind: 'show_tables' }
  | { kind: 'show_functions' }
  | { kind: 'describe'; table: string }
  | { kind: 'explain'; statement: Statement };

/* -------------------------------------------------------------------------- */
/* Parser                                                                     */
/* -------------------------------------------------------------------------- */

class Parser {
  private pos = 0;

  constructor(private readonly tokens: Token[]) {}

  parseStatements(): Statement[] {
    const statements: Statement[] = [];
    while (!this.atEnd()) {
      if (this.eatSym(';')) continue;
      statements.push(this.parseStatement());
      if (!this.atEnd() && !this.eatSym(';')) {
        throw this.error("expected ';' between statements");
      }
    }
    return statements;
  }

  /* ---------------------------- token helpers --------------------------- */

  private atEnd(): boolean {
    return this.pos >= this.tokens.length;
  }

  private peek(offset = 0): Token | null {
    return this.tokens[this.pos + offset] ?? null;
  }

  private next(): Token {
    const token = this.tokens[this.pos];
    if (!token) throw this.error('unexpected end of statement');
    this.pos += 1;
    return token;
  }

  private wordAt(offset = 0): string | null {
    const token = this.peek(offset);
    return token && token.kind === 'word' ? token.value.toUpperCase() : null;
  }

  private isKw(word: string): boolean {
    return this.wordAt() === word;
  }

  private eatKw(word: string): boolean {
    if (this.isKw(word)) {
      this.pos += 1;
      return true;
    }
    return false;
  }

  private expectKw(word: string): void {
    if (!this.eatKw(word)) throw this.error(`expected ${word}`);
  }

  private isSym(symbol: string): boolean {
    const token = this.peek();
    return token !== null && token.kind === 'symbol' && token.value === symbol;
  }

  private eatSym(symbol: string): boolean {
    if (this.isSym(symbol)) {
      this.pos += 1;
      return true;
    }
    return false;
  }

  private expectSym(symbol: string): void {
    if (!this.eatSym(symbol)) throw this.error(`expected '${symbol}'`);
  }

  private error(message: string): DatacqlError {
    const token = this.peek();
    if (!token) {
      const last = this.tokens[this.tokens.length - 1];
      return new DatacqlError('PARSE_ERROR', `expected ${message}`, last?.line ?? 1, null);
    }
    return new DatacqlError('PARSE_ERROR', `${message} at line ${token.line}, column ${token.column}`, token.line, token.column);
  }

  private parseIdent(what = 'identifier'): string {
    const token = this.peek();
    if (!token) throw this.error(what);
    if (token.kind === 'quoted' || (token.kind === 'word' && !RESERVED.has(token.value.toUpperCase()))) {
      this.pos += 1;
      return token.kind === 'word' ? token.value.toLowerCase() : token.value;
    }
    throw this.error(what);
  }

  private parseIfClause(middle: string): boolean {
    if (!this.isKw('IF')) return false;
    this.pos += 1;
    if (middle) this.expectKw(middle);
    this.expectKw('EXISTS');
    return true;
  }

  /* ----------------------------- statements ----------------------------- */

  private parseStatement(): Statement {
    const word = this.wordAt();
    if (!word) throw this.error('a statement');
    switch (word) {
      case 'SELECT':
        return this.parseSelect();
      case 'INSERT':
        return this.parseInsert();
      case 'UPDATE':
        return this.parseUpdate();
      case 'DELETE':
        return this.parseDelete();
      case 'CREATE':
        return this.parseCreate();
      case 'DROP':
        return this.parseDrop();
      case 'BEGIN':
        this.pos += 1;
        return { kind: 'begin' };
      case 'START': {
        this.pos += 1;
        this.expectKw('TRANSACTION');
        return { kind: 'begin' };
      }
      case 'COMMIT':
        this.pos += 1;
        return { kind: 'commit' };
      case 'ROLLBACK':
        this.pos += 1;
        return { kind: 'rollback' };
      case 'SHOW': {
        this.pos += 1;
        if (this.eatKw('TABLES')) return { kind: 'show_tables' };
        if (this.eatKw('FUNCTIONS')) return { kind: 'show_functions' };
        throw this.error('TABLES or FUNCTIONS after SHOW');
      }
      case 'DESCRIBE': {
        this.pos += 1;
        return { kind: 'describe', table: this.parseIdent('a table name') };
      }
      case 'EXPLAIN': {
        this.pos += 1;
        return { kind: 'explain', statement: this.parseStatement() };
      }
      default:
        throw this.error(`statement keyword, found '${this.peek()?.value ?? ''}'`);
    }
  }

  private parseSelect(): SelectStmt {
    this.expectKw('SELECT');
    const distinct = this.eatKw('DISTINCT');
    const items: SelectItem[] = [];

    do {
      if (this.eatSym('*')) {
        items.push({ kind: 'star', qualifier: null });
        continue;
      }
      const starQualifier = this.peekStarQualifier();
      if (starQualifier !== null) {
        items.push({ kind: 'star', qualifier: starQualifier });
        continue;
      }
      const expr = this.parseExpr();
      let alias: string | null = null;
      if (this.eatKw('AS')) {
        alias = this.parseIdent('an alias');
      } else if (this.peekIsAlias()) {
        alias = this.parseIdent('an alias');
      }
      items.push({ kind: 'expr', expr, alias });
    } while (this.eatSym(','));

    let from: TableRef | null = null;
    const joins: JoinClause[] = [];
    if (this.eatKw('FROM')) {
      from = this.parseTableRef();
      for (;;) {
        const join = this.parseJoin();
        if (!join) break;
        joins.push(join);
      }
    }

    const where = this.eatKw('WHERE') ? this.parseExpr() : null;

    let groupBy: Expr[] = [];
    if (this.eatKw('GROUP')) {
      this.expectKw('BY');
      groupBy = this.parseExprList();
    }

    const having = this.eatKw('HAVING') ? this.parseExpr() : null;

    const orderBy: { expr: Expr; desc: boolean }[] = [];
    if (this.eatKw('ORDER')) {
      this.expectKw('BY');
      do {
        const expr = this.parseExpr();
        const desc = this.eatKw('DESC');
        if (!desc) this.eatKw('ASC');
        orderBy.push({ expr, desc });
      } while (this.eatSym(','));
    }

    let limit: number | null = null;
    let offset: number | null = null;
    if (this.eatKw('LIMIT')) {
      limit = this.parseCount('LIMIT');
      if (this.eatKw('OFFSET')) offset = this.parseCount('OFFSET');
      else if (this.eatSym(',')) {
        offset = limit;
        limit = this.parseCount('LIMIT');
      }
    } else if (this.eatKw('OFFSET')) {
      offset = this.parseCount('OFFSET');
    }

    return { kind: 'select', distinct, items, from, joins, where, groupBy, having, orderBy, limit, offset };
  }

  private peekStarQualifier(): string | null {
    const first = this.peek();
    const second = this.peek(1);
    const third = this.peek(2);
    if (!first || !second || !third) return null;
    if (first.kind !== 'word' && first.kind !== 'quoted') return null;
    if (second.kind !== 'symbol' || second.value !== '.') return null;
    if (third.kind !== 'symbol' || third.value !== '*') return null;
    const name = first.kind === 'word' ? first.value.toLowerCase() : first.value;
    this.pos += 3;
    return name;
  }

  private peekIsAlias(): boolean {
    const token = this.peek();
    if (!token) return false;
    return token.kind === 'quoted' || (token.kind === 'word' && !RESERVED.has(token.value.toUpperCase()));
  }

  private parseCount(clause: string): number {
    const token = this.next();
    if (token.kind !== 'number') {
      throw new DatacqlError('PARSE_ERROR', `expected a number after ${clause} at line ${token.line}, column ${token.column}`, token.line, token.column);
    }
    const value = Number(token.value);
    if (!Number.isInteger(value) || value < 0) {
      throw new DatacqlError('PARSE_ERROR', `${clause} expects a non-negative integer`, token.line, token.column);
    }
    return value;
  }

  private parseTableRef(): TableRef {
    const name = this.parseIdent('a table name');
    let alias = name;
    if (this.eatKw('AS')) alias = this.parseIdent('an alias');
    else if (this.peekIsAlias()) alias = this.parseIdent('an alias');
    return { name, alias };
  }

  private parseJoin(): JoinClause | null {
    let join: JoinClause['join'] | null = null;
    if (this.eatKw('JOIN')) join = 'inner';
    else if (this.eatKw('INNER')) {
      this.expectKw('JOIN');
      join = 'inner';
    } else if (this.eatKw('LEFT')) {
      this.eatKw('OUTER');
      this.expectKw('JOIN');
      join = 'left';
    } else if (this.eatKw('RIGHT')) {
      this.eatKw('OUTER');
      this.expectKw('JOIN');
      join = 'right';
    } else if (this.eatKw('CROSS')) {
      this.expectKw('JOIN');
      join = 'cross';
    } else if (this.eatKw('FULL')) {
      this.eatKw('OUTER');
      this.expectKw('JOIN');
      throw this.error('FULL OUTER JOIN is not supported by the local engine');
    }

    if (!join) return null;
    const table = this.parseTableRef();
    let on: Expr | null = null;
    if (join !== 'cross') {
      this.expectKw('ON');
      on = this.parseExpr();
    }
    return { join, table, on };
  }

  private parseInsert(): Statement {
    this.expectKw('INSERT');
    this.expectKw('INTO');
    const table = this.parseIdent('a table name');
    let columns: string[] | null = null;
    if (this.eatSym('(')) {
      const names: string[] = [];
      do {
        names.push(this.parseIdent('a column name'));
      } while (this.eatSym(','));
      this.expectSym(')');
      columns = names;
    }
    this.expectKw('VALUES');
    const rows: Expr[][] = [];
    do {
      this.expectSym('(');
      const values: Expr[] = [];
      do {
        values.push(this.parseExpr());
      } while (this.eatSym(','));
      this.expectSym(')');
      rows.push(values);
    } while (this.eatSym(','));
    return { kind: 'insert', table, columns, rows };
  }

  private parseUpdate(): Statement {
    this.expectKw('UPDATE');
    const table = this.parseIdent('a table name');
    this.expectKw('SET');
    const assignments: { column: string; expr: Expr }[] = [];
    do {
      const column = this.parseIdent('a column name');
      this.expectSym('=');
      assignments.push({ column, expr: this.parseExpr() });
    } while (this.eatSym(','));
    const where = this.eatKw('WHERE') ? this.parseExpr() : null;
    return { kind: 'update', table, assignments, where };
  }

  private parseDelete(): Statement {
    this.expectKw('DELETE');
    this.expectKw('FROM');
    const table = this.parseIdent('a table name');
    const where = this.eatKw('WHERE') ? this.parseExpr() : null;
    return { kind: 'delete', table, where };
  }

  private parseCreate(): Statement {
    this.expectKw('CREATE');
    const unique = this.eatKw('UNIQUE');

    if (this.eatKw('TABLE')) {
      if (unique) throw this.error('UNIQUE is not valid before TABLE');
      const ifNotExists = this.parseIfClause('NOT');
      const name = this.parseIdent('a table name');
      this.expectSym('(');
      const columns: ColumnSpec[] = [];
      do {
        columns.push(this.parseColumnSpec());
      } while (this.eatSym(','));
      this.expectSym(')');
      return { kind: 'create_table', name, columns, ifNotExists };
    }

    if (this.eatKw('INDEX')) {
      const name = this.parseIdent('an index name');
      this.expectKw('ON');
      const table = this.parseIdent('a table name');
      this.expectSym('(');
      const column = this.parseIdent('a column name');
      this.expectSym(')');
      return { kind: 'create_index', name, table, column, unique };
    }

    throw this.error('TABLE or INDEX after CREATE');
  }

  private parseColumnSpec(): ColumnSpec {
    const name = this.parseIdent('a column name');
    const typeToken = this.next();
    if (typeToken.kind !== 'word') {
      throw new DatacqlError('PARSE_ERROR', `expected a type for column '${name}'`, typeToken.line, typeToken.column);
    }
    const dataType = normalizeType(typeToken.value);
    if (!dataType) {
      throw new DatacqlError('PARSE_ERROR', `unknown column type '${typeToken.value}'`, typeToken.line, typeToken.column);
    }
    let primaryKey = false;
    let unique = false;
    let nullable = true;
    let defaultValue: Expr | null = null;
    for (;;) {
      if (this.eatKw('PRIMARY')) {
        this.expectKw('KEY');
        primaryKey = true;
        unique = true;
        nullable = false;
      } else if (this.eatKw('NOT')) {
        this.expectKw('NULL');
        nullable = false;
      } else if (this.eatKw('NULL')) {
        nullable = true;
      } else if (this.eatKw('UNIQUE')) {
        unique = true;
      } else if (this.eatKw('DEFAULT')) {
        defaultValue = this.parseExpr();
      } else {
        break;
      }
    }
    return { name, dataType, nullable, primaryKey, unique, defaultValue };
  }

  private parseDrop(): Statement {
    this.expectKw('DROP');
    if (this.eatKw('TABLE')) {
      const ifExists = this.parseIfClause('');
      return { kind: 'drop_table', name: this.parseIdent('a table name'), ifExists };
    }
    if (this.eatKw('INDEX')) {
      const ifExists = this.parseIfClause('');
      return { kind: 'drop_index', name: this.parseIdent('an index name'), ifExists };
    }
    throw this.error('TABLE or INDEX after DROP');
  }

  /* ---------------------------- expressions ----------------------------- */

  private parseExprList(): Expr[] {
    const list: Expr[] = [];
    do {
      list.push(this.parseExpr());
    } while (this.eatSym(','));
    return list;
  }

  private parseExpr(): Expr {
    return this.parseOr();
  }

  private parseOr(): Expr {
    let left = this.parseAnd();
    while (this.eatKw('OR')) {
      left = { kind: 'binary', op: 'OR', left, right: this.parseAnd() };
    }
    return left;
  }

  private parseAnd(): Expr {
    let left = this.parseNot();
    while (this.eatKw('AND')) {
      left = { kind: 'binary', op: 'AND', left, right: this.parseNot() };
    }
    return left;
  }

  private parseNot(): Expr {
    if (this.eatKw('NOT')) {
      return { kind: 'unary', op: 'NOT', expr: this.parseNot() };
    }
    return this.parseComparison();
  }

  private parseComparison(): Expr {
    let left = this.parseAdditive();
    for (;;) {
      if (this.eatKw('IS')) {
        const negated = this.eatKw('NOT');
        this.expectKw('NULL');
        left = { kind: 'isnull', expr: left, negated };
        continue;
      }

      const notBefore = this.isKw('NOT')
        && (this.wordAt(1) === 'IN' || this.wordAt(1) === 'LIKE' || this.wordAt(1) === 'BETWEEN');
      const negated = notBefore ? this.eatKw('NOT') : false;

      if (this.eatKw('IN')) {
        this.expectSym('(');
        const list = this.parseExprList();
        this.expectSym(')');
        left = { kind: 'in', expr: left, list, negated };
        continue;
      }
      if (this.eatKw('LIKE')) {
        left = { kind: 'like', expr: left, pattern: this.parseAdditive(), negated };
        continue;
      }
      if (this.eatKw('BETWEEN')) {
        const low = this.parseAdditive();
        this.expectKw('AND');
        const high = this.parseAdditive();
        left = { kind: 'between', expr: left, low, high, negated };
        continue;
      }
      if (negated) throw this.error('IN, LIKE or BETWEEN after NOT');

      const token = this.peek();
      if (token && token.kind === 'symbol' && ['=', '<>', '!=', '<', '<=', '>', '>='].includes(token.value)) {
        this.pos += 1;
        left = { kind: 'binary', op: token.value, left, right: this.parseAdditive() };
        continue;
      }
      return left;
    }
  }

  private parseAdditive(): Expr {
    let left = this.parseMultiplicative();
    for (;;) {
      const token = this.peek();
      if (token && token.kind === 'symbol' && (token.value === '+' || token.value === '-' || token.value === '||')) {
        this.pos += 1;
        left = { kind: 'binary', op: token.value, left, right: this.parseMultiplicative() };
        continue;
      }
      return left;
    }
  }

  private parseMultiplicative(): Expr {
    let left = this.parseUnary();
    for (;;) {
      const token = this.peek();
      if (token && token.kind === 'symbol' && (token.value === '*' || token.value === '/' || token.value === '%')) {
        this.pos += 1;
        left = { kind: 'binary', op: token.value, left, right: this.parseUnary() };
        continue;
      }
      return left;
    }
  }

  private parseUnary(): Expr {
    if (this.eatSym('-')) return { kind: 'unary', op: '-', expr: this.parseUnary() };
    if (this.eatSym('+')) return this.parseUnary();
    return this.parsePrimary();
  }

  private parsePrimary(): Expr {
    const token = this.peek();
    if (!token) throw this.error('an expression');

    if (token.kind === 'number') {
      this.pos += 1;
      return { kind: 'lit', value: Number(token.value) };
    }
    if (token.kind === 'string') {
      this.pos += 1;
      return { kind: 'lit', value: token.value };
    }
    if (token.kind === 'symbol' && token.value === '(') {
      this.pos += 1;
      const inner = this.parseExpr();
      this.expectSym(')');
      return inner;
    }
    if (token.kind === 'word') {
      const upper = token.value.toUpperCase();
      if (upper === 'NULL') {
        this.pos += 1;
        return { kind: 'lit', value: null };
      }
      if (upper === 'TRUE' || upper === 'FALSE') {
        this.pos += 1;
        return { kind: 'lit', value: upper === 'TRUE' };
      }
      if (upper === 'CASE') return this.parseCase();
      if (upper === 'CAST') return this.parseCast();
    }

    if (token.kind === 'word' || token.kind === 'quoted') {
      const first = token.kind === 'word' ? token.value.toLowerCase() : token.value;
      const next = this.peek(1);
      if (next && next.kind === 'symbol' && next.value === '(') {
        this.pos += 2;
        const distinct = this.eatKw('DISTINCT');
        let star = false;
        const args: Expr[] = [];
        if (this.eatSym('*')) {
          star = true;
        } else if (!this.isSym(')')) {
          do {
            args.push(this.parseExpr());
          } while (this.eatSym(','));
        }
        this.expectSym(')');
        return { kind: 'call', name: first.toUpperCase(), args, star, distinct };
      }
      const after = this.peek(1);
      if (after && after.kind === 'symbol' && after.value === '.') {
        this.pos += 2;
        const columnToken = this.next();
        if (columnToken.kind !== 'word' && columnToken.kind !== 'quoted') {
          throw new DatacqlError('PARSE_ERROR', `expected a column name after '${first}.'`, columnToken.line, columnToken.column);
        }
        const name = columnToken.kind === 'word' ? columnToken.value.toLowerCase() : columnToken.value;
        return { kind: 'col', qualifier: first, name };
      }
      this.pos += 1;
      return { kind: 'col', qualifier: null, name: first };
    }

    throw this.error(`an expression, found '${token.value}'`);
  }

  private parseCase(): Expr {
    this.expectKw('CASE');
    const operand = this.isKw('WHEN') ? null : this.parseExpr();
    const whens: { when: Expr; then: Expr }[] = [];
    while (this.eatKw('WHEN')) {
      const when = this.parseExpr();
      this.expectKw('THEN');
      whens.push({ when, then: this.parseExpr() });
    }
    const elseExpr = this.eatKw('ELSE') ? this.parseExpr() : null;
    this.expectKw('END');
    return { kind: 'case', operand, whens, else: elseExpr };
  }

  private parseCast(): Expr {
    this.expectKw('CAST');
    this.expectSym('(');
    const expr = this.parseExpr();
    this.expectKw('AS');
    const typeToken = this.next();
    if (typeToken.kind !== 'word') {
      throw new DatacqlError('PARSE_ERROR', 'expected a type inside CAST', typeToken.line, typeToken.column);
    }
    const dataType = normalizeType(typeToken.value) ?? 'TEXT';
    this.expectSym(')');
    return { kind: 'cast', expr, dataType };
  }
}

function normalizeType(raw: string): string | null {
  switch (raw.toUpperCase()) {
    case 'INT':
    case 'INTEGER':
      return 'INTEGER';
    case 'REAL':
    case 'FLOAT':
    case 'DOUBLE':
    case 'NUMERIC':
      return 'FLOAT';
    case 'TEXT':
    case 'STRING':
    case 'VARCHAR':
      return 'TEXT';
    case 'BOOL':
    case 'BOOLEAN':
      return 'BOOLEAN';
    case 'TIMESTAMP':
    case 'DATETIME':
      return 'TIMESTAMP';
    default:
      return null;
  }
}

/* -------------------------------------------------------------------------- */
/* Values and expression evaluation                                            */
/* -------------------------------------------------------------------------- */

interface Scope {
  cells: { alias: string; name: string; value: CellValue }[];
}

interface EvalContext {
  scope: Scope | null;
  group: Scope[] | null;
}

function toNumber(value: CellValue): number | null {
  if (typeof value === 'number') return value;
  if (typeof value === 'boolean') return value ? 1 : 0;
  if (typeof value === 'string' && value.trim() !== '') {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function toText(value: CellValue): string {
  if (value === null) return '';
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  if (typeof value === 'number') return Number.isInteger(value) ? String(value) : String(Number(value.toFixed(6)));
  return value;
}

function toBool(value: CellValue): boolean | null {
  if (value === null) return null;
  if (typeof value === 'boolean') return value;
  if (typeof value === 'number') return value !== 0;
  const lower = value.trim().toLowerCase();
  if (lower === 'true' || lower === '1') return true;
  if (lower === 'false' || lower === '0') return false;
  return null;
}

function compareValues(left: CellValue, right: CellValue): number {
  if (left === null && right === null) return 0;
  if (left === null) return -1; // NULLs sort first, matching crates/datacian/src/types.rs
  if (right === null) return 1;

  const leftNum = typeof left === 'number' ? left : typeof left === 'boolean' ? (left ? 1 : 0) : null;
  const rightNum = typeof right === 'number' ? right : typeof right === 'boolean' ? (right ? 1 : 0) : null;
  if (leftNum !== null && rightNum !== null) return leftNum - rightNum;

  if (typeof left === 'string' && typeof right === 'string') {
    return left < right ? -1 : left > right ? 1 : 0;
  }
  const leftText = toText(left);
  const rightText = toText(right);
  return leftText < rightText ? -1 : leftText > rightText ? 1 : 0;
}

function valuesEqual(left: CellValue, right: CellValue): boolean {
  if (left === null || right === null) return false;
  return compareValues(left, right) === 0;
}

function inferType(value: CellValue): string {
  if (value === null) return 'NULL';
  if (typeof value === 'number') return Number.isInteger(value) ? 'INTEGER' : 'FLOAT';
  if (typeof value === 'boolean') return 'BOOLEAN';
  return 'TEXT';
}

function coerceToType(value: CellValue, dataType: string): CellValue {
  if (value === null) return null;
  switch (dataType) {
    case 'INTEGER': {
      const n = toNumber(value);
      if (n === null) throw new DatacqlError('SEMANTIC_ERROR', `cannot convert '${toText(value)}' to INTEGER`);
      return Math.trunc(n);
    }
    case 'FLOAT': {
      const n = toNumber(value);
      if (n === null) throw new DatacqlError('SEMANTIC_ERROR', `cannot convert '${toText(value)}' to FLOAT`);
      return n;
    }
    case 'BOOLEAN': {
      const b = toBool(value);
      if (b === null) throw new DatacqlError('SEMANTIC_ERROR', `cannot convert '${toText(value)}' to BOOLEAN`);
      return b;
    }
    case 'TIMESTAMP':
      return toText(value);
    default:
      return toText(value);
  }
}

const AGGREGATES = new Set(['COUNT', 'SUM', 'AVG', 'MIN', 'MAX', 'GROUP_CONCAT', 'STDDEV']);

function containsAggregate(expr: Expr): boolean {
  switch (expr.kind) {
    case 'lit':
    case 'col':
      return false;
    case 'unary':
      return containsAggregate(expr.expr);
    case 'binary':
      return containsAggregate(expr.left) || containsAggregate(expr.right);
    case 'call':
      return AGGREGATES.has(expr.name) || expr.args.some(containsAggregate);
    case 'case':
      return (expr.operand !== null && containsAggregate(expr.operand))
        || expr.whens.some((w) => containsAggregate(w.when) || containsAggregate(w.then))
        || (expr.else !== null && containsAggregate(expr.else));
    case 'cast':
      return containsAggregate(expr.expr);
    case 'isnull':
      return containsAggregate(expr.expr);
    case 'in':
      return containsAggregate(expr.expr) || expr.list.some(containsAggregate);
    case 'between':
      return containsAggregate(expr.expr) || containsAggregate(expr.low) || containsAggregate(expr.high);
    case 'like':
      return containsAggregate(expr.expr) || containsAggregate(expr.pattern);
  }
}

function formatExpr(expr: Expr): string {
  switch (expr.kind) {
    case 'lit':
      return typeof expr.value === 'string' ? `'${expr.value}'` : String(expr.value);
    case 'col':
      return expr.qualifier ? `${expr.qualifier}.${expr.name}` : expr.name;
    case 'unary':
      return expr.op === 'NOT' ? `NOT ${formatExpr(expr.expr)}` : `-${formatExpr(expr.expr)}`;
    case 'binary':
      return `${formatExpr(expr.left)} ${expr.op} ${formatExpr(expr.right)}`;
    case 'call':
      return `${expr.name}(${expr.distinct ? 'DISTINCT ' : ''}${expr.star ? '*' : expr.args.map(formatExpr).join(', ')})`;
    case 'case':
      return 'CASE';
    case 'cast':
      return `CAST(${formatExpr(expr.expr)} AS ${expr.dataType})`;
    case 'isnull':
      return `${formatExpr(expr.expr)} IS${expr.negated ? ' NOT' : ''} NULL`;
    case 'in':
      return `${formatExpr(expr.expr)}${expr.negated ? ' NOT' : ''} IN (...)`;
    case 'between':
      return `${formatExpr(expr.expr)}${expr.negated ? ' NOT' : ''} BETWEEN ... AND ...`;
    case 'like':
      return `${formatExpr(expr.expr)}${expr.negated ? ' NOT' : ''} LIKE ...`;
  }
}

function likeRegex(pattern: string): RegExp {
  let out = '^';
  for (const ch of pattern) {
    if (ch === '%') out += '.*';
    else if (ch === '_') out += '.';
    else out += ch.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  }
  return new RegExp(out + '$', 'is');
}

function padTimestampPart(value: number): string {
  return String(value).padStart(2, '0');
}

function formatTimestamp(date: Date): string {
  return `${date.getUTCFullYear()}-${padTimestampPart(date.getUTCMonth() + 1)}-${padTimestampPart(date.getUTCDate())} `
    + `${padTimestampPart(date.getUTCHours())}:${padTimestampPart(date.getUTCMinutes())}:${padTimestampPart(date.getUTCSeconds())}`;
}

const TIMESTAMP_RE = /^(\d{4})-(\d{2})-(\d{2})(?:[ T](\d{2}):(\d{2})(?::(\d{2}))?)?/;

interface TimestampParts {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  second: number;
}

function parseTimestamp(value: CellValue): TimestampParts | null {
  if (typeof value !== 'string') return null;
  const match = TIMESTAMP_RE.exec(value);
  if (!match) return null;
  return {
    year: Number(match[1]),
    month: Number(match[2]),
    day: Number(match[3]),
    hour: Number(match[4] ?? '0'),
    minute: Number(match[5] ?? '0'),
    second: Number(match[6] ?? '0'),
  };
}

function requireArgs(name: string, args: CellValue[], min: number, max: number): void {
  if (args.length < min || args.length > max) {
    throw new DatacqlError('SEMANTIC_ERROR', `${name} expects ${min === max ? min : `${min} to ${max}`} arguments, got ${args.length}`);
  }
}

function requireNumber(name: string, value: CellValue): number {
  const n = toNumber(value);
  if (n === null) {
    throw new DatacqlError('SEMANTIC_ERROR', `${name} expects a number, got ${value === null ? 'NULL' : `'${toText(value)}'`}`);
  }
  return n;
}

function callScalar(name: string, args: CellValue[]): CellValue {
  switch (name) {
    case 'ABS':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : Math.abs(requireNumber(name, args[0]));
    case 'ROUND': {
      requireArgs(name, args, 1, 2);
      if (args[0] === null) return null;
      const digits = args.length === 2 && args[1] !== null ? Math.trunc(requireNumber(name, args[1])) : 0;
      const factor = 10 ** digits;
      return Math.round(requireNumber(name, args[0]) * factor) / factor;
    }
    case 'FLOOR':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : Math.floor(requireNumber(name, args[0]));
    case 'CEIL':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : Math.ceil(requireNumber(name, args[0]));
    case 'SQRT': {
      requireArgs(name, args, 1, 1);
      if (args[0] === null) return null;
      const n = requireNumber(name, args[0]);
      if (n < 0) throw new DatacqlError('SEMANTIC_ERROR', 'SQRT expects a non-negative number');
      return Math.sqrt(n);
    }
    case 'POWER':
      requireArgs(name, args, 2, 2);
      if (args[0] === null || args[1] === null) return null;
      return requireNumber(name, args[0]) ** requireNumber(name, args[1]);
    case 'MOD':
      requireArgs(name, args, 2, 2);
      if (args[0] === null || args[1] === null) return null;
      if (requireNumber(name, args[1]) === 0) throw new DatacqlError('SEMANTIC_ERROR', 'MOD by zero');
      return requireNumber(name, args[0]) % requireNumber(name, args[1]);
    case 'SIGN':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : Math.sign(requireNumber(name, args[0]));
    case 'LENGTH':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : [...toText(args[0])].length;
    case 'LOWER':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : toText(args[0]).toLowerCase();
    case 'UPPER':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : toText(args[0]).toUpperCase();
    case 'TRIM':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : toText(args[0]).trim();
    case 'LTRIM':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : toText(args[0]).replace(/^\s+/, '');
    case 'RTRIM':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : toText(args[0]).replace(/\s+$/, '');
    case 'SUBSTR': {
      requireArgs(name, args, 2, 3);
      if (args[0] === null || args[1] === null) return null;
      const chars = [...toText(args[0])];
      const start = Math.trunc(requireNumber(name, args[1]));
      const begin = Math.max(0, start > 0 ? start - 1 : chars.length + start);
      if (args.length === 3 && args[2] !== null) {
        const length = Math.max(0, Math.trunc(requireNumber(name, args[2])));
        return chars.slice(begin, begin + length).join('');
      }
      return chars.slice(begin).join('');
    }
    case 'REPLACE':
      requireArgs(name, args, 3, 3);
      if (args[0] === null || args[1] === null || args[2] === null) return null;
      return toText(args[0]).split(toText(args[1])).join(toText(args[2]));
    case 'INSTR':
      requireArgs(name, args, 2, 2);
      if (args[0] === null || args[1] === null) return null;
      return toText(args[0]).indexOf(toText(args[1])) + 1;
    case 'CONCAT':
      return args.some((value) => value === null) ? null : args.map(toText).join('');
    case 'CONCAT_WS':
      requireArgs(name, args, 1, Number.MAX_SAFE_INTEGER);
      return args[0] === null ? null : args.slice(1).filter((v) => v !== null).map(toText).join(toText(args[0]));
    case 'LEFT': {
      requireArgs(name, args, 2, 2);
      if (args[0] === null || args[1] === null) return null;
      return [...toText(args[0])].slice(0, Math.max(0, Math.trunc(requireNumber(name, args[1])))).join('');
    }
    case 'RIGHT': {
      requireArgs(name, args, 2, 2);
      if (args[0] === null || args[1] === null) return null;
      const chars = [...toText(args[0])];
      const count = Math.max(0, Math.trunc(requireNumber(name, args[1])));
      return count === 0 ? '' : chars.slice(-count).join('');
    }
    case 'REVERSE':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : [...toText(args[0])].reverse().join('');
    case 'LPAD':
    case 'RPAD': {
      requireArgs(name, args, 3, 3);
      if (args[0] === null || args[1] === null || args[2] === null) return null;
      const chars = [...toText(args[0])];
      const width = Math.trunc(requireNumber(name, args[1]));
      const pad = [...toText(args[2])];
      if (pad.length === 0 || chars.length >= width) return chars.slice(0, Math.max(0, width)).join('');
      const missing = width - chars.length;
      const filler: string[] = [];
      while (filler.length < missing) filler.push(...pad);
      const padded = filler.slice(0, missing);
      return name === 'LPAD' ? [...padded, ...chars].join('') : [...chars, ...padded].join('');
    }
    case 'COALESCE':
      return args.find((value) => value !== null) ?? null;
    case 'IFNULL':
      requireArgs(name, args, 2, 2);
      return args[0] ?? args[1];
    case 'NULLIF':
      requireArgs(name, args, 2, 2);
      return valuesEqual(args[0], args[1]) ? null : args[0];
    case 'GREATEST': {
      if (args.length === 0) throw new DatacqlError('SEMANTIC_ERROR', 'GREATEST expects at least one argument');
      const present = args.filter((value): value is Exclude<CellValue, null> => value !== null);
      if (present.length === 0) return null;
      return present.reduce((best, value) => (compareValues(value, best) > 0 ? value : best));
    }
    case 'LEAST': {
      if (args.length === 0) throw new DatacqlError('SEMANTIC_ERROR', 'LEAST expects at least one argument');
      const present = args.filter((value): value is Exclude<CellValue, null> => value !== null);
      if (present.length === 0) return null;
      return present.reduce((best, value) => (compareValues(value, best) < 0 ? value : best));
    }
    case 'NOW':
    case 'CURRENT_TIMESTAMP':
      requireArgs(name, args, 0, 0);
      return formatTimestamp(new Date());
    case 'TODAY':
      requireArgs(name, args, 0, 0);
      return `${formatTimestamp(new Date()).slice(0, 10)} 00:00:00`;
    case 'DATE': {
      requireArgs(name, args, 1, 1);
      const parts = parseTimestamp(args[0]);
      return parts ? `${parts.year}-${padTimestampPart(parts.month)}-${padTimestampPart(parts.day)}` : null;
    }
    case 'YEAR':
    case 'MONTH':
    case 'DAY':
    case 'HOUR':
    case 'MINUTE':
    case 'SECOND': {
      requireArgs(name, args, 1, 1);
      const parts = parseTimestamp(args[0]);
      if (!parts) return null;
      switch (name) {
        case 'YEAR':
          return parts.year;
        case 'MONTH':
          return parts.month;
        case 'DAY':
          return parts.day;
        case 'HOUR':
          return parts.hour;
        case 'MINUTE':
          return parts.minute;
        default:
          return parts.second;
      }
    }
    case 'DATE_TRUNC': {
      requireArgs(name, args, 2, 2);
      if (args[1] === null) return null;
      const parts = parseTimestamp(args[1]);
      if (!parts) return null;
      const unit = toText(args[0]).toLowerCase();
      if (unit === 'year') return `${parts.year}-01-01 00:00:00`;
      if (unit === 'month') return `${parts.year}-${padTimestampPart(parts.month)}-01 00:00:00`;
      if (unit === 'day') return `${parts.year}-${padTimestampPart(parts.month)}-${padTimestampPart(parts.day)} 00:00:00`;
      if (unit === 'hour') {
        return `${parts.year}-${padTimestampPart(parts.month)}-${padTimestampPart(parts.day)} `
          + `${padTimestampPart(parts.hour)}:00:00`;
      }
      throw new DatacqlError('SEMANTIC_ERROR', `DATE_TRUNC expects hour, day, month or year, got '${unit}'`);
    }
    case 'TO_TEXT':
      requireArgs(name, args, 1, 1);
      return args[0] === null ? null : toText(args[0]);
    case 'TO_INT': {
      requireArgs(name, args, 1, 1);
      if (args[0] === null) return null;
      const n = toNumber(args[0]);
      if (n === null) throw new DatacqlError('SEMANTIC_ERROR', `cannot convert '${toText(args[0])}' to an integer`);
      return Math.trunc(n);
    }
    case 'TO_FLOAT': {
      requireArgs(name, args, 1, 1);
      if (args[0] === null) return null;
      const n = toNumber(args[0]);
      if (n === null) throw new DatacqlError('SEMANTIC_ERROR', `cannot convert '${toText(args[0])}' to a float`);
      return n;
    }
    case 'TYPEOF':
      requireArgs(name, args, 1, 1);
      return inferType(args[0]);
    default:
      throw new DatacqlError('SEMANTIC_ERROR', `unknown function '${name}'`);
  }
}

function evalExpr(expr: Expr, ctx: EvalContext): CellValue {
  switch (expr.kind) {
    case 'lit':
      return expr.value;

    case 'col': {
      const scope = ctx.scope;
      if (!scope) throw new DatacqlError('SEMANTIC_ERROR', `column '${expr.name}' used outside a row context`);
      const wantName = expr.name.toLowerCase();
      if (expr.qualifier) {
        const wantAlias = expr.qualifier.toLowerCase();
        const cell = scope.cells.find((c) => c.alias.toLowerCase() === wantAlias && c.name.toLowerCase() === wantName);
        if (!cell) throw new DatacqlError('SEMANTIC_ERROR', `unknown column '${expr.qualifier}.${expr.name}'`);
        return cell.value;
      }
      const matches = scope.cells.filter((c) => c.name.toLowerCase() === wantName);
      if (matches.length === 0) throw new DatacqlError('SEMANTIC_ERROR', `unknown column '${expr.name}'`);
      if (matches.length > 1) throw new DatacqlError('SEMANTIC_ERROR', `ambiguous column '${expr.name}'`);
      return matches[0].value;
    }

    case 'unary': {
      const inner = evalExpr(expr.expr, ctx);
      if (expr.op === 'NOT') {
        const b = toBool(inner);
        return b === null ? null : !b;
      }
      if (inner === null) return null;
      return -requireNumber('negation', inner);
    }

    case 'binary': {
      if (expr.op === 'AND') {
        const left = toBool(evalExpr(expr.left, ctx));
        if (left === false) return false;
        const right = toBool(evalExpr(expr.right, ctx));
        if (right === false) return false;
        return left === null || right === null ? null : true;
      }
      if (expr.op === 'OR') {
        const left = toBool(evalExpr(expr.left, ctx));
        if (left === true) return true;
        const right = toBool(evalExpr(expr.right, ctx));
        if (right === true) return true;
        return left === null || right === null ? null : false;
      }
      const left = evalExpr(expr.left, ctx);
      const right = evalExpr(expr.right, ctx);
      if (expr.op === '||') {
        return left === null || right === null ? null : toText(left) + toText(right);
      }
      if (['=', '<>', '!=', '<', '<=', '>', '>='].includes(expr.op)) {
        if (left === null || right === null) return null;
        switch (expr.op) {
          case '=':
            return valuesEqual(left, right);
          case '<>':
          case '!=':
            return !valuesEqual(left, right);
          case '<':
            return compareValues(left, right) < 0;
          case '<=':
            return compareValues(left, right) <= 0;
          case '>':
            return compareValues(left, right) > 0;
          default:
            return compareValues(left, right) >= 0;
        }
      }
      if (left === null || right === null) return null;
      const a = requireNumber(expr.op, left);
      const b = requireNumber(expr.op, right);
      switch (expr.op) {
        case '+':
          return a + b;
        case '-':
          return a - b;
        case '*':
          return a * b;
        case '/':
          if (b === 0) throw new DatacqlError('SEMANTIC_ERROR', 'division by zero');
          return a / b;
        default:
          if (b === 0) throw new DatacqlError('SEMANTIC_ERROR', 'modulo by zero');
          return a % b;
      }
    }

    case 'call': {
      if (AGGREGATES.has(expr.name)) {
        const group = ctx.group;
        if (!group) throw new DatacqlError('SEMANTIC_ERROR', `aggregate ${expr.name} used outside an aggregate query`);
        return evalAggregate(expr, group);
      }
      const args = expr.args.map((arg) => evalExpr(arg, ctx));
      return callScalar(expr.name, args);
    }

    case 'case': {
      if (expr.operand) {
        const operand = evalExpr(expr.operand, ctx);
        for (const branch of expr.whens) {
          const candidate = evalExpr(branch.when, ctx);
          if (operand !== null && candidate !== null && valuesEqual(operand, candidate)) {
            return evalExpr(branch.then, ctx);
          }
        }
      } else {
        for (const branch of expr.whens) {
          if (toBool(evalExpr(branch.when, ctx)) === true) return evalExpr(branch.then, ctx);
        }
      }
      return expr.else ? evalExpr(expr.else, ctx) : null;
    }

    case 'cast':
      return coerceToType(evalExpr(expr.expr, ctx), expr.dataType);

    case 'isnull': {
      const value = evalExpr(expr.expr, ctx);
      return expr.negated ? value !== null : value === null;
    }

    case 'in': {
      const value = evalExpr(expr.expr, ctx);
      if (value === null) return null;
      let found = false;
      let sawNull = false;
      for (const item of expr.list) {
        const candidate = evalExpr(item, ctx);
        if (candidate === null) sawNull = true;
        else if (valuesEqual(value, candidate)) {
          found = true;
          break;
        }
      }
      if (found) return expr.negated ? false : true;
      if (sawNull) return null;
      return expr.negated ? true : false;
    }

    case 'between': {
      const value = evalExpr(expr.expr, ctx);
      const low = evalExpr(expr.low, ctx);
      const high = evalExpr(expr.high, ctx);
      if (value === null || low === null || high === null) return null;
      const inside = compareValues(value, low) >= 0 && compareValues(value, high) <= 0;
      return expr.negated ? !inside : inside;
    }

    case 'like': {
      const value = evalExpr(expr.expr, ctx);
      const pattern = evalExpr(expr.pattern, ctx);
      if (value === null || pattern === null) return null;
      const matched = likeRegex(toText(pattern)).test(toText(value));
      return expr.negated ? !matched : matched;
    }
  }
}

function evalAggregate(call: Extract<Expr, { kind: 'call' }>, group: Scope[]): CellValue {
  if (call.name === 'COUNT') {
    if (call.star) return group.length;
    requireArgs('COUNT', call.args, 1, 1);
    if (call.args.length !== 1) throw new DatacqlError('SEMANTIC_ERROR', 'COUNT expects one argument');
    const values = group.map((scope) => evalExpr(call.args[0], { scope, group: null }));
    const filtered = values.filter((value) => value !== null);
    return call.distinct ? new Set(filtered.map((v) => `${typeof v}:${toText(v)}`)).size : filtered.length;
  }

  const argExpr = call.args[0];
  if (!argExpr) throw new DatacqlError('SEMANTIC_ERROR', `${call.name} expects at least one argument`);
  let values = group.map((scope) => evalExpr(argExpr, { scope, group: null })).filter((v): v is Exclude<CellValue, null> => v !== null);
  if (call.distinct) {
    const seen = new Set<string>();
    values = values.filter((value) => {
      const key = `${typeof value}:${toText(value)}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  }

  switch (call.name) {
    case 'SUM': {
      const numbers = values.map((value) => requireNumber('SUM', value));
      return numbers.length === 0 ? null : numbers.reduce((a, b) => a + b, 0);
    }
    case 'AVG': {
      const numbers = values.map((value) => requireNumber('AVG', value));
      return numbers.length === 0 ? null : numbers.reduce((a, b) => a + b, 0) / numbers.length;
    }
    case 'MIN': {
      if (values.length === 0) return null;
      return values.reduce((best, value) => (compareValues(value, best) < 0 ? value : best));
    }
    case 'MAX': {
      if (values.length === 0) return null;
      return values.reduce((best, value) => (compareValues(value, best) > 0 ? value : best));
    }
    case 'GROUP_CONCAT': {
      if (values.length === 0) return null;
      const separator = call.args.length > 1 ? toText(evalExpr(call.args[1], { scope: group[0] ?? { cells: [] }, group: null })) : ',';
      return values.map(toText).join(separator);
    }
    case 'STDDEV': {
      const numbers = values.map((value) => requireNumber('STDDEV', value));
      if (numbers.length === 0) return null;
      const mean = numbers.reduce((a, b) => a + b, 0) / numbers.length;
      const variance = numbers.reduce((sum, n) => sum + (n - mean) ** 2, 0) / numbers.length;
      return Math.sqrt(variance);
    }
    default:
      throw new DatacqlError('SEMANTIC_ERROR', `unknown aggregate '${call.name}'`);
  }
}

/* -------------------------------------------------------------------------- */
/* Catalogue                                                                  */
/* -------------------------------------------------------------------------- */

interface ColumnState {
  name: string;
  dataType: string;
  nullable: boolean;
  primaryKey: boolean;
  unique: boolean;
  defaultValue: CellValue;
}

interface IndexState {
  name: string;
  column: string;
  unique: boolean;
}

interface TableState {
  name: string;
  columns: ColumnState[];
  rows: CellValue[][];
  indexes: IndexState[];
}

function cloneTables(tables: TableState[]): TableState[] {
  return tables.map((table) => ({
    name: table.name,
    columns: table.columns.map((column) => ({ ...column })),
    rows: table.rows.map((row) => [...row]),
    indexes: table.indexes.map((index) => ({ ...index })),
  }));
}

function columnIndex(table: TableState, columnName: string): number {
  const wanted = columnName.toLowerCase();
  const index = table.columns.findIndex((column) => column.name.toLowerCase() === wanted);
  if (index < 0) {
    throw new DatacqlError('SEMANTIC_ERROR', `table '${table.name}' has no column '${columnName}'`);
  }
  return index;
}

/* -------------------------------------------------------------------------- */
/* Engine                                                                     */
/* -------------------------------------------------------------------------- */

interface EngineState {
  status: string;
  version: string;
  runtime: string;
}

const VERSION = '0.1.0';

const SCALAR_CATALOG: [string, string, string][] = [
  ['ABS', 'ABS(x)', 'Absolute value of a number'],
  ['ROUND', 'ROUND(x[, digits])', 'Rounds a number to the given decimal places'],
  ['FLOOR', 'FLOOR(x)', 'Largest integer less than or equal to x'],
  ['CEIL', 'CEIL(x)', 'Smallest integer greater than or equal to x'],
  ['SQRT', 'SQRT(x)', 'Square root of a non-negative number'],
  ['POWER', 'POWER(base, exponent)', 'Raises base to the given exponent'],
  ['MOD', 'MOD(a, b)', 'Remainder of a divided by b'],
  ['SIGN', 'SIGN(x)', 'Returns -1, 0 or 1 according to the sign of x'],
  ['LENGTH', 'LENGTH(s)', 'Number of characters in s'],
  ['LOWER', 'LOWER(s)', 'Converts s to lower case'],
  ['UPPER', 'UPPER(s)', 'Converts s to upper case'],
  ['TRIM', 'TRIM(s)', 'Removes leading and trailing whitespace'],
  ['LTRIM', 'LTRIM(s)', 'Removes leading whitespace'],
  ['RTRIM', 'RTRIM(s)', 'Removes trailing whitespace'],
  ['SUBSTR', 'SUBSTR(s, start[, len])', 'Extracts a 1-indexed substring of length len'],
  ['REPLACE', 'REPLACE(s, from, to)', 'Replaces every occurrence of from with to in s'],
  ['INSTR', 'INSTR(s, sub)', '1-indexed position of sub in s, or 0 when absent'],
  ['CONCAT', 'CONCAT(x, ...)', 'Concatenates all arguments into one text value'],
  ['CONCAT_WS', 'CONCAT_WS(sep, x, ...)', 'Concatenates arguments separated by sep'],
  ['LEFT', 'LEFT(s, n)', 'First n characters of s'],
  ['RIGHT', 'RIGHT(s, n)', 'Last n characters of s'],
  ['REVERSE', 'REVERSE(s)', 'Reverses the characters of s'],
  ['LPAD', 'LPAD(s, n, pad)', 'Left-pads s to length n using pad'],
  ['RPAD', 'RPAD(s, n, pad)', 'Right-pads s to length n using pad'],
  ['COALESCE', 'COALESCE(x, ...)', 'First argument that is not NULL'],
  ['IFNULL', 'IFNULL(a, b)', 'Returns a unless it is NULL, otherwise b'],
  ['NULLIF', 'NULLIF(a, b)', 'Returns NULL when a equals b, otherwise a'],
  ['GREATEST', 'GREATEST(x, ...)', 'Largest of its arguments'],
  ['LEAST', 'LEAST(x, ...)', 'Smallest of its arguments'],
  ['NOW', 'NOW()', 'Current UTC time as a timestamp'],
  ['TODAY', 'TODAY()', 'Start of the current UTC day as a timestamp'],
  ['CURRENT_TIMESTAMP', 'CURRENT_TIMESTAMP()', 'Current UTC time as a timestamp'],
  ['DATE', 'DATE(ts)', 'Formats a timestamp as YYYY-MM-DD'],
  ['YEAR', 'YEAR(ts)', 'Extracts the UTC year from a timestamp'],
  ['MONTH', 'MONTH(ts)', 'Extracts the UTC month (1-12) from a timestamp'],
  ['DAY', 'DAY(ts)', 'Extracts the UTC day of month from a timestamp'],
  ['HOUR', 'HOUR(ts)', 'Extracts the UTC hour from a timestamp'],
  ['MINUTE', 'MINUTE(ts)', 'Extracts the UTC minute from a timestamp'],
  ['SECOND', 'SECOND(ts)', 'Extracts the UTC second from a timestamp'],
  ['DATE_TRUNC', 'DATE_TRUNC(unit, ts)', 'Truncates a timestamp to hour, day, month or year'],
  ['TO_TEXT', 'TO_TEXT(x)', 'Converts any value to text'],
  ['TO_INT', 'TO_INT(x)', 'Converts a value to an integer'],
  ['TO_FLOAT', 'TO_FLOAT(x)', 'Converts a value to a float'],
  ['TYPEOF', 'TYPEOF(x)', 'Runtime type name of a value'],
];

const AGGREGATE_CATALOG: [string, string, string][] = [
  ['COUNT', 'COUNT(v)', 'Counts non-NULL values'],
  ['SUM', 'SUM(v)', 'Sum of non-NULL numeric values'],
  ['AVG', 'AVG(v)', 'Average of non-NULL numeric values'],
  ['MIN', 'MIN(v)', 'Smallest non-NULL value'],
  ['MAX', 'MAX(v)', 'Largest non-NULL value'],
  ['GROUP_CONCAT', 'GROUP_CONCAT(v[, sep])', 'Concatenates non-NULL values with a separator'],
  ['STDDEV', 'STDDEV(v)', 'Population standard deviation of numeric values'],
];

function functionCatalog(): FunctionInfo[] {
  const scalar: FunctionInfo[] = SCALAR_CATALOG.map(([name, signature, description]) => ({
    name,
    kind: 'scalar' as const,
    signature,
    description,
  }));
  const aggregate: FunctionInfo[] = AGGREGATE_CATALOG.map(([name, signature, description]) => ({
    name,
    kind: 'aggregate' as const,
    signature,
    description,
  }));
  return [...scalar, ...aggregate];
}

/* -------------------------------------------------------------------------- */
/* Seed data                                                                  */
/* -------------------------------------------------------------------------- */

function column(
  name: string,
  dataType: string,
  options: Partial<Omit<ColumnState, 'name' | 'dataType'>> = {},
): ColumnState {
  return {
    name,
    dataType,
    nullable: options.nullable ?? true,
    primaryKey: options.primaryKey ?? false,
    unique: options.unique ?? false,
    defaultValue: options.defaultValue ?? null,
  };
}

function seedTables(): TableState[] {
  const species: TableState = {
    name: 'species',
    columns: [
      column('id', 'INTEGER', { primaryKey: true, nullable: false }),
      column('common_name', 'TEXT', { nullable: false }),
      column('latin_name', 'TEXT', { nullable: false }),
      column('group_name', 'TEXT', { nullable: false }),
      column('size_cm', 'FLOAT', { nullable: false }),
    ],
    rows: [
      [1, 'European lobster', 'Homarus gammarus', 'lobster', 45],
      [2, 'Spiny lobster', 'Palinurus elephas', 'lobster', 38],
      [3, 'Brown crab', 'Cancer pagurus', 'crab', 62],
      [4, 'Spider crab', 'Maja squinado', 'crab', 70],
      [5, 'Velvet crab', 'Necora puber', 'crab', 24],
      [6, 'Common octopus', 'Octopus vulgaris', 'cephalopod', 55],
      [7, 'Cuttlefish', 'Sepia officinalis', 'cephalopod', 40],
      [8, 'European squid', 'Loligo vulgaris', 'cephalopod', 30],
      [9, 'Gilt-head bream', 'Sparus aurata', 'finfish', 35],
      [10, 'European sea bass', 'Dicentrarchus labrax', 'finfish', 48],
      [11, 'Red mullet', 'Mullus barbatus', 'finfish', 22],
      [12, 'Common sole', 'Solea solea', 'finfish', 33],
    ],
    indexes: [{ name: 'species_group_idx', column: 'group_name', unique: false }],
  };

  const reefs: TableState = {
    name: 'reefs',
    columns: [
      column('id', 'INTEGER', { primaryKey: true, nullable: false }),
      column('name', 'TEXT', { nullable: false }),
      column('region', 'TEXT', { nullable: false }),
      column('depth_m', 'FLOAT', { nullable: false }),
    ],
    rows: [
      [1, 'Tornado Alley', 'North', 28.5],
      [2, 'Ras Mohammed', 'South', 22],
      [3, 'Daedalus Reef', 'South', 35],
      [4, 'Elphinstone', 'South', 30],
      [5, 'Abu Dabbab', 'North', 18.5],
      [6, 'Fury Shoals', 'South', 24],
    ],
    indexes: [{ name: 'reefs_region_idx', column: 'region', unique: false }],
  };

  const catchRows: CellValue[][] = [
    [1, 1, 1, '2026-09-02', 24.5, 18.4],
    [2, 3, 2, '2026-09-02', 31.2, 12.75],
    [3, 6, 3, '2026-09-03', 18.6, 14.2],
    [4, 9, 4, '2026-09-03', 12.4, 16.9],
    [5, 4, 1, '2026-09-04', 42.8, 11.3],
    [6, 2, 5, '2026-09-04', 27.1, 17.6],
    [7, 10, 6, '2026-09-05', 15.3, 21.5],
    [8, 7, 2, '2026-09-05', 9.8, 13.4],
    [9, 1, 3, '2026-09-06', 29.7, 19.2],
    [10, 5, 4, '2026-09-06', 6.2, 9.8],
    [11, 8, 5, '2026-09-07', 11.9, 12.1],
    [12, 3, 6, '2026-09-07', 35.4, 13.05],
    [13, 11, 2, '2026-09-08', 7.5, 8.6],
    [14, 6, 4, '2026-09-08', 22.3, 15.1],
    [15, 12, 1, '2026-09-09', 13.8, 24.0],
    [16, 4, 3, '2026-09-09', 48.6, 12.2],
    [17, 9, 5, '2026-09-10', 14.9, 17.3],
    [18, 2, 6, '2026-09-10', 31.5, 18.9],
    [19, 7, 1, '2026-09-11', 10.4, 14.7],
    [20, 10, 2, '2026-09-11', 19.2, 22.8],
    [21, 5, 3, '2026-09-12', 5.8, 10.4],
    [22, 1, 4, '2026-09-12', 26.3, 20.1],
    [23, 8, 5, '2026-09-13', 13.1, 11.6],
    [24, 3, 6, '2026-09-13', 33.7, 12.4],
    [25, 11, 1, '2026-09-14', 8.9, 9.2],
    [26, 6, 2, '2026-09-14', 20.7, 15.8],
    [27, 12, 3, '2026-09-15', 16.5, 25.3],
    [28, 4, 4, '2026-09-15', 39.4, 11.9],
    [29, 9, 5, '2026-09-16', 17.8, 16.4],
    [30, 2, 6, '2026-09-16', 24.9, 18.1],
  ];

  const catches: TableState = {
    name: 'catches',
    columns: [
      column('id', 'INTEGER', { primaryKey: true, nullable: false }),
      column('species_id', 'INTEGER', { nullable: false }),
      column('reef_id', 'INTEGER', { nullable: false }),
      column('caught_on', 'TEXT', { nullable: false }),
      column('weight_kg', 'FLOAT', { nullable: false }),
      column('price_per_kg', 'FLOAT', { nullable: false }),
    ],
    rows: catchRows,
    indexes: [
      { name: 'catches_species_idx', column: 'species_id', unique: false },
      { name: 'catches_reef_idx', column: 'reef_id', unique: false },
    ],
  };

  return [species, reefs, catches];
}

/* -------------------------------------------------------------------------- */
/* Execution                                                                  */
/* -------------------------------------------------------------------------- */

function nowMs(): number {
  return typeof performance !== 'undefined' ? performance.now() : Date.now();
}

function emptyResult(kind: ResultKind, message: string, elapsedMs: number): QueryResult {
  return {
    kind,
    columns: [],
    column_types: [],
    rows: [],
    rows_affected: 0,
    message,
    elapsed_ms: elapsedMs,
    plan: [],
  };
}

class LocalDatabase {
  private tables: TableState[] = seedTables();
  private snapshot: TableState[] | null = null;
  private readonly catalog: FunctionInfo[] = functionCatalog();

  execute(sql: string): ApiResponse {
    const started = nowMs();
    try {
      const tokens = tokenize(sql);
      const statements = new Parser(tokens).parseStatements();
      if (statements.length === 0) {
        const result = emptyResult('empty', 'Empty statement', nowMs() - started);
        return { ok: true, engine: 'browser', results: [result] };
      }
      const results: QueryResult[] = [];
      for (const statement of statements) {
        const stmtStarted = nowMs();
        results.push(this.run(statement, stmtStarted));
      }
      return { ok: true, engine: 'browser', results };
    } catch (err) {
      const error = err instanceof DatacqlError
        ? err
        : new DatacqlError('INTERNAL_ERROR', err instanceof Error ? err.message : String(err));
      return {
        ok: false,
        engine: 'browser',
        error: {
          code: error.code,
          message: error.message,
          line: error.line,
          column: error.column,
        },
      };
    }
  }

  schema(): SchemaSnapshot {
    const tables: TableInfo[] = [...this.tables]
      .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
      .map((table) => ({
        name: table.name,
        row_count: table.rows.length,
        columns: table.columns.map<ColumnInfo>((col) => ({
          name: col.name,
          data_type: col.dataType,
          nullable: col.nullable,
          primary_key: col.primaryKey,
          unique: col.unique,
          default: col.defaultValue,
        })),
        indexes: table.indexes.map<IndexInfo>((index) => ({ ...index })),
      }));
    return { tables, version: VERSION };
  }

  health(): HealthInfo {
    return { ok: true, engine: 'datacian', version: VERSION, runtime: 'browser' };
  }

  functions(): FunctionInfo[] {
    return this.catalog.map((fn) => ({ ...fn }));
  }

  /* ------------------------------ dispatch ------------------------------ */

  private run(statement: Statement, startedAt: number): QueryResult {
    const elapsed = (): number => nowMs() - startedAt;
    switch (statement.kind) {
      case 'select':
        return this.runSelect(statement, elapsed());
      case 'insert':
        return this.runInsert(statement, elapsed());
      case 'update':
        return this.runUpdate(statement, elapsed());
      case 'delete':
        return this.runDelete(statement, elapsed());
      case 'create_table':
        return this.runCreateTable(statement, elapsed());
      case 'drop_table':
        return this.runDropTable(statement, elapsed());
      case 'create_index':
        return this.runCreateIndex(statement, elapsed());
      case 'drop_index':
        return this.runDropIndex(statement, elapsed());
      case 'begin':
        if (this.snapshot) throw new DatacqlError('SEMANTIC_ERROR', 'a transaction is already active');
        this.snapshot = cloneTables(this.tables);
        return emptyResult('info', 'Transaction started', elapsed());
      case 'commit':
        if (!this.snapshot) throw new DatacqlError('SEMANTIC_ERROR', 'no active transaction');
        this.snapshot = null;
        return emptyResult('info', 'Transaction committed', elapsed());
      case 'rollback':
        if (!this.snapshot) throw new DatacqlError('SEMANTIC_ERROR', 'no active transaction');
        this.tables = this.snapshot;
        this.snapshot = null;
        return emptyResult('info', 'Transaction rolled back', elapsed());
      case 'show_tables':
        return this.runShowTables(elapsed());
      case 'show_functions':
        return this.runShowFunctions(elapsed());
      case 'describe':
        return this.runDescribe(statement.table, elapsed());
      case 'explain':
        return this.runExplain(statement.statement, elapsed());
    }
  }

  private table(name: string): TableState {
    const wanted = name.toLowerCase();
    const table = this.tables.find((candidate) => candidate.name.toLowerCase() === wanted);
    if (!table) throw new DatacqlError('NOT_FOUND', `unknown table '${name}'`);
    return table;
  }

  private tableRef(tableName: string, alias: string): { alias: string; table: TableState } {
    return { alias: alias.toLowerCase(), table: this.table(tableName) };
  }

  /* ------------------------------- SELECT ------------------------------- */

  private runSelect(stmt: SelectStmt, elapsed: number): QueryResult {
    // 1. Sources
    interface Source {
      alias: string;
      columns: ColumnState[];
    }

    const sources: Source[] = [];
    let rows: Scope[] = [];

    if (stmt.from) {
      const base = this.tableRef(stmt.from.name, stmt.from.alias);
      sources.push({ alias: base.alias, columns: base.table.columns });
      rows = base.table.rows.map((row) => ({
        cells: base.table.columns.map((col, i) => ({ alias: base.alias, name: col.name, value: row[i] ?? null })),
      }));
    } else {
      rows = [{ cells: [] }];
    }

    for (const join of stmt.joins) {
      const right = this.tableRef(join.table.name, join.table.alias);
      sources.push({ alias: right.alias, columns: right.table.columns });
      const rightScopes = right.table.rows.map((row) => ({
        alias: right.alias,
        cells: right.table.columns.map((col, i) => ({ alias: right.alias, name: col.name, value: row[i] ?? null })),
      }));

      const combined: Scope[] = [];
      if (join.join === 'right') {
        for (const r of rightScopes) {
          let matched = false;
          for (const l of rows) {
            const scope: Scope = { cells: [...l.cells, ...r.cells] };
            const passes = join.on ? toBool(evalExpr(join.on, { scope, group: null })) === true : true;
            if (passes) {
              combined.push(scope);
              matched = true;
            }
          }
          if (!matched) {
            const nullLeft: Scope['cells'] = [];
            for (const source of sources.slice(0, -1)) {
              for (const col of source.columns) nullLeft.push({ alias: source.alias, name: col.name, value: null });
            }
            combined.push({ cells: [...nullLeft, ...r.cells] });
          }
        }
      } else {
        for (const l of rows) {
          let matched = false;
          for (const r of rightScopes) {
            const scope: Scope = { cells: [...l.cells, ...r.cells] };
            const passes = join.on ? toBool(evalExpr(join.on, { scope, group: null })) === true : true;
            if (passes) {
              combined.push(scope);
              matched = true;
            }
          }
          if (!matched && join.join === 'left') {
            const nullRight: Scope['cells'] = right.table.columns.map((col) => ({
              alias: right.alias,
              name: col.name,
              value: null,
            }));
            combined.push({ cells: [...l.cells, ...nullRight] });
          }
        }
      }
      rows = combined;
    }

    // 2. WHERE
    if (stmt.where) {
      rows = rows.filter((scope) => toBool(evalExpr(stmt.where!, { scope, group: null })) === true);
    }

    // 3. Determine grouping
    const grouped = stmt.groupBy.length > 0
      || stmt.items.some((item) => item.kind === 'expr' && containsAggregate(item.expr))
      || (stmt.having !== null && containsAggregate(stmt.having))
      || stmt.orderBy.some((order) => containsAggregate(order.expr));

    interface Group {
      key: string;
      rows: Scope[];
    }

    let groups: Group[];
    if (grouped) {
      if (stmt.groupBy.length > 0) {
        const byKey = new Map<string, Scope[]>();
        for (const scope of rows) {
          const key = JSON.stringify(stmt.groupBy.map((expr) => evalExpr(expr, { scope, group: null })));
          const bucket = byKey.get(key);
          if (bucket) bucket.push(scope);
          else byKey.set(key, [scope]);
        }
        groups = [...byKey.entries()].map(([key, bucket]) => ({ key, rows: bucket }));
      } else {
        groups = [{ key: '', rows }];
      }
    } else {
      groups = rows.map((scope, index) => ({ key: String(index), rows: [scope] }));
    }

    // 4. Output columns
    const outputColumns: string[] = [];
    const outputTypes: string[] = [];
    const projected: { item: SelectItem; label: string }[] = [];

    for (const item of stmt.items) {
      if (item.kind === 'star') {
        const matching = item.qualifier
          ? sources.filter((source) => source.alias === item.qualifier.toLowerCase())
          : sources;
        if (item.qualifier && matching.length === 0) {
          throw new DatacqlError('SEMANTIC_ERROR', `unknown table alias '${item.qualifier}'`);
        }
        for (const source of matching) {
          for (const col of source.columns) {
            projected.push({ item: { kind: 'expr', expr: { kind: 'col', qualifier: source.alias, name: col.name }, alias: col.name }, label: col.name });
            outputColumns.push(col.name);
          }
        }
      } else {
        const label = item.alias ?? formatExpr(item.expr);
        projected.push({ item, label });
        outputColumns.push(label);
      }
    }

    // 5. Evaluate each group/row
    interface RowResult {
      scope: Scope;
      group: Scope[];
      values: CellValue[];
      orderKeys: CellValue[];
    }

    const outRows: RowResult[] = [];
    for (const group of groups) {
      const scope = group.rows[0] ?? { cells: [] };
      const groupScope = grouped ? group.rows : null;

      if (stmt.having) {
        const keep = toBool(evalExpr(stmt.having, { scope, group: groupScope }));
        if (keep !== true) continue;
      }

      const values: CellValue[] = [];
      for (const entry of projected) {
        if (entry.item.kind !== 'expr') continue;
        values.push(evalExpr(entry.item.expr, { scope, group: groupScope }));
      }

      const orderKeys: CellValue[] = stmt.orderBy.map((order) => {
        if (order.expr.kind === 'lit' && typeof order.expr.value === 'number') {
          const index = Math.trunc(order.expr.value) - 1;
          return values[index] ?? null;
        }
        if (order.expr.kind === 'col' && order.expr.qualifier === null) {
          const wanted = order.expr.name.toLowerCase();
          const index = outputColumns.findIndex((name) => name.toLowerCase() === wanted);
          if (index >= 0) return values[index] ?? null;
        }
        return evalExpr(order.expr, { scope, group: groupScope });
      });

      outRows.push({ scope, group: group.rows, values, orderKeys });
    }

    // 6. ORDER BY
    if (stmt.orderBy.length > 0) {
      outRows.sort((a, b) => {
        for (let i = 0; i < stmt.orderBy.length; i += 1) {
          const cmp = compareValues(a.orderKeys[i] ?? null, b.orderKeys[i] ?? null);
          if (cmp !== 0) return stmt.orderBy[i].desc ? -cmp : cmp;
        }
        return 0;
      });
    }

    // 7. DISTINCT
    let finalRows = outRows;
    if (stmt.distinct) {
      const seen = new Set<string>();
      finalRows = outRows.filter((row) => {
        const key = JSON.stringify(row.values);
        if (seen.has(key)) return false;
        seen.add(key);
        return true;
      });
    }

    // 8. OFFSET / LIMIT
    if (stmt.offset !== null) finalRows = finalRows.slice(stmt.offset);
    if (stmt.limit !== null) finalRows = finalRows.slice(0, stmt.limit);

    const values = finalRows.map((row) => row.values);
    for (let c = 0; c < outputColumns.length; c += 1) {
      let type = 'NULL';
      for (const row of values) {
        if (row[c] !== null) {
          type = inferType(row[c]);
          break;
        }
      }
      outputTypes.push(type);
    }

    return {
      kind: 'select',
      columns: outputColumns,
      column_types: outputTypes,
      rows: values,
      rows_affected: 0,
      message: `${values.length} ${values.length === 1 ? 'row' : 'rows'}`,
      elapsed_ms: elapsed,
      plan: [],
    };
  }

  /* ----------------------------- mutations ------------------------------ */

  private evaluateDefault(col: ColumnState): CellValue {
    if (col.defaultValue !== null) {
      return coerceToType(col.defaultValue, col.dataType);
    }
    return null;
  }

  private checkConstraints(table: TableState, candidate: CellValue[], skipRow: number | null): void {
    table.columns.forEach((col, index) => {
      const value = candidate[index] ?? null;
      if (value === null && !col.nullable) {
        throw new DatacqlError('CONSTRAINT', `column '${col.name}' of table '${table.name}' cannot be NULL`);
      }
    });
    for (const col of table.columns) {
      if (!col.unique && !col.primaryKey) continue;
      const index = columnIndex(table, col.name);
      const value = candidate[index] ?? null;
      if (value === null) continue;
      for (let r = 0; r < table.rows.length; r += 1) {
        if (skipRow !== null && r === skipRow) continue;
        if (valuesEqual(table.rows[r][index] ?? null, value)) {
          throw new DatacqlError('CONSTRAINT', `duplicate value in unique column '${col.name}' of table '${table.name}'`);
        }
      }
    }
  }

  private runInsert(stmt: Extract<Statement, { kind: 'insert' }>, elapsed: number): QueryResult {
    const table = this.table(stmt.table);
    const targetIndexes: number[] = stmt.columns
      ? stmt.columns.map((name) => columnIndex(table, name))
      : table.columns.map((_, index) => index);

    let inserted = 0;
    for (const rowExprs of stmt.rows) {
      if (rowExprs.length !== targetIndexes.length) {
        throw new DatacqlError('SEMANTIC_ERROR', `INSERT has ${rowExprs.length} values but ${targetIndexes.length} columns`);
      }
      const filled: CellValue[] = table.columns.map((col) => this.evaluateDefault(col));
      rowExprs.forEach((expr, i) => {
        const columnPosition = targetIndexes[i];
        const col = table.columns[columnPosition];
        const raw = evalExpr(expr, { scope: { cells: [] }, group: null });
        filled[columnPosition] = coerceToType(raw, col.dataType);
      });
      this.checkConstraints(table, filled, null);
      table.rows.push(filled);
      inserted += 1;
    }

    return {
      kind: 'mutation',
      columns: [],
      column_types: [],
      rows: [],
      rows_affected: inserted,
      message: `${inserted} ${inserted === 1 ? 'row' : 'rows'} inserted`,
      elapsed_ms: elapsed,
      plan: [],
    };
  }

  private scopeFor(table: TableState, row: CellValue[], alias: string): Scope {
    return {
      cells: table.columns.map((col, i) => ({
        alias,
        name: col.name,
        value: row[i] ?? null,
      })),
    };
  }

  private runUpdate(stmt: Extract<Statement, { kind: 'update' }>, elapsed: number): QueryResult {
    const table = this.table(stmt.table);
    const assignments = stmt.assignments.map((assignment) => ({
      index: columnIndex(table, assignment.column),
      expr: assignment.expr,
    }));
    let affected = 0;

    table.rows.forEach((row, rowIndex) => {
      const scope = this.scopeFor(table, row, table.name);
      if (stmt.where && toBool(evalExpr(stmt.where, { scope, group: null })) !== true) return;
      const updated = [...row];
      for (const assignment of assignments) {
        const value = evalExpr(assignment.expr, { scope, group: null });
        updated[assignment.index] = coerceToType(value, table.columns[assignment.index].dataType);
      }
      this.checkConstraints(table, updated, rowIndex);
      table.rows[rowIndex] = updated;
      affected += 1;
    });

    return {
      kind: 'mutation',
      columns: [],
      column_types: [],
      rows: [],
      rows_affected: affected,
      message: `${affected} ${affected === 1 ? 'row' : 'rows'} updated`,
      elapsed_ms: elapsed,
      plan: [],
    };
  }

  private runDelete(stmt: Extract<Statement, { kind: 'delete' }>, elapsed: number): QueryResult {
    const table = this.table(stmt.table);
    const kept: CellValue[][] = [];
    let removed = 0;

    for (const row of table.rows) {
      const scope = this.scopeFor(table, row, table.name);
      const matches = stmt.where ? toBool(evalExpr(stmt.where, { scope, group: null })) === true : true;
      if (matches) removed += 1;
      else kept.push(row);
    }
    table.rows = kept;

    return {
      kind: 'mutation',
      columns: [],
      column_types: [],
      rows: [],
      rows_affected: removed,
      message: `${removed} ${removed === 1 ? 'row' : 'rows'} deleted`,
      elapsed_ms: elapsed,
      plan: [],
    };
  }

  private runCreateTable(stmt: Extract<Statement, { kind: 'create_table' }>, elapsed: number): QueryResult {
    const exists = this.tables.some((table) => table.name.toLowerCase() === stmt.name.toLowerCase());
    if (exists) {
      if (stmt.ifNotExists) return emptyResult('ddl', `table '${stmt.name}' already exists`, elapsed);
      throw new DatacqlError('CONSTRAINT', `table '${stmt.name}' already exists`);
    }
    const seen = new Set<string>();
    const columns: ColumnState[] = stmt.columns.map((spec) => {
      const key = spec.name.toLowerCase();
      if (seen.has(key)) throw new DatacqlError('SEMANTIC_ERROR', `duplicate column '${spec.name}'`);
      seen.add(key);
      const defaultValue: CellValue = spec.defaultValue === null
        ? null
        : coerceToType(evalExpr(spec.defaultValue, { scope: { cells: [] }, group: null }), spec.dataType);
      return {
        name: spec.name,
        dataType: spec.dataType,
        nullable: spec.nullable,
        primaryKey: spec.primaryKey,
        unique: spec.unique,
        defaultValue,
      };
    });
    if (columns.length === 0) throw new DatacqlError('SEMANTIC_ERROR', 'a table needs at least one column');
    this.tables.push({ name: stmt.name, columns, rows: [], indexes: [] });
    return emptyResult('ddl', `table '${stmt.name}' created`, elapsed);
  }

  private runDropTable(stmt: Extract<Statement, { kind: 'drop_table' }>, elapsed: number): QueryResult {
    const index = this.tables.findIndex((table) => table.name.toLowerCase() === stmt.name.toLowerCase());
    if (index < 0) {
      if (stmt.ifExists) return emptyResult('ddl', `table '${stmt.name}' does not exist`, elapsed);
      throw new DatacqlError('NOT_FOUND', `unknown table '${stmt.name}'`);
    }
    this.tables.splice(index, 1);
    return emptyResult('ddl', `table '${stmt.name}' dropped`, elapsed);
  }

  private runCreateIndex(stmt: Extract<Statement, { kind: 'create_index' }>, elapsed: number): QueryResult {
    const table = this.table(stmt.table);
    columnIndex(table, stmt.column);
    if (table.indexes.some((index) => index.name.toLowerCase() === stmt.name.toLowerCase())) {
      throw new DatacqlError('CONSTRAINT', `index '${stmt.name}' already exists`);
    }
    if (stmt.unique) {
      const colIndex = columnIndex(table, stmt.column);
      const seen = new Set<string>();
      for (const row of table.rows) {
        const value = row[colIndex] ?? null;
        if (value === null) continue;
        const key = `${typeof value}:${toText(value)}`;
        if (seen.has(key)) {
          throw new DatacqlError('CONSTRAINT', `column '${stmt.column}' has duplicate values, cannot create unique index`);
        }
        seen.add(key);
      }
    }
    table.indexes.push({ name: stmt.name, column: stmt.column, unique: stmt.unique });
    return emptyResult('ddl', `index '${stmt.name}' created`, elapsed);
  }

  private runDropIndex(stmt: Extract<Statement, { kind: 'drop_index' }>, elapsed: number): QueryResult {
    const wanted = stmt.name.toLowerCase();
    for (const table of this.tables) {
      const index = table.indexes.findIndex((candidate) => candidate.name.toLowerCase() === wanted);
      if (index >= 0) {
        table.indexes.splice(index, 1);
        return emptyResult('ddl', `index '${stmt.name}' dropped`, elapsed);
      }
    }
    if (stmt.ifExists) return emptyResult('ddl', `index '${stmt.name}' does not exist`, elapsed);
    throw new DatacqlError('NOT_FOUND', `unknown index '${stmt.name}'`);
  }

  /* -------------------------- introspection ----------------------------- */

  private runShowTables(elapsed: number): QueryResult {
    const sorted = [...this.tables].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
    return {
      kind: 'select',
      columns: ['table', 'rows'],
      column_types: ['TEXT', 'INTEGER'],
      rows: sorted.map((table) => [table.name, table.rows.length]),
      rows_affected: 0,
      message: `${sorted.length} ${sorted.length === 1 ? 'table' : 'tables'}`,
      elapsed_ms: elapsed,
      plan: [],
    };
  }

  private runShowFunctions(elapsed: number): QueryResult {
    return {
      kind: 'select',
      columns: ['name', 'kind', 'signature', 'description'],
      column_types: ['TEXT', 'TEXT', 'TEXT', 'TEXT'],
      rows: this.catalog.map((fn) => [fn.name, fn.kind, fn.signature, fn.description]),
      rows_affected: 0,
      message: `${this.catalog.length} functions`,
      elapsed_ms: elapsed,
      plan: [],
    };
  }

  private runDescribe(name: string, elapsed: number): QueryResult {
    const table = this.table(name);
    return {
      kind: 'select',
      columns: ['column', 'type', 'nullable', 'primary_key', 'unique', 'default'],
      column_types: ['TEXT', 'TEXT', 'BOOLEAN', 'BOOLEAN', 'BOOLEAN', 'TEXT'],
      rows: table.columns.map((col) => [
        col.name,
        col.dataType,
        col.nullable,
        col.primaryKey,
        col.unique,
        col.defaultValue,
      ]),
      rows_affected: 0,
      message: `${table.columns.length} columns`,
      elapsed_ms: elapsed,
      plan: [],
    };
  }

  private runExplain(statement: Statement, elapsed: number): QueryResult {
    const plan = this.planFor(statement);
    return {
      kind: 'explain',
      columns: ['plan'],
      column_types: ['TEXT'],
      rows: plan.map((line) => [line]),
      rows_affected: 0,
      message: 'query plan',
      elapsed_ms: elapsed,
      plan,
    };
  }

  private planFor(statement: Statement): string[] {
    switch (statement.kind) {
      case 'select': {
        const lines: string[] = [];
        lines.push(statement.from ? `Scan ${statement.from.name} AS ${statement.from.alias}` : 'Constant source');
        for (const join of statement.joins) {
          lines.push(`${join.join.toUpperCase()} JOIN ${join.table.name} AS ${join.table.alias}${join.on ? ' ON ...' : ''}`);
        }
        if (statement.where) lines.push('Filter (WHERE)');
        if (statement.groupBy.length > 0) lines.push(`Hash aggregate (GROUP BY ${statement.groupBy.length} keys)`);
        else if (statement.items.some((item) => item.kind === 'expr' && containsAggregate(item.expr))) {
          lines.push('Aggregate (single group)');
        }
        if (statement.having) lines.push('Filter (HAVING)');
        if (statement.orderBy.length > 0) lines.push('Sort');
        if (statement.distinct) lines.push('Distinct');
        if (statement.limit !== null) lines.push(`Limit ${statement.limit}`);
        return lines;
      }
      case 'insert':
        return [`Insert into ${statement.table} (${statement.rows.length} rows)`];
      case 'update':
        return [`Update ${statement.table}`, ...(statement.where ? ['Filter (WHERE)'] : [])];
      case 'delete':
        return [`Delete from ${statement.table}`, ...(statement.where ? ['Filter (WHERE)'] : [])];
      case 'create_table':
        return [`Create table ${statement.name}`];
      case 'drop_table':
        return [`Drop table ${statement.name}`];
      case 'create_index':
        return [`Create index ${statement.name} on ${statement.table}(${statement.column})`];
      case 'drop_index':
        return [`Drop index ${statement.name}`];
      default:
        return [statement.kind.toUpperCase()];
    }
  }
}

/* -------------------------------------------------------------------------- */
/* EngineClient wrapper                                                       */
/* -------------------------------------------------------------------------- */

export function createLocalEngine(): EngineClient {
  const db = new LocalDatabase();
  return {
    mode(): EngineMode {
      return 'browser';
    },
    async execute(sql: string): Promise<ApiResponse> {
      return db.execute(sql);
    },
    async schema(): Promise<SchemaSnapshot> {
      return db.schema();
    },
    async health(): Promise<HealthInfo> {
      return db.health();
    },
    async functions(): Promise<FunctionInfo[]> {
      return db.functions();
    },
  };
}
