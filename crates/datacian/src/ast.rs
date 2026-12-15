//! Datacql tokens and abstract syntax tree. Owned by the orchestrator (frozen contract).

use crate::types::{DataType, Value};

// ---------------------------------------------------------------------------
// Tokens (produced by `lexer`, consumed by `parser`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    /// Bare identifier or keyword, original casing preserved. The parser decides
    /// whether the word is a reserved keyword by comparing case-insensitively.
    Word(String),
    /// Delimited identifier: "name", `name` or [name].
    QuotedIdent(String),
    /// Number literal exactly as written, e.g. `42`, `3.14`, `.5`, `1e9`.
    Number(String),
    /// String literal with quotes stripped and `''` escapes already decoded.
    StringLit(String),
    /// Punctuation / operator: `( ) , ; . * + - / % = != <> < <= > >= || :`
    Symbol(String),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    /// Byte offset of the first character of the token in the source text.
    pub pos: usize,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number (in characters).
    pub column: u32,
}

impl Token {
    pub fn is_keyword(&self, kw: &str) -> bool {
        match &self.kind {
            TokenKind::Word(w) => w.eq_ignore_ascii_case(kw),
            _ => false,
        }
    }

    pub fn is_symbol(&self, sym: &str) -> bool {
        match &self.kind {
            TokenKind::Symbol(s) => s == sym,
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Statements
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Statement {
    Select(SelectStmt),
    Insert(InsertStmt),
    Update(UpdateStmt),
    Delete(DeleteStmt),
    CreateTable(CreateTableStmt),
    DropTable { name: String, if_exists: bool },
    Truncate { table: String },
    CreateIndex { name: String, table: String, column: String, unique: bool },
    DropIndex { name: String, if_exists: bool },
    ShowTables,
    Describe { table: String },
    ShowFunctions,
    Explain(Box<Statement>),
    Begin,
    Commit,
    Rollback,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectStmt {
    pub distinct: bool,
    pub projection: Vec<SelectItem>,
    /// `None` for expression-only selects such as `SELECT 1 + 1`.
    pub from: Option<TableRef>,
    pub joins: Vec<JoinClause>,
    pub filter: Option<Expr>,
    pub group_by: Vec<Expr>,
    pub having: Option<Expr>,
    pub order_by: Vec<OrderByItem>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SelectItem {
    /// `*`
    Wildcard,
    /// `users.*`
    QualifiedWildcard(String),
    /// `expr [AS alias]`
    Expr { expr: Expr, alias: Option<String> },
}

impl SelectItem {
    pub fn expr(expr: Expr, alias: Option<String>) -> Self {
        SelectItem::Expr { expr, alias }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableRef {
    pub name: String,
    pub alias: Option<String>,
}

impl TableRef {
    /// Alias if present, otherwise the table name. Used to qualify columns.
    pub fn binding_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinType {
    Inner,
    Left,
    Right,
    Cross,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JoinClause {
    pub join_type: JoinType,
    pub table: TableRef,
    /// `None` for CROSS JOIN.
    pub on: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderByItem {
    pub expr: Expr,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InsertStmt {
    pub table: String,
    /// Empty when the statement omitted the column list.
    pub columns: Vec<String>,
    pub values: Vec<Vec<Expr>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateStmt {
    pub table: String,
    pub assignments: Vec<(String, Expr)>,
    pub filter: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeleteStmt {
    pub table: String,
    pub filter: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateTableStmt {
    pub name: String,
    pub columns: Vec<ColumnDef>,
    pub if_not_exists: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDef {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
    pub primary_key: bool,
    pub unique: bool,
    pub default: Option<Expr>,
}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(Value),
    /// `col` or `table.col`. `table` is the alias qualifier as written.
    Column { table: Option<String>, name: String },
    /// `*` used as a function argument, e.g. `COUNT(*)`.
    Star,
    Unary { op: UnaryOp, expr: Box<Expr> },
    Binary { left: Box<Expr>, op: BinaryOp, right: Box<Expr> },
    IsNull { expr: Box<Expr>, negated: bool },
    Between { expr: Box<Expr>, low: Box<Expr>, high: Box<Expr>, negated: bool },
    InList { expr: Box<Expr>, list: Vec<Expr>, negated: bool },
    Like { expr: Box<Expr>, pattern: Box<Expr>, negated: bool },
    Function { name: String, args: Vec<Expr>, distinct: bool },
    Case { operand: Option<Box<Expr>>, branches: Vec<(Expr, Expr)>, else_expr: Option<Box<Expr>> },
    Cast { expr: Box<Expr>, to: DataType },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Plus,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Concat,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
}

impl BinaryOp {
    pub fn is_comparison(&self) -> bool {
        matches!(
            self,
            BinaryOp::Eq | BinaryOp::NotEq | BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq
        )
    }

    pub fn is_logical(&self) -> bool {
        matches!(self, BinaryOp::And | BinaryOp::Or)
    }

    pub fn is_arithmetic(&self) -> bool {
        matches!(self, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod)
    }
}

/// Keywords the lexer/parser must treat as reserved (case-insensitive).
/// Exposed so the UI highlighter and formatter can stay in sync.
pub const RESERVED_KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE",
    "DROP", "INDEX", "UNIQUE", "PRIMARY", "KEY", "NOT", "NULL", "DEFAULT", "AND", "OR", "ORDER", "GROUP",
    "BY", "HAVING", "LIMIT", "OFFSET", "ASC", "DESC", "JOIN", "INNER", "LEFT", "RIGHT", "CROSS", "ON",
    "AS", "DISTINCT", "IS", "IN", "BETWEEN", "LIKE", "CASE", "WHEN", "THEN", "ELSE", "END", "CAST",
    "EXPLAIN", "BEGIN", "COMMIT", "ROLLBACK", "SHOW", "TABLES", "DESCRIBE", "FUNCTIONS", "IF", "EXISTS",
    "TRUNCATE", "TRUE", "FALSE",
];
