//! Statement execution for Datacian: expression evaluation, joins, grouping,
//! ordering and the DDL/DML surface.
//!
//! `crate::run_sql` owns journaling and transaction brackets; this module only
//! evaluates statements against the in-memory `Database` and reports what
//! changed.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::time::Instant;

use crate::ast::{
    BinaryOp, CreateTableStmt, DeleteStmt, Expr, InsertStmt, JoinClause, JoinType, SelectItem,
    SelectStmt, Statement, TableRef, UnaryOp, UpdateStmt,
};
use crate::functions;
use crate::storage::Database;
use crate::types::{
    Column, DataType, DbError, DbResult, QueryResult, ResultKind, Row, TableSchema, Value,
};

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Executes one statement against `db` and returns its result.
pub fn execute(db: &mut Database, stmt: &Statement) -> DbResult<QueryResult> {
    let started = Instant::now();
    let mut result = execute_inner(db, stmt)?;
    result.elapsed_ms = elapsed_ms(started);
    db.stats_mut().statements_executed += 1;
    Ok(result)
}

/// Describes how a statement would run without touching any table.
pub fn explain(db: &Database, stmt: &Statement) -> DbResult<QueryResult> {
    let started = Instant::now();
    let lines = plan_lines(db, stmt)?;
    let rows: Vec<Row> = lines
        .iter()
        .map(|line| vec![Value::Text(line.clone())])
        .collect();
    let mut result = QueryResult::select(vec!["plan".to_string()], vec!["TEXT".to_string()], rows);
    result.kind = ResultKind::Explain;
    result.message = format!("EXPLAIN: {} step(s)", lines.len());
    result.plan = lines;
    result.elapsed_ms = elapsed_ms(started);
    Ok(result)
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn execute_inner(db: &mut Database, stmt: &Statement) -> DbResult<QueryResult> {
    match stmt {
        Statement::Select(select) => run_select(db, select),
        Statement::Insert(insert) => run_insert(db, insert),
        Statement::Update(update) => run_update(db, update),
        Statement::Delete(delete) => run_delete(db, delete),
        Statement::CreateTable(create) => run_create_table(db, create),
        Statement::DropTable { name, if_exists } => db.drop_table(name, *if_exists),
        Statement::Truncate { table } => db.truncate_table(table),
        Statement::CreateIndex {
            name,
            table,
            column,
            unique,
        } => db.create_index(name, table, column, *unique),
        Statement::DropIndex { name, if_exists } => db.drop_index(name, *if_exists),
        Statement::ShowTables => Ok(show_tables(db)),
        Statement::Describe { table } => describe(db, table),
        Statement::ShowFunctions => Ok(show_functions()),
        Statement::Explain(inner) => explain(db, inner),
        Statement::Begin => {
            db.begin()?;
            Ok(QueryResult::info("Transaction started"))
        }
        Statement::Commit => {
            db.commit()?;
            Ok(QueryResult::info("Transaction committed"))
        }
        Statement::Rollback => {
            db.rollback()?;
            Ok(QueryResult::info("Transaction rolled back"))
        }
    }
}

// ---------------------------------------------------------------------------
// Row scopes
// ---------------------------------------------------------------------------

/// One column visible to expression evaluation, tagged with the table binding
/// it came from so qualified names and join ambiguity checks work.
#[derive(Debug, Clone)]
struct Field {
    table: String,
    name: String,
    data_type: DataType,
}

fn fields_for(binding: &str, schema: &TableSchema) -> Vec<Field> {
    let table = binding.to_ascii_lowercase();
    schema
        .columns
        .iter()
        .map(|column| Field {
            table: table.clone(),
            name: column.name.clone(),
            data_type: column.data_type,
        })
        .collect()
}

struct Ctx<'a> {
    fields: &'a [Field],
    row: &'a [Value],
    /// Present only when evaluating an aggregated group.
    group: Option<&'a [Row]>,
}

struct Source {
    fields: Vec<Field>,
    rows: Vec<Row>,
}

fn table_source(db: &Database, table_ref: &TableRef) -> DbResult<Source> {
    let table = db.table(&table_ref.name)?;
    Ok(Source {
        fields: fields_for(table_ref.binding_name(), &table.schema),
        rows: table.rows.clone(),
    })
}

fn resolve_column(fields: &[Field], table: Option<&str>, name: &str) -> DbResult<usize> {
    let want = name.to_ascii_lowercase();
    let qualifier = table.map(|t| t.to_ascii_lowercase());
    let mut found: Option<usize> = None;
    for (idx, field) in fields.iter().enumerate() {
        if field.name.to_ascii_lowercase() != want {
            continue;
        }
        if let Some(qual) = &qualifier {
            if &field.table != qual {
                continue;
            }
        }
        if found.is_some() {
            return Err(DbError::Semantic(format!(
                "column '{}' is ambiguous; qualify it with a table alias",
                name
            )));
        }
        found = Some(idx);
    }
    found.ok_or_else(|| match table {
        Some(qual) => DbError::Semantic(format!("unknown column '{}.{}'", qual, name)),
        None => DbError::Semantic(format!("unknown column '{}'", name)),
    })
}

// ---------------------------------------------------------------------------
// Expression evaluation
// ---------------------------------------------------------------------------

