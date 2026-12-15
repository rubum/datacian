//! Datacian core contracts: errors, values, schemas and query results.
//! Owned by the orchestrator. Public signatures here are frozen: see CONTRACTS.md.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    Lex(String),
    Parse(String),
    Semantic(String),
    NotFound(String),
    Constraint(String),
    Io(String),
    Unsupported(String),
}

impl DbError {
    pub fn code(&self) -> &'static str {
        match self {
            DbError::Lex(_) => "LEX_ERROR",
            DbError::Parse(_) => "PARSE_ERROR",
            DbError::Semantic(_) => "SEMANTIC_ERROR",
            DbError::NotFound(_) => "NOT_FOUND",
            DbError::Constraint(_) => "CONSTRAINT_VIOLATION",
            DbError::Io(_) => "IO_ERROR",
            DbError::Unsupported(_) => "UNSUPPORTED",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            DbError::Lex(m)
            | DbError::Parse(m)
            | DbError::Semantic(m)
            | DbError::NotFound(m)
            | DbError::Constraint(m)
            | DbError::Io(m)
            | DbError::Unsupported(m) => m,
        }
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for DbError {}

impl From<std::io::Error> for DbError {
    fn from(err: std::io::Error) -> Self {
        DbError::Io(err.to_string())
    }
}

pub type DbResult<T> = Result<T, DbError>;

// ---------------------------------------------------------------------------
// Data types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataType {
    Integer,
    Float,
    Text,
    Bool,
    Timestamp,
}

impl DataType {
    /// Accepts SQL-ish aliases: INT, BIGINT, SERIAL, REAL, DOUBLE, VARCHAR, ...
    pub fn from_name(raw: &str) -> Option<DataType> {
        let upper = raw.trim().to_ascii_uppercase();
        let upper = upper.split('(').next().unwrap_or("").trim().to_string();
        match upper.as_str() {
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "SERIAL" => Some(DataType::Integer),
            "FLOAT" | "REAL" | "DOUBLE" | "DECIMAL" | "NUMERIC" | "DOUBLE PRECISION" => Some(DataType::Float),
            "TEXT" | "VARCHAR" | "CHAR" | "STRING" | "CLOB" | "CHARACTER" => Some(DataType::Text),
            "BOOL" | "BOOLEAN" => Some(DataType::Bool),
            "TIMESTAMP" | "DATETIME" | "DATE" | "TIME" => Some(DataType::Timestamp),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            DataType::Integer => "INTEGER",
            DataType::Float => "FLOAT",
            DataType::Text => "TEXT",
            DataType::Bool => "BOOLEAN",
            DataType::Timestamp => "TIMESTAMP",
        }
    }

    pub fn is_numeric(&self) -> bool {
        matches!(self, DataType::Integer | DataType::Float | DataType::Timestamp)
    }
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    /// Milliseconds since the Unix epoch, UTC.
    Timestamp(i64),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "NULL",
            Value::Integer(_) => "INTEGER",
            Value::Float(_) => "FLOAT",
            Value::Text(_) => "TEXT",
            Value::Bool(_) => "BOOLEAN",
            Value::Timestamp(_) => "TIMESTAMP",
        }
    }

    pub fn data_type(&self) -> Option<DataType> {
        match self {
            Value::Null => None,
            Value::Integer(_) => Some(DataType::Integer),
            Value::Float(_) => Some(DataType::Float),
            Value::Text(_) => Some(DataType::Text),
            Value::Bool(_) => Some(DataType::Bool),
            Value::Timestamp(_) => Some(DataType::Timestamp),
        }
    }

    /// Human readable rendering used by the CLI, CSV export and the UI grid.
    pub fn display(&self) -> String {
        match self {
            Value::Null => "NULL".to_string(),
            Value::Integer(i) => i.to_string(),
            Value::Float(f) => format_float(*f),
            Value::Text(s) => s.clone(),
            Value::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
            Value::Timestamp(ms) => iso8601_from_millis(*ms),
        }
    }

    pub fn truthy(&self) -> Option<bool> {
        match self {
            Value::Null => None,
            Value::Bool(b) => Some(*b),
            Value::Integer(i) => Some(*i != 0),
            Value::Float(f) => Some(*f != 0.0),
            Value::Text(s) => Some(!s.is_empty()),
            Value::Timestamp(ms) => Some(*ms != 0),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Integer(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            Value::Timestamp(ms) => Some(*ms as f64),
            Value::Text(s) => s.trim().parse::<f64>().ok(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::Null => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Integer(i) => Some(*i),
            Value::Timestamp(ms) => Some(*ms),
            Value::Float(f) => Some(*f as i64),
            Value::Text(s) => s.trim().parse::<i64>().ok(),
            Value::Bool(b) => Some(if *b { 1 } else { 0 }),
            Value::Null => None,
        }
    }

    /// Total ordering for ORDER BY / MIN / MAX. NULL sorts before every non-NULL value.
    pub fn compare(&self, other: &Value) -> DbResult<Ordering> {
        match (self, other) {
            (Value::Null, Value::Null) => Ok(Ordering::Equal),
            (Value::Null, _) => Ok(Ordering::Less),
            (_, Value::Null) => Ok(Ordering::Greater),
            (Value::Text(a), Value::Text(b)) => Ok(a.cmp(b)),
            (Value::Bool(a), Value::Bool(b)) => Ok(a.cmp(b)),
            (Value::Timestamp(a), Value::Timestamp(b)) => Ok(a.cmp(b)),
            (Value::Integer(a), Value::Integer(b)) => Ok(a.cmp(b)),
            (a, b) => {
                let (x, y) = match (a.as_f64(), b.as_f64()) {
                    (Some(x), Some(y)) => (x, y),
                    _ => {
                        return Err(DbError::Semantic(format!(
                            "cannot compare {} with {}",
                            a.type_name(),
                            b.type_name()
                        )))
                    }
                };
                Ok(x.partial_cmp(&y).unwrap_or(Ordering::Equal))
            }
        }
    }

    /// Coerce a literal to a declared column type. `Null` always survives.
    pub fn coerce_to(&self, target: DataType) -> DbResult<Value> {
        if self.is_null() {
            return Ok(Value::Null);
        }
        match target {
            DataType::Integer => self
                .as_i64()
                .map(Value::Integer)
                .ok_or_else(|| DbError::Semantic(format!("cannot convert {} to INTEGER", self.type_name()))),
            DataType::Float => self
                .as_f64()
                .map(Value::Float)
                .ok_or_else(|| DbError::Semantic(format!("cannot convert {} to FLOAT", self.type_name()))),
            DataType::Text => Ok(Value::Text(self.display())),
            DataType::Bool => match self {
                Value::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "t" | "1" | "yes" => Ok(Value::Bool(true)),
                    "false" | "f" | "0" | "no" => Ok(Value::Bool(false)),
                    _ => Err(DbError::Semantic(format!("cannot convert TEXT '{}' to BOOLEAN", s))),
                },
                other => other
                    .truthy()
                    .map(Value::Bool)
                    .ok_or_else(|| DbError::Semantic("cannot convert NULL to BOOLEAN".to_string())),
            },
            DataType::Timestamp => match self {
                Value::Integer(ms) | Value::Timestamp(ms) => Ok(Value::Timestamp(*ms)),
                Value::Float(f) => Ok(Value::Timestamp(*f as i64)),
                Value::Text(s) => parse_iso8601(s)
                    .map(Value::Timestamp)
                    .ok_or_else(|| DbError::Semantic(format!("cannot parse '{}' as TIMESTAMP", s))),
                other => Err(DbError::Semantic(format!("cannot convert {} to TIMESTAMP", other.type_name()))),
            },
        }
    }
}

fn format_float(f: f64) -> String {
    if !f.is_finite() {
        return if f.is_nan() { "NaN".to_string() } else if f > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() };
    }
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        let s = format!("{:.6}", f);
        let trimmed = s.trim_end_matches('0').trim_end_matches('.').to_string();
        if trimmed.is_empty() || trimmed == "-" { s } else { trimmed }
    }
}

// ---------------------------------------------------------------------------
// Timestamp helpers (no chrono dependency)
// ---------------------------------------------------------------------------

/// Civil date from a count of days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Days since 1970-01-01 for a civil date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mm = m as i64;
    let doy = (153 * (if mm > 2 { mm - 3 } else { mm + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// RFC 3339 rendering: `2026-12-15T09:30:30.000Z`.
pub fn iso8601_from_millis(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        y,
        m,
        d,
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60,
        millis
    )
}

/// Parses `YYYY-MM-DD`, `YYYY-MM-DD HH:MM[:SS[.sss]]` and the RFC 3339 form.
pub fn parse_iso8601(raw: &str) -> Option<i64> {
    let s = raw.trim().trim_end_matches('Z').replace('T', " ");
    let mut parts = s.split_whitespace();
    let date = parts.next()?;
    let time = parts.next().unwrap_or("00:00:00");
    let mut dparts = date.split('-');
    let y: i64 = dparts.next()?.parse().ok()?;
    let mo: u32 = dparts.next()?.parse().ok()?;
    let da: u32 = dparts.next()?.parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&da) {
        return None;
    }
    let mut tparts = time.split(':');
    let h: i64 = tparts.next().unwrap_or("0").parse().ok()?;
    let mi: i64 = tparts.next().unwrap_or("0").parse().ok()?;
    let sec_part = tparts.next().unwrap_or("0");
    let (sec_str, frac_str) = match sec_part.split_once('.') {
        Some((a, b)) => (a, b),
        None => (sec_part, ""),
    };
    let se: i64 = sec_str.parse().ok()?;
    let millis: i64 = if frac_str.is_empty() {
        0
    } else {
        let mut frac: String = frac_str.chars().take(3).collect();
        while frac.len() < 3 {
            frac.push('0');
        }
        frac.parse().ok()?
    };
    let days = days_from_civil(y, mo, da);
    Some(days * 86_400_000 + (h * 3600 + mi * 60 + se) * 1000 + millis)
}

/// Current wall-clock time in epoch milliseconds.
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
    pub primary_key: bool,
    pub unique: bool,
    pub default: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableSchema {
    pub name: String,
    pub columns: Vec<Column>,
}

impl TableSchema {
    /// Case-insensitive column lookup.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        let needle = name.to_ascii_lowercase();
        self.columns.iter().position(|c| c.name.to_ascii_lowercase() == needle)
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.index_of(name).map(|i| &self.columns[i])
    }
}