fn eval(expr: &Expr, ctx: &Ctx) -> DbResult<Value> {
    match expr {
        Expr::Literal(value) => Ok(value.clone()),
        Expr::Column { table, name } => {
            let idx = resolve_column(ctx.fields, table.as_deref(), name)?;
            ctx.row.get(idx).cloned().ok_or_else(|| {
                DbError::Semantic(format!("column '{}' is not available here", name))
            })
        }
        Expr::Star => Err(DbError::Semantic(
            "'*' is only valid as COUNT(*) or as a projection wildcard".to_string(),
        )),
        Expr::Unary { op, expr } => {
            let value = eval(expr, ctx)?;
            apply_unary(*op, value)
        }
        Expr::Binary { left, op, right } => eval_binary(left, *op, right, ctx),
        Expr::IsNull { expr, negated } => {
            let value = eval(expr, ctx)?;
            Ok(Value::Bool(value.is_null() != *negated))
        }
        Expr::Between {
            expr,
            low,
            high,
            negated,
        } => {
            let value = eval(expr, ctx)?;
            let lower = eval(low, ctx)?;
            let upper = eval(high, ctx)?;
            if value.is_null() || lower.is_null() || upper.is_null() {
                return Ok(Value::Null);
            }
            let inside =
                value.compare(&lower)? != Ordering::Less && value.compare(&upper)? != Ordering::Greater;
            Ok(Value::Bool(inside != *negated))
        }
        Expr::InList {
            expr,
            list,
            negated,
        } => {
            let value = eval(expr, ctx)?;
            if value.is_null() {
                return Ok(Value::Null);
            }
            let mut saw_null = false;
            for item in list {
                let candidate = eval(item, ctx)?;
                if candidate.is_null() {
                    saw_null = true;
                    continue;
                }
                if value.compare(&candidate)? == Ordering::Equal {
                    return Ok(Value::Bool(!*negated));
                }
            }
            if saw_null {
                Ok(Value::Null)
            } else {
                Ok(Value::Bool(*negated))
            }
        }
        Expr::Like {
            expr,
            pattern,
            negated,
        } => {
            let value = eval(expr, ctx)?;
            let pattern_value = eval(pattern, ctx)?;
            if value.is_null() || pattern_value.is_null() {
                return Ok(Value::Null);
            }
            let matched = like_match(&value.display(), &pattern_value.display());
            Ok(Value::Bool(matched != *negated))
        }
        Expr::Function {
            name,
            args,
            distinct,
        } => eval_function(name, args, *distinct, ctx),
        Expr::Case {
            operand,
            branches,
            else_expr,
        } => {
            let target = match operand {
                Some(expr) => Some(eval(expr, ctx)?),
                None => None,
            };
            for (when, then) in branches {
                let matched = match &target {
                    Some(bound) => {
                        let candidate = eval(when, ctx)?;
                        !bound.is_null()
                            && !candidate.is_null()
                            && bound.compare(&candidate)? == Ordering::Equal
                    }
                    None => eval(when, ctx)?.truthy() == Some(true),
                };
                if matched {
                    return eval(then, ctx);
                }
            }
            match else_expr {
                Some(expr) => eval(expr, ctx),
                None => Ok(Value::Null),
            }
        }
        Expr::Cast { expr, to } => {
            let value = eval(expr, ctx)?;
            value.coerce_to(*to)
        }
    }
}

fn apply_unary(op: UnaryOp, value: Value) -> DbResult<Value> {
    match op {
        UnaryOp::Plus => match value {
            Value::Integer(_) | Value::Float(_) | Value::Timestamp(_) => Ok(value),
            Value::Null => Ok(Value::Null),
            other => match other.as_f64() {
                Some(number) => Ok(Value::Float(number)),
                None => Err(DbError::Semantic(format!(
                    "unary + expects a number, got {}",
                    other.type_name()
                ))),
            },
        },
        UnaryOp::Neg => match value {
            Value::Integer(number) => number
                .checked_neg()
                .map(Value::Integer)
                .ok_or_else(|| DbError::Semantic("integer overflow in unary -".to_string())),
            Value::Float(number) => Ok(Value::Float(-number)),
            Value::Timestamp(ms) => ms
                .checked_neg()
                .map(Value::Timestamp)
                .ok_or_else(|| DbError::Semantic("timestamp overflow in unary -".to_string())),
            Value::Null => Ok(Value::Null),
            other => Err(DbError::Semantic(format!(
                "unary - expects a number, got {}",
                other.type_name()
            ))),
        },
        UnaryOp::Not => Ok(match value.truthy() {
            Some(flag) => Value::Bool(!flag),
            None => Value::Null,
        }),
    }
}

fn eval_binary(left: &Expr, op: BinaryOp, right: &Expr, ctx: &Ctx) -> DbResult<Value> {
    match op {
        BinaryOp::And => {
            let left_value = eval(left, ctx)?.truthy();
            if left_value == Some(false) {
                return Ok(Value::Bool(false));
            }
            let right_value = eval(right, ctx)?.truthy();
            match (left_value, right_value) {
                (_, Some(false)) => Ok(Value::Bool(false)),
                (Some(true), Some(true)) => Ok(Value::Bool(true)),
                _ => Ok(Value::Null),
            }
        }
        BinaryOp::Or => {
            let left_value = eval(left, ctx)?.truthy();
            if left_value == Some(true) {
                return Ok(Value::Bool(true));
            }
            let right_value = eval(right, ctx)?.truthy();
            match (left_value, right_value) {
                (_, Some(true)) => Ok(Value::Bool(true)),
                (Some(false), Some(false)) => Ok(Value::Bool(false)),
                _ => Ok(Value::Null),
            }
        }
        _ => {
            let left_value = eval(left, ctx)?;
            let right_value = eval(right, ctx)?;
            if left_value.is_null() || right_value.is_null() {
                return Ok(Value::Null);
            }
            if let Some(outcome) = compare_with(op, &left_value, &right_value)? {
                return Ok(Value::Bool(outcome));
            }
            arithmetic(op, left_value, right_value)
        }
    }
}

fn compare_with(op: BinaryOp, left: &Value, right: &Value) -> DbResult<Option<bool>> {
    let ordering = left.compare(right)?;
    let outcome = match op {
        BinaryOp::Eq => Some(ordering == Ordering::Equal),
        BinaryOp::NotEq => Some(ordering != Ordering::Equal),
        BinaryOp::Lt => Some(ordering == Ordering::Less),
        BinaryOp::LtEq => Some(ordering != Ordering::Greater),
        BinaryOp::Gt => Some(ordering == Ordering::Greater),
        BinaryOp::GtEq => Some(ordering != Ordering::Less),
        _ => None,
    };
    Ok(outcome)
}