pub type Row = Vec<Value>;

#[derive(Debug, Clone, PartialEq)]
pub struct Index {
    pub name: String,
    pub table: String,
    pub column: String,
    pub unique: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub schema: TableSchema,
    pub rows: Vec<Row>,
    pub indexes: BTreeMap<String, Index>,
}

impl Table {
    pub fn new(schema: TableSchema) -> Self {
        Table {
            schema,
            rows: Vec::new(),
            indexes: BTreeMap::new(),
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }
}

// ---------------------------------------------------------------------------
// Query results
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultKind {
    Select,
    Mutation,
    Ddl,
    Info,
    Explain,
    Empty,
}

impl ResultKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ResultKind::Select => "select",
            ResultKind::Mutation => "mutation",
            ResultKind::Ddl => "ddl",
            ResultKind::Info => "info",
            ResultKind::Explain => "explain",
            ResultKind::Empty => "empty",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    pub kind: ResultKind,
    pub columns: Vec<String>,
    pub column_types: Vec<String>,
    pub rows: Vec<Row>,
    pub rows_affected: usize,
    pub message: String,
    pub elapsed_ms: f64,
    /// Human readable plan steps (EXPLAIN, or populated for SELECT when available).
    pub plan: Vec<String>,
}

impl QueryResult {
    pub fn select(columns: Vec<String>, column_types: Vec<String>, rows: Vec<Row>) -> Self {
        let n = rows.len();
        QueryResult {
            kind: ResultKind::Select,
            columns,
            column_types,
            rows,
            rows_affected: n,
            message: format!("{} row{} returned", n, if n == 1 { "" } else { "s" }),
            elapsed_ms: 0.0,
            plan: Vec::new(),
        }
    }

    pub fn info(message: impl Into<String>) -> Self {
        QueryResult {
            kind: ResultKind::Info,
            columns: Vec::new(),
            column_types: Vec::new(),
            rows: Vec::new(),
            rows_affected: 0,
            message: message.into(),
            elapsed_ms: 0.0,
            plan: Vec::new(),
        }
    }

    pub fn empty() -> Self {
        QueryResult {
            kind: ResultKind::Empty,
            columns: Vec::new(),
            column_types: Vec::new(),
            rows: Vec::new(),
            rows_affected: 0,
            message: String::new(),
            elapsed_ms: 0.0,
            plan: Vec::new(),
        }
    }

    pub fn affected(kind: ResultKind, rows_affected: usize, message: impl Into<String>) -> Self {
        QueryResult {
            kind,
            columns: Vec::new(),
            column_types: Vec::new(),
            rows: Vec::new(),
            rows_affected,
            message: message.into(),
            elapsed_ms: 0.0,
            plan: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Hand-rolled JSON (serde-free so the crate stays dependency free)
// ---------------------------------------------------------------------------

pub fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn value_to_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Float(f) => {
            if f.is_finite() {
                let s = format!("{}", f);
                if s.contains('.') || s.contains('e') || s.contains('E') {
                    s
                } else {
                    format!("{}.0", s)
                }
            } else {
                "null".to_string()
            }
        }
        Value::Bool(b) => b.to_string(),
        Value::Text(s) => format!("\"{}\"", json_escape(s)),
        Value::Timestamp(ms) => format!("\"{}\"", iso8601_from_millis(*ms)),
    }
}

impl QueryResult {
    pub fn to_json(&self) -> String {
        let columns: Vec<String> = self.columns.iter().map(|c| format!("\"{}\"", json_escape(c))).collect();
        let types: Vec<String> = self.column_types.iter().map(|c| format!("\"{}\"", json_escape(c))).collect();
        let plan: Vec<String> = self.plan.iter().map(|c| format!("\"{}\"", json_escape(c))).collect();
        let rows: Vec<String> = self
            .rows
            .iter()
            .map(|row| {
                let cells: Vec<String> = row.iter().map(value_to_json).collect();
                format!("[{}]", cells.join(","))
            })
            .collect();
        format!(
            "{{\"kind\":\"{}\",\"columns\":[{}],\"column_types\":[{}],\"rows\":[{}],\"rows_affected\":{},\"message\":\"{}\",\"elapsed_ms\":{:.3},\"plan\":[{}]}}",
            self.kind.as_str(),
            columns.join(","),
            types.join(","),
            rows.join(","),
            self.rows_affected,
            json_escape(&self.message),
            self.elapsed_ms,
            plan.join(",")
        )
    }
}