fn arithmetic(op: BinaryOp, left: Value, right: Value) -> DbResult<Value> {
    if op == BinaryOp::Concat {
        return Ok(Value::Text(format!("{}{}", left.display(), right.display())));
    }
    if let (Value::Integer(a), Value::Integer(b)) = (&left, &right) {
        let (a, b) = (*a, *b);
        let outcome = match op {
            BinaryOp::Add => a.checked_add(b),
            BinaryOp::Sub => a.checked_sub(b),
            BinaryOp::Mul => a.checked_mul(b),
            BinaryOp::Div => {
                if b == 0 {
                    return Err(DbError::Semantic("division by zero".to_string()));
                }
                a.checked_div(b)
            }
            BinaryOp::Mod => {
                if b == 0 {
                    return Err(DbError::Semantic("division by zero".to_string()));
                }
                a.checked_rem(b)
            }
            other => {
                return Err(DbError::Semantic(format!(
                    "operator '{}' is not arithmetic",
                    binary_symbol(other)
                )))
            }
        };
        return outcome
            .map(Value::Integer)
            .ok_or_else(|| DbError::Semantic("integer overflow".to_string()));
    }
    let a = left.as_f64().ok_or_else(|| {
        DbError::Semantic(format!(
            "operator '{}' expects numbers, got {}",
            binary_symbol(op),
            left.type_name()
        ))
    })?;
    let b = right.as_f64().ok_or_else(|| {
        DbError::Semantic(format!(
            "operator '{}' expects numbers, got {}",
            binary_symbol(op),
            right.type_name()
        ))
    })?;
    match op {
        BinaryOp::Add => Ok(Value::Float(a + b)),
        BinaryOp::Sub => Ok(Value::Float(a - b)),
        BinaryOp::Mul => Ok(Value::Float(a * b)),
        BinaryOp::Div => {
            if b == 0.0 {
                Err(DbError::Semantic("division by zero".to_string()))
            } else {
                Ok(Value::Float(a / b))
            }
        }
        BinaryOp::Mod => {
            if b == 0.0 {
                Err(DbError::Semantic("division by zero".to_string()))
            } else {
                Ok(Value::Float(a % b))
            }
        }
        other => Err(DbError::Semantic(format!(
            "operator '{}' is not arithmetic",
            binary_symbol(other)
        ))),
    }
}

/// SQL LIKE: `%` matches any run of characters, `_` matches one, ASCII case-insensitive.
fn like_match(text: &str, pattern: &str) -> bool {
    let text_chars: Vec<char> = text.chars().collect();
    let pattern_chars: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < text_chars.len() {
        if pi < pattern_chars.len()
            && (pattern_chars[pi] == '_' || pattern_chars[pi].eq_ignore_ascii_case(&text_chars[ti]))
        {
            ti += 1;
            pi += 1;
        } else if pi < pattern_chars.len() && pattern_chars[pi] == '%' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star_pos) = star {
            pi = star_pos + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern_chars.len() && pattern_chars[pi] == '%' {
        pi += 1;
    }
    pi == pattern_chars.len()
}

// ---------------------------------------------------------------------------
// Functions and aggregates
// ---------------------------------------------------------------------------

fn eval_function(name: &str, args: &[Expr], distinct: bool, ctx: &Ctx) -> DbResult<Value> {
    if functions::is_aggregate(name) {
        let group = ctx.group.ok_or_else(|| {
            DbError::Semantic(format!(
                "aggregate function '{}' is only allowed in SELECT, HAVING or ORDER BY of an aggregated query",
                name.to_ascii_uppercase()
            ))
        })?;
        return eval_aggregate(name, args, distinct, ctx.fields, group);
    }
    if !functions::is_scalar(name) {
        return Err(DbError::Semantic(format!("unknown function '{}'", name)));
    }
    let mut values = Vec::with_capacity(args.len());
    for arg in args {
        if matches!(arg, Expr::Star) {
            return Err(DbError::Semantic(format!(
                "function '{}' does not accept '*'",
                name.to_ascii_uppercase()
            )));
        }
        values.push(eval(arg, ctx)?);
    }
    functions::call_scalar(name, &values)
}

fn eval_aggregate(
    name: &str,
    args: &[Expr],
    distinct: bool,
    fields: &[Field],
    group: &[Row],
) -> DbResult<Value> {
    let upper = name.trim().to_ascii_uppercase();
    if args.is_empty() {
        return Err(DbError::Semantic(format!(
            "aggregate '{}' requires an argument",
            upper
        )));
    }
    if upper == "GROUP_CONCAT" && args.len() == 2 {
        let empty: Row = Vec::new();
        let sep_ctx = Ctx {
            fields: &[],
            row: &empty,
            group: None,
        };
        let separator = match eval(&args[1], &sep_ctx)? {
            Value::Null => ",".to_string(),
            other => other.display(),
        };
        let mut parts: Vec<String> = Vec::with_capacity(group.len());
        for row in group {
            let ctx = Ctx {
                fields,
                row,
                group: None,
            };
            let value = eval(&args[0], &ctx)?;
            if !value.is_null() {
                let rendered = value.display();
                if !distinct || !parts.iter().any(|existing| existing == &rendered) {
                    parts.push(rendered);
                }
            }
        }
        if parts.is_empty() {
            return Ok(Value::Null);
        }
        return Ok(Value::Text(parts.join(&separator)));
    }
    if args.len() != 1 {
        return Err(DbError::Semantic(format!(
            "aggregate '{}' takes exactly one argument",
            upper
        )));
    }
    let arg = &args[0];
    let wildcard = matches!(arg, Expr::Star);
    if wildcard && upper != "COUNT" {
        return Err(DbError::Semantic(format!(
            "aggregate '{}' does not accept '*'",
            upper
        )));
    }
    let mut values: Vec<Value> = Vec::with_capacity(group.len());
    for row in group {
        if wildcard {
            values.push(Value::Integer(1));
            continue;
        }
        let ctx = Ctx {
            fields,
            row,
            group: None,
        };
        let value = eval(arg, &ctx)?;
        if !distinct || !values.iter().any(|existing| existing == &value) {
            values.push(value);
        }
    }
    functions::call_aggregate(&upper, &values)
}

// ---------------------------------------------------------------------------
// SELECT
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct OutRecord {
    projected: Vec<Value>,
    row: Row,
    group: Vec<Row>,
    aggregated: bool,
}

struct Layout {
    names: Vec<String>,
    types: Vec<Option<DataType>>,
    aliases: Vec<Option<String>>,
}

fn has_aggregate(expr: &Expr) -> bool {
    match expr {
        Expr::Function { name, args, .. } => {
            functions::is_aggregate(name) || args.iter().any(has_aggregate)
        }
        Expr::Unary { expr, .. } => has_aggregate(expr),
        Expr::Binary { left, right, .. } => has_aggregate(left) || has_aggregate(right),
        Expr::IsNull { expr, .. } => has_aggregate(expr),
        Expr::Between {
            expr, low, high, ..
        } => has_aggregate(expr) || has_aggregate(low) || has_aggregate(high),
        Expr::InList { expr, list, .. } => {
            has_aggregate(expr) || list.iter().any(has_aggregate)
        }
        Expr::Like { expr, pattern, .. } => has_aggregate(expr) || has_aggregate(pattern),
        Expr::Case {
            operand,
            branches,
            else_expr,
        } => {
            operand.as_deref().map_or(false, has_aggregate)
                || branches
                    .iter()
                    .any(|(when, then)| has_aggregate(when) || has_aggregate(then))
                || else_expr.as_deref().map_or(false, has_aggregate)
        }
        Expr::Cast { expr, .. } => has_aggregate(expr),
        _ => false,
    }
}

fn select_item_aggregates(item: &SelectItem) -> bool {
    match item {
        SelectItem::Expr { expr, .. } => has_aggregate(expr),
        _ => false,
    }
}

fn projection_layout(stmt: &SelectStmt, fields: &[Field]) -> DbResult<Layout> {
    let mut layout = Layout {
        names: Vec::new(),
        types: Vec::new(),
        aliases: Vec::new(),
    };
    for item in &stmt.projection {
        match item {
            SelectItem::Wildcard => {
                if fields.is_empty() {
                    return Err(DbError::Semantic(
                        "SELECT * requires a FROM clause".to_string(),
                    ));
                }
                for field in fields {
                    layout.names.push(field.name.clone());
                    layout.types.push(Some(field.data_type));
                    layout.aliases.push(None);
                }
            }
            SelectItem::QualifiedWildcard(table) => {
                let want = table.to_ascii_lowercase();
                let mut found = false;
                for field in fields {
                    if field.table == want {
                        found = true;
                        layout.names.push(field.name.clone());
                        layout.types.push(Some(field.data_type));
                        layout.aliases.push(None);
                    }
                }
                if !found {
                    return Err(DbError::Semantic(format!(
                        "unknown table or alias '{}'",
                        table
                    )));
                }
            }
            SelectItem::Expr { expr, alias } => {
                let name = alias.clone().unwrap_or_else(|| expr_label(expr));
                let data_type = match expr {
                    Expr::Column { table, name } => {
                        match resolve_column(fields, table.as_deref(), name) {
                            Ok(idx) => fields.get(idx).map(|field| field.data_type),
                            Err(_) => None,
                        }
                    }
                    _ => None,
                };
                layout.names.push(name);
                layout.types.push(data_type);
                layout.aliases.push(alias.clone());
            }
        }
    }
    Ok(layout)
}

fn project(stmt: &SelectStmt, ctx: &Ctx) -> DbResult<Vec<Value>> {
    let mut out = Vec::new();
    for item in &stmt.projection {
        match item {
            SelectItem::Wildcard => {
                if ctx.fields.is_empty() {
                    return Err(DbError::Semantic(
                        "SELECT * requires a FROM clause".to_string(),
                    ));
                }
                out.extend(ctx.row.iter().cloned());
            }
            SelectItem::QualifiedWildcard(table) => {
                let want = table.to_ascii_lowercase();
                let mut found = false;
                for (idx, field) in ctx.fields.iter().enumerate() {
                    if field.table == want {
                        found = true;
                        out.push(ctx.row.get(idx).cloned().unwrap_or(Value::Null));
                    }
                }
                if !found {
                    return Err(DbError::Semantic(format!(
                        "unknown table or alias '{}'",
                        table
                    )));
                }
            }
            SelectItem::Expr { expr, .. } => out.push(eval(expr, ctx)?),
        }
    }
    Ok(out)
}

fn values_equal(left: &[Value], right: &[Value]) -> bool {
    left.len() == right.len() && left.iter().zip(right.iter()).all(|(a, b)| a == b)
}

fn join_source(db: &Database, left: Source, join: &JoinClause) -> DbResult<Source> {
    let right = table_source(db, &join.table)?;
    let mut fields = left.fields.clone();
    fields.extend(right.fields.iter().cloned());
    let left_nulls = vec![Value::Null; left.fields.len()];
    let right_nulls = vec![Value::Null; right.fields.len()];
    let mut rows: Vec<Row> = Vec::new();
    match join.join_type {
        JoinType::Inner | JoinType::Cross => {
            for left_row in &left.rows {
                for right_row in &right.rows {
                    let mut combined = left_row.clone();
                    combined.extend(right_row.iter().cloned());
                    if join_matches(&fields, &combined, &join.on)? {
                        rows.push(combined);
                    }
                }
            }
        }
        JoinType::Left => {
            for left_row in &left.rows {
                let mut matched = false;
                for right_row in &right.rows {
                    let mut combined = left_row.clone();
                    combined.extend(right_row.iter().cloned());
                    if join_matches(&fields, &combined, &join.on)? {
                        matched = true;
                        rows.push(combined);
                    }
                }
                if !matched {
                    let mut combined = left_row.clone();
                    combined.extend(right_nulls.iter().cloned());
                    rows.push(combined);
                }
            }
        }
        JoinType::Right => {
            for right_row in &right.rows {
                let mut matched = false;
                for left_row in &left.rows {
                    let mut combined = left_row.clone();
                    combined.extend(right_row.iter().cloned());
                    if join_matches(&fields, &combined, &join.on)? {
                        matched = true;
                        rows.push(combined);
                    }
                }
                if !matched {
                    let mut combined = left_nulls.clone();
                    combined.extend(right_row.iter().cloned());
                    rows.push(combined);
                }
            }
        }
    }
    Ok(Source { fields, rows })
}

fn join_matches(fields: &[Field], row: &Row, on: &Option<Expr>) -> DbResult<bool> {
    match on {
        Some(expr) => {
            let ctx = Ctx {
                fields,
                row,
                group: None,
            };
            Ok(eval(expr, &ctx)?.truthy() == Some(true))
        }
        None => Ok(true),
    }
}

fn run_select(db: &Database, stmt: &SelectStmt) -> DbResult<QueryResult> {
    let mut source = match &stmt.from {
        Some(table_ref) => table_source(db, table_ref)?,
        None => Source {
            fields: Vec::new(),
            rows: vec![Vec::new()],
        },
    };
    for join in &stmt.joins {
        source = join_source(db, source, join)?;
    }

    let layout = projection_layout(stmt, &source.fields)?;

    let mut filtered: Vec<Row> = Vec::new();
    for row in &source.rows {
        let keep = match &stmt.filter {
            Some(filter) => {
                let ctx = Ctx {
                    fields: &source.fields,
                    row,
                    group: None,
                };
                eval(filter, &ctx)?.truthy() == Some(true)
            }
            None => true,
        };
        if keep {
            filtered.push(row.clone());
        }
    }

    let aggregated = !stmt.group_by.is_empty()
        || stmt.projection.iter().any(select_item_aggregates)
        || stmt.having.as_ref().map_or(false, |expr| has_aggregate(expr))
        || stmt
            .order_by
            .iter()
            .any(|item| has_aggregate(&item.expr));

    let mut records: Vec<OutRecord> = Vec::new();
    if aggregated {
        let mut groups: Vec<(Vec<Value>, Vec<Row>)> = Vec::new();
        if stmt.group_by.is_empty() {
            groups.push((Vec::new(), filtered.clone()));
        } else {
            for row in &filtered {
                let ctx = Ctx {
                    fields: &source.fields,
                    row,
                    group: None,
                };
                let mut key = Vec::with_capacity(stmt.group_by.len());
                for expr in &stmt.group_by {
                    key.push(eval(expr, &ctx)?);
                }
                match groups
                    .iter_mut()
                    .find(|(existing, _)| values_equal(existing, &key))
                {
                    Some((_, bucket)) => bucket.push(row.clone()),
                    None => groups.push((key, vec![row.clone()])),
                }
            }
        }
        for (_, bucket) in groups {
            let representative = match bucket.first() {
                Some(first) => first.clone(),
                None => vec![Value::Null; source.fields.len()],
            };
            let ctx = Ctx {
                fields: &source.fields,
                row: &representative,
                group: Some(&bucket),
            };
            if let Some(having) = &stmt.having {
                if eval(having, &ctx)?.truthy() != Some(true) {
                    continue;
                }
            }
            let projected = project(stmt, &ctx)?;
            records.push(OutRecord {
                projected,
                row: representative,
                group: bucket,
                aggregated: true,
            });
        }
    } else {
        for row in &filtered {
            let ctx = Ctx {
                fields: &source.fields,
                row,
                group: None,
            };
            if let Some(having) = &stmt.having {
                if eval(having, &ctx)?.truthy() != Some(true) {
                    continue;
                }
            }
            let projected = project(stmt, &ctx)?;
            records.push(OutRecord {
                projected,
                row: row.clone(),
                group: Vec::new(),
                aggregated: false,
            });
        }
    }

    if stmt.distinct {
        let mut unique: Vec<OutRecord> = Vec::new();
        for record in records {
            if !unique
                .iter()
                .any(|existing| values_equal(&existing.projected, &record.projected))
            {
                unique.push(record);
            }
        }
        records = unique;
    }

    if !stmt.order_by.is_empty() {
        let mut keys: Vec<Vec<Value>> = Vec::with_capacity(records.len());
        for record in &records {
            let mut record_keys = Vec::with_capacity(stmt.order_by.len());
            for item in &stmt.order_by {
                record_keys.push(order_key(item, record, &source.fields, &layout)?);
            }
            keys.push(record_keys);
        }
        let mut order: Vec<usize> = (0..records.len()).collect();
        let descending: Vec<bool> = stmt.order_by.iter().map(|item| item.descending).collect();
        order.sort_by(|&a, &b| {
            for (slot, desc) in descending.iter().enumerate() {
                let ordering = compare_for_sort(&keys[a][slot], &keys[b][slot], *desc);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            Ordering::Equal
        });
        records = order.into_iter().map(|idx| records[idx].clone()).collect();
    }

    let offset = stmt
        .offset
        .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
        .unwrap_or(0);
    let limit = stmt
        .limit
        .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
        .unwrap_or(usize::MAX);

    let rows: Vec<Row> = records
        .iter()
        .skip(offset)
        .take(limit)
        .map(|record| record.projected.clone())
        .collect();

    let column_types: Vec<String> = (0..layout.names.len())
        .map(|idx| match layout.types.get(idx).and_then(|kind| *kind) {
            Some(data_type) => data_type.name().to_string(),
            None => rows
                .iter()
                .filter_map(|row| row.get(idx))
                .find(|value| !value.is_null())
                .map(|value| value.type_name().to_string())
                .unwrap_or_else(|| "NULL".to_string()),
        })
        .collect();

    let mut result = QueryResult::select(layout.names, column_types, rows);
    result.plan = select_plan(db, stmt);
    Ok(result)
}

fn order_key(
    item: &crate::ast::OrderByItem,
    record: &OutRecord,
    fields: &[Field],
    layout: &Layout,
) -> DbResult<Value> {
    if let Expr::Literal(Value::Integer(position)) = &item.expr {
        if *position >= 1 && (*position as usize) <= record.projected.len() {
            return Ok(record.projected[(*position as usize) - 1].clone());
        }
        return Err(DbError::Semantic(format!(
            "ORDER BY position {} is out of range",
            position
        )));
    }
    if let Expr::Column { table: None, name } = &item.expr {
        if let Some(pos) = layout.aliases.iter().position(|alias| {
            alias
                .as_ref()
                .map_or(false, |alias| alias.eq_ignore_ascii_case(name))
        }) {
            return Ok(record.projected[pos].clone());
        }
    }
    let ctx = Ctx {
        fields,
        row: &record.row,
        group: if record.aggregated {
            Some(&record.group)
        } else {
            None
        },
    };
    eval(&item.expr, &ctx)
}

fn compare_for_sort(left: &Value, right: &Value, descending: bool) -> Ordering {
    match (left.is_null(), right.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let ordering = left.compare(right).unwrap_or(Ordering::Equal);
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        }
    }
}

// ---------------------------------------------------------------------------
// INSERT / UPDATE / DELETE
// ---------------------------------------------------------------------------

/// Canonical key for uniqueness checks; values are already coerced to the
/// column type, so equal variants compare bit for bit.
fn value_key(value: &Value) -> String {
    match value {
        Value::Null => "N".to_string(),
        Value::Integer(number) => format!("I{}", number),
        Value::Float(number) => format!("F{}", number),
        Value::Text(text) => format!("T{}", text),
        Value::Bool(flag) => format!("B{}", flag),
        Value::Timestamp(ms) => format!("M{}", ms),
    }
}

fn validate_table_rows(columns: &[Column], rows: &[Row]) -> DbResult<()> {
    for (idx, column) in columns.iter().enumerate() {
        let unique = column.primary_key || column.unique;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for row in rows {
            let value = match row.get(idx) {
                Some(value) => value,
                None => continue,
            };
            if value.is_null() {
                if !column.nullable || column.primary_key {
                    return Err(DbError::Constraint(format!(
                        "column '{}' cannot be NULL",
                        column.name
                    )));
                }
                continue;
            }
            if unique && !seen.insert(value_key(value)) {
                return Err(DbError::Constraint(format!(
                    "duplicate value in unique column '{}'",
                    column.name
                )));
            }
        }
    }
    Ok(())
}

fn column_index(columns: &[Column], table: &str, name: &str) -> DbResult<usize> {
    columns
        .iter()
        .position(|column| column.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            DbError::Semantic(format!("unknown column '{}' in table '{}'", name, table))
        })
}

fn run_insert(db: &mut Database, stmt: &InsertStmt) -> DbResult<QueryResult> {
    let (table_name, schema_columns, existing) = {
        let table = db.table(&stmt.table)?;
        (
            table.schema.name.clone(),
            table.schema.columns.clone(),
            table.rows.clone(),
        )
    };

    let targets: Vec<usize> = if stmt.columns.is_empty() {
        (0..schema_columns.len()).collect()
    } else {
        let mut out = Vec::with_capacity(stmt.columns.len());
        for name in &stmt.columns {
            let idx = column_index(&schema_columns, &table_name, name)?;
            if out.contains(&idx) {
                return Err(DbError::Semantic(format!(
                    "column '{}' is listed twice in INSERT",
                    name
                )));
            }
            out.push(idx);
        }
        out
    };

    let empty_fields: Vec<Field> = Vec::new();
    let empty_row: Row = Vec::new();
    let ctx = Ctx {
        fields: &empty_fields,
        row: &empty_row,
        group: None,
    };

    let mut inserted: Vec<Row> = Vec::with_capacity(stmt.values.len());
    for tuple in &stmt.values {
        if tuple.len() != targets.len() {
            return Err(DbError::Semantic(format!(
                "INSERT INTO {} expects {} value(s) per row, got {}",
                table_name,
                targets.len(),
                tuple.len()
            )));
        }
        let mut row: Vec<Value> = schema_columns
            .iter()
            .map(|column| column.default.clone().unwrap_or(Value::Null))
            .collect();
        for (slot, expr) in targets.iter().zip(tuple.iter()) {
            let value = eval(expr, &ctx)?;
            let column = &schema_columns[*slot];
            row[*slot] = value.coerce_to(column.data_type)?;
        }
        inserted.push(row);
    }

    let count = inserted.len();
    let mut candidate = existing;
    candidate.extend(inserted);
    validate_table_rows(&schema_columns, &candidate)?;
    {
        let table = db.table_mut(&stmt.table)?;
        table.rows = candidate;
    }
    db.stats_mut().rows_inserted += count as u64;

    Ok(QueryResult::affected(
        ResultKind::Mutation,
        count,
        format!("{} row(s) inserted into '{}'", count, table_name),
    ))
}

fn run_update(db: &mut Database, stmt: &UpdateStmt) -> DbResult<QueryResult> {
    let (table_name, schema_columns, fields, rows) = {
        let table = db.table(&stmt.table)?;
        (
            table.schema.name.clone(),
            table.schema.columns.clone(),
            fields_for(&table.schema.name, &table.schema),
            table.rows.clone(),
        )
    };

    let mut assignments: Vec<(usize, &Expr)> = Vec::with_capacity(stmt.assignments.len());
    for (column, expr) in &stmt.assignments {
        let idx = column_index(&schema_columns, &table_name, column)?;
        assignments.push((idx, expr));
    }

    let mut candidate = rows.clone();
    let mut affected = 0usize;
    for (row_index, row) in rows.iter().enumerate() {
        let ctx = Ctx {
            fields: &fields,
            row,
            group: None,
        };
        let keep = match &stmt.filter {
            Some(filter) => eval(filter, &ctx)?.truthy() == Some(true),
            None => true,
        };
        if !keep {
            continue;
        }
        let mut updated = row.clone();
        for (idx, expr) in &assignments {
            let value = eval(expr, &ctx)?;
            updated[*idx] = value.coerce_to(schema_columns[*idx].data_type)?;
        }
        candidate[row_index] = updated;
        affected += 1;
    }

    if affected == 0 {
        return Ok(QueryResult::affected(
            ResultKind::Mutation,
            0,
            format!("0 row(s) updated in '{}'", table_name),
        ));
    }

    validate_table_rows(&schema_columns, &candidate)?;
    {
        let table = db.table_mut(&stmt.table)?;
        table.rows = candidate;
    }
    db.stats_mut().rows_updated += affected as u64;

    Ok(QueryResult::affected(
        ResultKind::Mutation,
        affected,
        format!("{} row(s) updated in '{}'", affected, table_name),
    ))
}

fn run_delete(db: &mut Database, stmt: &DeleteStmt) -> DbResult<QueryResult> {
    let (table_name, fields, rows) = {
        let table = db.table(&stmt.table)?;
        (
            table.schema.name.clone(),
            fields_for(&table.schema.name, &table.schema),
            table.rows.clone(),
        )
    };

    let mut kept: Vec<Row> = Vec::with_capacity(rows.len());
    let mut removed = 0usize;
    for row in &rows {
        let ctx = Ctx {
            fields: &fields,
            row,
            group: None,
        };
        let matches = match &stmt.filter {
            Some(filter) => eval(filter, &ctx)?.truthy() == Some(true),
            None => true,
        };
        if matches {
            removed += 1;
        } else {
            kept.push(row.clone());
        }
    }

    if removed > 0 {
        let table = db.table_mut(&stmt.table)?;
        table.rows = kept;
        db.stats_mut().rows_deleted += removed as u64;
    }

    Ok(QueryResult::affected(
        ResultKind::Mutation,
        removed,
        format!("{} row(s) deleted from '{}'", removed, table_name),
    ))
}

// ---------------------------------------------------------------------------
// DDL and catalog statements
// ---------------------------------------------------------------------------

fn run_create_table(db: &mut Database, stmt: &CreateTableStmt) -> DbResult<QueryResult> {
    let empty_fields: Vec<Field> = Vec::new();
    let empty_row: Row = Vec::new();
    let ctx = Ctx {
        fields: &empty_fields,
        row: &empty_row,
        group: None,
    };
    let mut columns: Vec<Column> = Vec::with_capacity(stmt.columns.len());
    for def in &stmt.columns {
        let default = match &def.default {
            Some(expr) => Some(eval(expr, &ctx)?.coerce_to(def.data_type)?),
            None => None,
        };
        columns.push(Column {
            name: def.name.clone(),
            data_type: def.data_type,
            nullable: def.nullable && !def.primary_key,
            primary_key: def.primary_key,
            unique: def.unique || def.primary_key,
            default,
        });
    }
    let schema = TableSchema {
        name: stmt.name.clone(),
        columns,
    };
    db.create_table(schema, stmt.if_not_exists)
}

fn show_tables(db: &Database) -> QueryResult {
    let rows: Vec<Row> = db
        .tables_sorted()
        .iter()
        .map(|table| {
            vec![
                Value::Text(table.schema.name.clone()),
                Value::Integer(table.rows.len() as i64),
            ]
        })
        .collect();
    QueryResult::select(
        vec!["table".to_string(), "rows".to_string()],
        vec!["TEXT".to_string(), "INTEGER".to_string()],
        rows,
    )
}

fn describe(db: &Database, name: &str) -> DbResult<QueryResult> {
    let table = db.table(name)?;
    let rows: Vec<Row> = table
        .schema
        .columns
        .iter()
        .map(|column| {
            vec![
                Value::Text(column.name.clone()),
                Value::Text(column.data_type.name().to_string()),
                Value::Bool(column.nullable),
                Value::Bool(column.primary_key),
                Value::Bool(column.unique),
                column.default.clone().unwrap_or(Value::Null),
            ]
        })
        .collect();
    Ok(QueryResult::select(
        vec![
            "column".to_string(),
            "type".to_string(),
            "nullable".to_string(),
            "primary_key".to_string(),
            "unique".to_string(),
            "default".to_string(),
        ],
        vec![
            "TEXT".to_string(),
            "TEXT".to_string(),
            "BOOLEAN".to_string(),
            "BOOLEAN".to_string(),
            "BOOLEAN".to_string(),
            "TEXT".to_string(),
        ],
        rows,
    ))
}

fn show_functions() -> QueryResult {
    let rows: Vec<Row> = functions::catalog()
        .iter()
        .map(|function| {
            vec![
                Value::Text(function.name.to_string()),
                Value::Text(function.kind.to_string()),
                Value::Text(function.signature.to_string()),
                Value::Text(function.description.to_string()),
            ]
        })
        .collect();
    QueryResult::select(
        vec![
            "name".to_string(),
            "kind".to_string(),
            "signature".to_string(),
            "description".to_string(),
        ],
        vec![
            "TEXT".to_string(),
            "TEXT".to_string(),
            "TEXT".to_string(),
            "TEXT".to_string(),
        ],
        rows,
    )
}

// ---------------------------------------------------------------------------
// Plans
// ---------------------------------------------------------------------------

fn plan_lines(db: &Database, stmt: &Statement) -> DbResult<Vec<String>> {
    match stmt {
        Statement::Select(select) => Ok(select_plan(db, select)),
        Statement::Insert(insert) => Ok(vec![format!(
            "INSERT INTO {} ({} row(s) of {})",
            insert.table.to_ascii_lowercase(),
            insert.values.len(),
            if insert.columns.is_empty() {
                "all columns".to_string()
            } else {
                insert.columns.join(", ")
            }
        )]),
        Statement::Update(update) => {
            let mut lines = vec![format!("UPDATE {}", update.table.to_ascii_lowercase())];
            lines.push(format!(
                "SET {}",
                update
                    .assignments
                    .iter()
                    .map(|(column, expr)| format!("{} = {}", column, expr_label(expr)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            if let Some(filter) = &update.filter {
                lines.push(format!("FILTER {}", expr_label(filter)));
            }
            Ok(lines)
        }
        Statement::Delete(delete) => {
            let mut lines = vec![format!("DELETE FROM {}", delete.table.to_ascii_lowercase())];
            if let Some(filter) = &delete.filter {
                lines.push(format!("FILTER {}", expr_label(filter)));
            }
            Ok(lines)
        }
        Statement::CreateTable(create) => Ok(vec![format!(
            "CREATE TABLE {}{} ({} column(s))",
            if create.if_not_exists { "IF NOT EXISTS " } else { "" },
            create.name.to_ascii_lowercase(),
            create.columns.len()
        )]),
        Statement::DropTable { name, if_exists } => Ok(vec![format!(
            "DROP TABLE {}{}",
            if *if_exists { "IF EXISTS " } else { "" },
            name.to_ascii_lowercase()
        )]),
        Statement::Truncate { table } => Ok(vec![format!("TRUNCATE {}", table.to_ascii_lowercase())]),
        Statement::CreateIndex {
            name,
            table,
            column,
            unique,
        } => Ok(vec![format!(
            "CREATE {}INDEX {} ON {} ({})",
            if *unique { "UNIQUE " } else { "" },
            name.to_ascii_lowercase(),
            table.to_ascii_lowercase(),
            column
        )]),
        Statement::DropIndex { name, if_exists } => Ok(vec![format!(
            "DROP INDEX {}{}",
            if *if_exists { "IF EXISTS " } else { "" },
            name.to_ascii_lowercase()
        )]),
        Statement::ShowTables => Ok(vec!["SHOW TABLES".to_string()]),
        Statement::Describe { table } => {
            Ok(vec![format!("DESCRIBE {}", table.to_ascii_lowercase())])
        }
        Statement::ShowFunctions => Ok(vec!["SHOW FUNCTIONS".to_string()]),
        Statement::Explain(inner) => {
            let mut lines = vec!["EXPLAIN".to_string()];
            lines.extend(plan_lines(db, inner)?);
            Ok(lines)
        }
        Statement::Begin => Ok(vec!["BEGIN".to_string()]),
        Statement::Commit => Ok(vec!["COMMIT".to_string()]),
        Statement::Rollback => Ok(vec!["ROLLBACK".to_string()]),
    }
}

fn select_plan(db: &Database, stmt: &SelectStmt) -> Vec<String> {
    let mut plan: Vec<String> = Vec::new();
    match &stmt.from {
        Some(table_ref) => {
            let rows = db
                .table(&table_ref.name)
                .map(|table| table.rows.len())
                .unwrap_or(0);
            plan.push(format!(
                "TABLE SCAN {} ({} row(s))",
                table_ref.name.to_ascii_lowercase(),
                rows
            ));
        }
        None => plan.push("CONSTANT ROW".to_string()),
    }
    for join in &stmt.joins {
        let kind = match join.join_type {
            JoinType::Inner => "INNER",
            JoinType::Left => "LEFT",
            JoinType::Right => "RIGHT",
            JoinType::Cross => "CROSS",
        };
        let rows = db
            .table(&join.table.name)
            .map(|table| table.rows.len())
            .unwrap_or(0);
        plan.push(format!(
            "{} JOIN {} ({} row(s))",
            kind,
            join.table.name.to_ascii_lowercase(),
            rows
        ));
        if let Some(on) = &join.on {
            plan.push(format!("  ON {}", expr_label(on)));
        }
    }
    if let Some(filter) = &stmt.filter {
        plan.push(format!("FILTER {}", expr_label(filter)));
    }
    if !stmt.group_by.is_empty() {
        plan.push(format!(
            "GROUP BY {}",
            stmt.group_by
                .iter()
                .map(expr_label)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(having) = &stmt.having {
        plan.push(format!("HAVING {}", expr_label(having)));
    }
    if stmt.distinct {
        plan.push("DISTINCT".to_string());
    }
    if !stmt.order_by.is_empty() {
        plan.push(format!(
            "SORT {}",
            stmt.order_by
                .iter()
                .map(|item| format!(
                    "{} {}",
                    expr_label(&item.expr),
                    if item.descending { "DESC" } else { "ASC" }
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(limit) = stmt.limit {
        plan.push(format!("LIMIT {}", limit));
    }
    if let Some(offset) = stmt.offset {
        plan.push(format!("OFFSET {}", offset));
    }
    plan.push(format!("PROJECT {} column(s)", stmt.projection.len()));
    plan
}

// ---------------------------------------------------------------------------
// Expression labels (column headers for unaliased projections)
// ---------------------------------------------------------------------------

fn binary_symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Concat => "||",
        BinaryOp::Eq => "=",
        BinaryOp::NotEq => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::LtEq => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::GtEq => ">=",
        BinaryOp::And => "AND",
        BinaryOp::Or => "OR",
    }
}

fn unary_symbol(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Neg => "-",
        UnaryOp::Plus => "+",
        UnaryOp::Not => "NOT ",
    }
}

fn expr_label(expr: &Expr) -> String {
    match expr {
        Expr::Literal(value) => match value {
            Value::Text(text) => format!("'{}'", text),
            other => other.display(),
        },
        Expr::Column { table, name } => match table {
            Some(qualifier) => format!("{}.{}", qualifier, name),
            None => name.clone(),
        },
        Expr::Star => "*".to_string(),
        Expr::Unary { op, expr } => format!("{}{}", unary_symbol(*op), expr_label(expr)),
        Expr::Binary { left, op, right } => {
            format!(
                "{} {} {}",
                expr_label(left),
                binary_symbol(*op),
                expr_label(right)
            )
        }
        Expr::IsNull { expr, negated } => format!(
            "{} IS {}NULL",
            expr_label(expr),
            if *negated { "NOT " } else { "" }
        ),
        Expr::Between {
            expr,
            low,
            high,
            negated,
        } => format!(
            "{} {}BETWEEN {} AND {}",
            expr_label(expr),
            if *negated { "NOT " } else { "" },
            expr_label(low),
            expr_label(high)
        ),
        Expr::InList { expr, negated, .. } => format!(
            "{} {}IN (...)",
            expr_label(expr),
            if *negated { "NOT " } else { "" }
        ),
        Expr::Like {
            expr,
            pattern,
            negated,
        } => format!(
            "{} {}LIKE {}",
            expr_label(expr),
            if *negated { "NOT " } else { "" },
            expr_label(pattern)
        ),
        Expr::Function { name, args, .. } => format!(
            "{}({})",
            name.to_ascii_uppercase(),
            args.iter().map(expr_label).collect::<Vec<_>>().join(", ")
        ),
        Expr::Case { .. } => "CASE".to_string(),
        Expr::Cast { expr, to } => format!("CAST({} AS {})", expr_label(expr), to.name()),
    }
}
