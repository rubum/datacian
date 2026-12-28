//! Datacql recursive-descent parser.
//!
//! Consumes the flat token stream produced by [`crate::lexer::tokenize`] and
//! builds the frozen AST from `crate::ast`. Every diagnostic is a
//! [`DbError::Parse`] carrying the offending token's 1-based line and column so
//! the CLI, the HTTP API and the workbench can point at the exact spot.
//!
//! The parser is pure `std`, contains no `unsafe`, and never panics on
//! user-reachable input: every failure is returned as a `DbError`.

use crate::ast::{
    BinaryOp, ColumnDef, CreateTableStmt, DeleteStmt, Expr, InsertStmt, JoinClause, JoinType,
    OrderByItem, SelectItem, SelectStmt, Statement, TableRef, Token, TokenKind, UnaryOp,
    UpdateStmt, RESERVED_KEYWORDS,
};
use crate::lexer;
use crate::types::{DataType, DbError, DbResult, Value};

/// Parses a Datacql script (one or more `;`-separated statements).
pub fn parse(sql: &str) -> DbResult<Vec<Statement>> {
    let tokens = lexer::tokenize(sql)?;
    parse_from_tokens(&tokens)
}

/// Parses statements from an already tokenized stream.
pub fn parse_from_tokens(tokens: &[Token]) -> DbResult<Vec<Statement>> {
    let mut parser = Parser::new(tokens);
    parser.parse_script()
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Parser { tokens, pos: 0 }
    }

    // -----------------------------------------------------------------
    // Token access
    // -----------------------------------------------------------------

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn peek_at(&self, offset: usize) -> Option<&'a Token> {
        self.tokens.get(self.pos + offset)
    }

    fn at_end(&self) -> bool {
        match self.peek() {
            None => true,
            Some(token) => matches!(token.kind, TokenKind::Eof),
        }
    }

    fn is_kw(&self, keyword: &str) -> bool {
        match self.peek() {
            Some(token) => token.is_keyword(keyword),
            None => false,
        }
    }

    fn is_kw_at(&self, offset: usize, keyword: &str) -> bool {
        match self.peek_at(offset) {
            Some(token) => token.is_keyword(keyword),
            None => false,
        }
    }

    fn eat_kw(&mut self, keyword: &str) -> bool {
        if self.is_kw(keyword) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_kw(&mut self, keyword: &str) -> DbResult<()> {
        if self.eat_kw(keyword) {
            Ok(())
        } else {
            self.error(format!("expected {}", keyword))
        }
    }

    fn is_sym(&self, symbol: &str) -> bool {
        match self.peek() {
            Some(token) => token.is_symbol(symbol),
            None => false,
        }
    }

    fn is_sym_at(&self, offset: usize, symbol: &str) -> bool {
        match self.peek_at(offset) {
            Some(token) => token.is_symbol(symbol),
            None => false,
        }
    }

    fn eat_sym(&mut self, symbol: &str) -> bool {
        if self.is_sym(symbol) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, symbol: &str) -> DbResult<()> {
        if self.eat_sym(symbol) {
            Ok(())
        } else {
            self.error(format!("expected '{}'", symbol))
        }
    }

    fn peek_symbol(&self) -> Option<&'a str> {
        match self.peek() {
            Some(token) => match &token.kind {
                TokenKind::Symbol(symbol) => Some(symbol.as_str()),
                _ => None,
            },
            None => None,
        }
    }

    fn error<T>(&self, message: impl Into<String>) -> DbResult<T> {
        let (line, column) = match self.peek() {
            Some(token) => (token.line, token.column),
            None => (1, 1),
        };
        Err(DbError::Parse(format!(
            "{} at line {}, column {}",
            message.into(),
            line,
            column
        )))
    }

    // -----------------------------------------------------------------
    // Identifiers
    // -----------------------------------------------------------------

    fn parse_ident(&mut self) -> DbResult<String> {
        let token = match self.peek() {
            Some(token) => token.clone(),
            None => return self.error("expected an identifier"),
        };
        match &token.kind {
            TokenKind::Word(word) => {
                if is_reserved(word) {
                    return self.error(format!("unexpected keyword '{}'", word));
                }
                self.pos += 1;
                Ok(word.clone())
            }
            TokenKind::QuotedIdent(name) => {
                if name.is_empty() {
                    return self.error("identifier cannot be empty");
                }
                self.pos += 1;
                Ok(name.clone())
            }
            _ => self.error("expected an identifier"),
        }
    }

    /// Optional `[AS] alias`, never crossing into a reserved keyword.
    fn parse_optional_alias(&mut self) -> DbResult<Option<String>> {
        if self.eat_kw("AS") {
            return Ok(Some(self.parse_ident()?));
        }
        let token = match self.peek() {
            Some(token) => token.clone(),
            None => return Ok(None),
        };
        match &token.kind {
            TokenKind::Word(word) => {
                if is_reserved(word) {
                    Ok(None)
                } else {
                    let name = word.clone();
                    self.pos += 1;
                    Ok(Some(name))
                }
            }
            TokenKind::QuotedIdent(name) => {
                let name = name.clone();
                self.pos += 1;
                Ok(Some(name))
            }
            _ => Ok(None),
        }
    }

    // -----------------------------------------------------------------
    // Scripts
    // -----------------------------------------------------------------

    fn parse_script(&mut self) -> DbResult<Vec<Statement>> {
        let mut statements: Vec<Statement> = Vec::new();
        loop {
            while self.eat_sym(";") {}
            if self.at_end() {
                break;
            }
            let statement = self.parse_statement()?;
            statements.push(statement);
            if self.eat_sym(";") {
                continue;
            }
            if self.at_end() {
                break;
            }
            return self.error("expected ';' after statement");
        }
        Ok(statements)
    }

    fn parse_statement(&mut self) -> DbResult<Statement> {
        let token = match self.peek() {
            Some(token) => token.clone(),
            None => return self.error("expected a statement"),
        };
        let word = match &token.kind {
            TokenKind::Word(word) => word.to_ascii_uppercase(),
            _ => return self.error("expected a statement keyword"),
        };
        match word.as_str() {
            "SELECT" => Ok(Statement::Select(self.parse_select()?)),
            "INSERT" => Ok(Statement::Insert(self.parse_insert()?)),
            "UPDATE" => Ok(Statement::Update(self.parse_update()?)),
            "DELETE" => Ok(Statement::Delete(self.parse_delete()?)),
            "CREATE" => self.parse_create(),
            "DROP" => self.parse_drop(),
            "TRUNCATE" => {
                self.pos += 1;
                let _ = self.eat_kw("TABLE");
                let table = self.parse_ident()?;
                Ok(Statement::Truncate { table })
            }
            "SHOW" => {
                self.pos += 1;
                if self.eat_kw("TABLES") {
                    Ok(Statement::ShowTables)
                } else if self.eat_kw("FUNCTIONS") {
                    Ok(Statement::ShowFunctions)
                } else {
                    self.error("expected TABLES or FUNCTIONS after SHOW")
                }
            }
            "DESCRIBE" => {
                self.pos += 1;
                let table = self.parse_ident()?;
                Ok(Statement::Describe { table })
            }
            "EXPLAIN" => {
                self.pos += 1;
                let inner = self.parse_statement()?;
                Ok(Statement::Explain(Box::new(inner)))
            }
            "BEGIN" => {
                self.pos += 1;
                let _ = self.eat_kw("TRANSACTION");
                Ok(Statement::Begin)
            }
            "COMMIT" => {
                self.pos += 1;
                let _ = self.eat_kw("TRANSACTION");
                Ok(Statement::Commit)
            }
            "ROLLBACK" => {
                self.pos += 1;
                let _ = self.eat_kw("TRANSACTION");
                Ok(Statement::Rollback)
            }
            other => self.error(format!("unexpected statement keyword '{}'", other)),
        }
    }

    // -----------------------------------------------------------------
    // SELECT
    // -----------------------------------------------------------------

    fn parse_select(&mut self) -> DbResult<SelectStmt> {
        self.expect_kw("SELECT")?;
        let distinct = self.eat_kw("DISTINCT");

        let mut projection: Vec<SelectItem> = Vec::new();
        loop {
            projection.push(self.parse_select_item()?);
            if !self.eat_sym(",") {
                break;
            }
        }

        let from = if self.eat_kw("FROM") {
            Some(self.parse_table_ref()?)
        } else {
            None
        };

        let mut joins: Vec<JoinClause> = Vec::new();
        while let Some(join) = self.parse_join()? {
            joins.push(join);
        }

        let filter = if self.eat_kw("WHERE") {
            Some(self.parse_expr()?)
        } else {
            None
        };

        let mut group_by: Vec<Expr> = Vec::new();
        if self.eat_kw("GROUP") {
            self.expect_kw("BY")?;
            loop {
                group_by.push(self.parse_expr()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
        }

        let having = if self.eat_kw("HAVING") {
            Some(self.parse_expr()?)
        } else {
            None
        };

        let mut order_by: Vec<OrderByItem> = Vec::new();
        if self.eat_kw("ORDER") {
            self.expect_kw("BY")?;
            loop {
                let expr = self.parse_expr()?;
                let descending = if self.eat_kw("DESC") {
                    true
                } else {
                    let _ = self.eat_kw("ASC");
                    false
                };
                order_by.push(OrderByItem { expr, descending });
                if !self.eat_sym(",") {
                    break;
                }
            }
        }

        let limit = if self.eat_kw("LIMIT") {
            Some(self.parse_u64()?)
        } else {
            None
        };
        let offset = if self.eat_kw("OFFSET") {
            Some(self.parse_u64()?)
        } else {
            None
        };

        Ok(SelectStmt {
            distinct,
            projection,
            from,
            joins,
            filter,
            group_by,
            having,
            order_by,
            limit,
            offset,
        })
    }

    fn parse_select_item(&mut self) -> DbResult<SelectItem> {
        if self.eat_sym("*") {
            return Ok(SelectItem::Wildcard);
        }
        if self.is_qualified_wildcard() {
            let name = self.parse_ident()?;
            self.expect_sym(".")?;
            self.expect_sym("*")?;
            return Ok(SelectItem::QualifiedWildcard(name));
        }
        let expr = self.parse_expr()?;
        let alias = self.parse_optional_alias()?;
        Ok(SelectItem::Expr { expr, alias })
    }

    fn is_qualified_wildcard(&self) -> bool {
        let first_is_ident = match self.peek() {
            Some(token) => matches!(token.kind, TokenKind::Word(_) | TokenKind::QuotedIdent(_)),
            None => false,
        };
        first_is_ident && self.is_sym_at(1, ".") && self.is_sym_at(2, "*")
    }

    fn parse_table_ref(&mut self) -> DbResult<TableRef> {
        let name = self.parse_ident()?;
        let alias = self.parse_optional_alias()?;
        Ok(TableRef { name, alias })
    }

    fn parse_join(&mut self) -> DbResult<Option<JoinClause>> {
        let join_type = if self.is_kw("JOIN") {
            self.pos += 1;
            JoinType::Inner
        } else if self.is_kw("INNER") {
            self.pos += 1;
            self.expect_kw("JOIN")?;
            JoinType::Inner
        } else if self.is_kw("LEFT") {
            self.pos += 1;
            let _ = self.eat_kw("OUTER");
            self.expect_kw("JOIN")?;
            JoinType::Left
        } else if self.is_kw("RIGHT") {
            self.pos += 1;
            let _ = self.eat_kw("OUTER");
            self.expect_kw("JOIN")?;
            JoinType::Right
        } else if self.is_kw("CROSS") {
            self.pos += 1;
            self.expect_kw("JOIN")?;
            JoinType::Cross
        } else if self.eat_sym(",") {
            // `FROM a, b` is an implicit cross join.
            let table = self.parse_table_ref()?;
            return Ok(Some(JoinClause {
                join_type: JoinType::Cross,
                table,
                on: None,
            }));
        } else {
            return Ok(None);
        };

        let table = self.parse_table_ref()?;
        let on = if self.eat_kw("ON") {
            Some(self.parse_expr()?)
        } else {
            None
        };
        if join_type == JoinType::Cross && on.is_some() {
            return self.error("CROSS JOIN does not accept an ON clause");
        }
        Ok(Some(JoinClause {
            join_type,
            table,
            on,
        }))
    }

    fn parse_u64(&mut self) -> DbResult<u64> {
        let token = match self.peek() {
            Some(token) => token.clone(),
            None => return self.error("expected a non-negative integer"),
        };
        match &token.kind {
            TokenKind::Number(raw) => {
                let parsed = raw.parse::<u64>();
                match parsed {
                    Ok(value) => {
                        self.pos += 1;
                        Ok(value)
                    }
                    Err(_) => self.error(format!("expected a non-negative integer, found '{}'", raw)),
                }
            }
            _ => self.error("expected a non-negative integer"),
        }
    }

    // -----------------------------------------------------------------
    // INSERT / UPDATE / DELETE
    // -----------------------------------------------------------------

    fn parse_insert(&mut self) -> DbResult<InsertStmt> {
        self.expect_kw("INSERT")?;
        self.expect_kw("INTO")?;
        let table = self.parse_ident()?;

        let mut columns: Vec<String> = Vec::new();
        if self.eat_sym("(") {
            loop {
                columns.push(self.parse_ident()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
        }

        self.expect_kw("VALUES")?;
        let mut values: Vec<Vec<Expr>> = Vec::new();
        loop {
            self.expect_sym("(")?;
            let mut row: Vec<Expr> = Vec::new();
            if !self.is_sym(")") {
                loop {
                    row.push(self.parse_expr()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
            }
            self.expect_sym(")")?;
            values.push(row);
            if !self.eat_sym(",") {
                break;
            }
        }

        Ok(InsertStmt {
            table,
            columns,
            values,
        })
    }

    fn parse_update(&mut self) -> DbResult<UpdateStmt> {
        self.expect_kw("UPDATE")?;
        let table = self.parse_ident()?;
        self.expect_kw("SET")?;
        let mut assignments: Vec<(String, Expr)> = Vec::new();
        loop {
            let column = self.parse_ident()?;
            self.expect_sym("=")?;
            let value = self.parse_expr()?;
            assignments.push((column, value));
            if !self.eat_sym(",") {
                break;
            }
        }
        let filter = if self.eat_kw("WHERE") {
            Some(self.parse_expr()?)
        } else {
            None
        };
        Ok(UpdateStmt {
            table,
            assignments,
            filter,
        })
    }

    fn parse_delete(&mut self) -> DbResult<DeleteStmt> {
        self.expect_kw("DELETE")?;
        self.expect_kw("FROM")?;
        let table = self.parse_ident()?;
        let filter = if self.eat_kw("WHERE") {
            Some(self.parse_expr()?)
        } else {
            None
        };
        Ok(DeleteStmt { table, filter })
    }

    // -----------------------------------------------------------------
    // DDL
    // -----------------------------------------------------------------

    fn parse_create(&mut self) -> DbResult<Statement> {
        self.expect_kw("CREATE")?;
        let unique = self.eat_kw("UNIQUE");

        if self.eat_kw("TABLE") {
            if unique {
                return self.error("UNIQUE is not valid before TABLE");
            }
            let if_not_exists = self.parse_if_clause("NOT")?;
            let name = self.parse_ident()?;
            self.expect_sym("(")?;
            let mut columns: Vec<ColumnDef> = Vec::new();
            loop {
                columns.push(self.parse_column_def()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            return Ok(Statement::CreateTable(CreateTableStmt {
                name,
                columns,
                if_not_exists,
            }));
        }

        if self.eat_kw("INDEX") {
            let name = self.parse_ident()?;
            self.expect_kw("ON")?;
            let table = self.parse_ident()?;
            self.expect_sym("(")?;
            let column = self.parse_ident()?;
            self.expect_sym(")")?;
            return Ok(Statement::CreateIndex {
                name,
                table,
                column,
                unique,
            });
        }

        self.error("expected TABLE or INDEX after CREATE")
    }

    /// Parses `IF NOT EXISTS` (middle = `"NOT"`) or `IF EXISTS` (middle = `""`).
    fn parse_if_clause(&mut self, middle: &str) -> DbResult<bool> {
        if !self.is_kw("IF") {
            return Ok(false);
        }
        self.pos += 1;
        if !middle.is_empty() {
            self.expect_kw(middle)?;
        }
        self.expect_kw("EXISTS")?;
        Ok(true)
    }

    fn parse_column_def(&mut self) -> DbResult<ColumnDef> {
        let name = self.parse_ident()?;
        let type_token = match self.peek() {
            Some(token) => token.clone(),
            None => return self.error(format!("expected a type for column '{}'", name)),
        };
        let type_name = match &type_token.kind {
            TokenKind::Word(word) => word.clone(),
            _ => return self.error(format!("expected a type for column '{}'", name)),
        };
        self.pos += 1;
        self.skip_type_arguments()?;
        let data_type = match DataType::from_name(&type_name) {
            Some(data_type) => data_type,
            None => return self.error(format!("unknown column type '{}'", type_name)),
        };

        let mut nullable = true;
        let mut primary_key = false;
        let mut unique = false;
        let mut default: Option<Expr> = None;

        loop {
            if self.is_kw("PRIMARY") {
                self.pos += 1;
                self.expect_kw("KEY")?;
                primary_key = true;
                nullable = false;
            } else if self.is_kw("NOT") {
                self.pos += 1;
                self.expect_kw("NULL")?;
                nullable = false;
            } else if self.eat_kw("NULL") {
                nullable = true;
            } else if self.eat_kw("UNIQUE") {
                unique = true;
            } else if self.eat_kw("DEFAULT") {
                default = Some(self.parse_expr()?);
            } else if self.is_kw("AUTOINCREMENT") || self.is_kw("AUTO_INCREMENT") {
                self.pos += 1;
            } else {
                break;
            }
        }

        Ok(ColumnDef {
            name,
            data_type,
            nullable,
            primary_key,
            unique,
            default,
        })
    }

    /// Skips an optional `(...)` argument list on a type name such as
    /// `VARCHAR(40)` or `DECIMAL(10, 2)`.
    fn skip_type_arguments(&mut self) -> DbResult<()> {
        if !self.is_sym("(") {
            return Ok(());
        }
        self.pos += 1;
        let mut depth = 1u32;
        while depth > 0 {
            match self.peek() {
                Some(token) => {
                    self.pos += 1;
                    match &token.kind {
                        TokenKind::Symbol(symbol) if symbol == "(" => {
                            depth = depth.saturating_add(1)
                        }
                        TokenKind::Symbol(symbol) if symbol == ")" => depth -= 1,
                        TokenKind::Eof => return self.error("unterminated type arguments"),
                        _ => {}
                    }
                }
                None => return self.error("unterminated type arguments"),
            }
        }
        Ok(())
    }

    fn parse_drop(&mut self) -> DbResult<Statement> {
        self.expect_kw("DROP")?;
        if self.eat_kw("TABLE") {
            let if_exists = self.parse_if_clause("")?;
            let name = self.parse_ident()?;
            Ok(Statement::DropTable { name, if_exists })
        } else if self.eat_kw("INDEX") {
            let if_exists = self.parse_if_clause("")?;
            let name = self.parse_ident()?;
            Ok(Statement::DropIndex { name, if_exists })
        } else {
            self.error("expected TABLE or INDEX after DROP")
        }
    }

    // -----------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------

    fn parse_expr(&mut self) -> DbResult<Expr> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> DbResult<Expr> {
        let mut left = self.parse_and()?;
        while self.eat_kw("OR") {
            let right = self.parse_and()?;
            left = Expr::Binary {
                left: Box::new(left),
                op: BinaryOp::Or,
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> DbResult<Expr> {
        let mut left = self.parse_not()?;
        while self.eat_kw("AND") {
            let right = self.parse_not()?;
            left = Expr::Binary {
                left: Box::new(left),
                op: BinaryOp::And,
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> DbResult<Expr> {
        if self.eat_kw("NOT") {
            let expr = self.parse_not()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(expr),
            });
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> DbResult<Expr> {
        let mut left = self.parse_additive()?;
        loop {
            if self.eat_kw("IS") {
                let negated = self.eat_kw("NOT");
                self.expect_kw("NULL")?;
                left = Expr::IsNull {
                    expr: Box::new(left),
                    negated,
                };
                continue;
            }

            let negated = self.is_kw("NOT")
                && (self.is_kw_at(1, "BETWEEN") || self.is_kw_at(1, "IN") || self.is_kw_at(1, "LIKE"));
            if negated {
                self.pos += 1;
            }

            if self.eat_kw("BETWEEN") {
                let low = self.parse_additive()?;
                self.expect_kw("AND")?;
                let high = self.parse_additive()?;
                left = Expr::Between {
                    expr: Box::new(left),
                    low: Box::new(low),
                    high: Box::new(high),
                    negated,
                };
                continue;
            }

            if self.eat_kw("IN") {
                self.expect_sym("(")?;
                let mut list: Vec<Expr> = Vec::new();
                if !self.is_sym(")") {
                    loop {
                        list.push(self.parse_expr()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                }
                self.expect_sym(")")?;
                left = Expr::InList {
                    expr: Box::new(left),
                    list,
                    negated,
                };
                continue;
            }

            if self.eat_kw("LIKE") {
                let pattern = self.parse_additive()?;
                left = Expr::Like {
                    expr: Box::new(left),
                    pattern: Box::new(pattern),
                    negated,
                };
                continue;
            }

            if negated {
                return self.error("expected BETWEEN, IN or LIKE after NOT");
            }

            let op = match self.peek_symbol() {
                Some("<=") => Some(BinaryOp::LtEq),
                Some(">=") => Some(BinaryOp::GtEq),
                Some("<>") | Some("!=") => Some(BinaryOp::NotEq),
                Some("=") => Some(BinaryOp::Eq),
                Some("<") => Some(BinaryOp::Lt),
                Some(">") => Some(BinaryOp::Gt),
                _ => None,
            };
            match op {
                Some(op) => {
                    self.pos += 1;
                    let right = self.parse_additive()?;
                    left = Expr::Binary {
                        left: Box::new(left),
                        op,
                        right: Box::new(right),
                    };
                }
                None => break,
            }
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> DbResult<Expr> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = if self.eat_sym("+") {
                BinaryOp::Add
            } else if self.eat_sym("-") {
                BinaryOp::Sub
            } else if self.eat_sym("||") {
                BinaryOp::Concat
            } else {
                break;
            };
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                left: Box::new(left),
                op,
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> DbResult<Expr> {
        let mut left = self.parse_unary()?;
        loop {
            let op = if self.eat_sym("*") {
                BinaryOp::Mul
            } else if self.eat_sym("/") {
                BinaryOp::Div
            } else if self.eat_sym("%") {
                BinaryOp::Mod
            } else {
                break;
            };
            let right = self.parse_unary()?;
            left = Expr::Binary {
                left: Box::new(left),
                op,
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> DbResult<Expr> {
        if self.eat_sym("-") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(expr),
            });
        }
        if self.eat_sym("+") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Plus,
                expr: Box::new(expr),
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> DbResult<Expr> {
        let token = match self.peek() {
            Some(token) => token.clone(),
            None => return self.error("expected an expression"),
        };
        match &token.kind {
            TokenKind::Number(raw) => {
                self.pos += 1;
                match number_literal(raw) {
                    Ok(value) => Ok(Expr::Literal(value)),
                    Err(message) => Err(DbError::Parse(format!(
                        "{} at line {}, column {}",
                        message, token.line, token.column
                    ))),
                }
            }
            TokenKind::StringLit(text) => {
                self.pos += 1;
                Ok(Expr::Literal(Value::Text(text.clone())))
            }
            TokenKind::QuotedIdent(name) => {
                let name = name.clone();
                self.pos += 1;
                if self.eat_sym(".") {
                    let column = self.parse_ident()?;
                    Ok(Expr::Column {
                        table: Some(name),
                        name: column,
                    })
                } else {
                    Ok(Expr::Column { table: None, name })
                }
            }
            TokenKind::Symbol(symbol) if symbol == "(" => {
                self.pos += 1;
                let expr = self.parse_expr()?;
                self.expect_sym(")")?;
                Ok(expr)
            }
            TokenKind::Symbol(symbol) if symbol == "*" => {
                self.pos += 1;
                Ok(Expr::Star)
            }
            TokenKind::Word(word) => {
                let upper = word.to_ascii_uppercase();
                match upper.as_str() {
                    "NULL" => {
                        self.pos += 1;
                        Ok(Expr::Literal(Value::Null))
                    }
                    "TRUE" => {
                        self.pos += 1;
                        Ok(Expr::Literal(Value::Bool(true)))
                    }
                    "FALSE" => {
                        self.pos += 1;
                        Ok(Expr::Literal(Value::Bool(false)))
                    }
                    "CASE" => self.parse_case(),
                    "CAST" => self.parse_cast(),
                    _ => {
                        if self.is_sym_at(1, "(") {
                            let name = word.clone();
                            self.pos += 1;
                            self.parse_function_call(name)
                        } else {
                            let name = self.parse_ident()?;
                            if self.eat_sym(".") {
                                let column = self.parse_ident()?;
                                Ok(Expr::Column {
                                    table: Some(name),
                                    name: column,
                                })
                            } else {
                                Ok(Expr::Column { table: None, name })
                            }
                        }
                    }
                }
            }
            _ => Err(DbError::Parse(format!(
                "unexpected token in expression at line {}, column {}",
                token.line, token.column
            ))),
        }
    }

    fn parse_function_call(&mut self, name: String) -> DbResult<Expr> {
        self.expect_sym("(")?;
        let mut distinct = false;
        let mut args: Vec<Expr> = Vec::new();
        if !self.is_sym(")") {
            distinct = self.eat_kw("DISTINCT");
            if self.is_sym("*") {
                self.pos += 1;
                args.push(Expr::Star);
            } else {
                loop {
                    args.push(self.parse_expr()?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
            }
        }
        self.expect_sym(")")?;
        Ok(Expr::Function {
            name,
            args,
            distinct,
        })
    }

    fn parse_case(&mut self) -> DbResult<Expr> {
        self.expect_kw("CASE")?;
        let operand = if self.is_kw("WHEN") {
            None
        } else {
            Some(Box::new(self.parse_expr()?))
        };
        let mut branches: Vec<(Expr, Expr)> = Vec::new();
        while self.eat_kw("WHEN") {
            let condition = self.parse_expr()?;
            self.expect_kw("THEN")?;
            let result = self.parse_expr()?;
            branches.push((condition, result));
        }
        if branches.is_empty() {
            return self.error("CASE requires at least one WHEN branch");
        }
        let else_expr = if self.eat_kw("ELSE") {
            Some(Box::new(self.parse_expr()?))
        } else {
            None
        };
        self.expect_kw("END")?;
        Ok(Expr::Case {
            operand,
            branches,
            else_expr,
        })
    }

    fn parse_cast(&mut self) -> DbResult<Expr> {
        self.expect_kw("CAST")?;
        self.expect_sym("(")?;
        let expr = self.parse_expr()?;
        self.expect_kw("AS")?;
        let type_token = match self.peek() {
            Some(token) => token.clone(),
            None => return self.error("expected a type in CAST"),
        };
        let type_name = match &type_token.kind {
            TokenKind::Word(word) => word.clone(),
            _ => return self.error("expected a type in CAST"),
        };
        self.pos += 1;
        self.skip_type_arguments()?;
        let to = match DataType::from_name(&type_name) {
            Some(data_type) => data_type,
            None => return self.error(format!("unknown type '{}' in CAST", type_name)),
        };
        self.expect_sym(")")?;
        Ok(Expr::Cast {
            expr: Box::new(expr),
            to,
        })
    }
}

fn is_reserved(word: &str) -> bool {
    RESERVED_KEYWORDS
        .iter()
        .any(|keyword| keyword.eq_ignore_ascii_case(word))
}

fn number_literal(raw: &str) -> Result<Value, String> {
    if raw.contains('.') || raw.contains('e') || raw.contains('E') {
        return raw
            .parse::<f64>()
            .map(Value::Float)
            .map_err(|_| format!("invalid number literal '{}'", raw));
    }
    if let Ok(value) = raw.parse::<i64>() {
        return Ok(Value::Integer(value));
    }
    raw.parse::<f64>()
        .map(Value::Float)
        .map_err(|_| format!("invalid number literal '{}'", raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_one(sql: &str) -> Statement {
        let mut statements = parse(sql).expect("expected SQL to parse");
        assert_eq!(statements.len(), 1, "expected exactly one statement");
        statements.remove(0)
    }

    fn parse_error(sql: &str) -> String {
        match parse(sql) {
            Err(DbError::Parse(message)) => message,
            other => panic!("expected a parse error, got {:?}", other),
        }
    }

    #[test]
    fn parses_a_simple_select() {
        match parse_one("SELECT id, name FROM users WHERE id >= 3 ORDER BY name DESC LIMIT 5 OFFSET 2;") {
            Statement::Select(select) => {
                assert_eq!(select.projection.len(), 2);
                assert!(select.from.is_some());
                assert!(select.filter.is_some());
                assert_eq!(select.order_by.len(), 1);
                assert!(select.order_by[0].descending);
                assert_eq!(select.limit, Some(5));
                assert_eq!(select.offset, Some(2));
            }
            other => panic!("expected a select, got {:?}", other),
        }
    }

    #[test]
    fn parses_multiple_statements_and_optional_semicolon() {
        let statements = parse("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1); SELECT * FROM t").expect("script parses");
        assert_eq!(statements.len(), 3);
    }

    #[test]
    fn wildcards_and_qualified_wildcards() {
        match parse_one("SELECT *, t.* FROM t") {
            Statement::Select(select) => {
                assert_eq!(select.projection[0], SelectItem::Wildcard);
                assert_eq!(select.projection[1], SelectItem::QualifiedWildcard("t".to_string()));
            }
            other => panic!("expected a select, got {:?}", other),
        }
    }

    #[test]
    fn aliases_without_as_work() {
        match parse_one("SELECT COUNT(*) total FROM t") {
            Statement::Select(select) => match &select.projection[0] {
                SelectItem::Expr { alias, .. } => assert_eq!(alias.as_deref(), Some("total")),
                other => panic!("unexpected item {:?}", other),
            },
            other => panic!("expected a select, got {:?}", other),
        }
    }

    #[test]
    fn expression_precedence_matches_arithmetic_rules() {
        match parse_one("SELECT 1 + 2 * 3 = 7 AND NOT FALSE") {
            Statement::Select(select) => match &select.projection[0] {
                SelectItem::Expr { expr, .. } => match expr {
                    Expr::Binary { op, left, .. } => {
                        assert_eq!(*op, BinaryOp::And);
                        match left.as_ref() {
                            Expr::Binary { op, right, .. } => {
                                assert_eq!(*op, BinaryOp::Eq);
                                assert!(matches!(right.as_ref(), Expr::Literal(Value::Integer(7))));
                            }
                            other => panic!("unexpected left operand {:?}", other),
                        }
                    }
                    other => panic!("unexpected expression {:?}", other),
                },
                other => panic!("unexpected item {:?}", other),
            },
            other => panic!("expected a select, got {:?}", other),
        }
    }

    #[test]
    fn between_consumes_its_own_and() {
        match parse_one("SELECT * FROM t WHERE a BETWEEN 1 AND 5 AND b = 2") {
            Statement::Select(select) => match select.filter {
                Some(Expr::Binary { op, .. }) => assert_eq!(op, BinaryOp::And),
                other => panic!("expected a top-level AND, got {:?}", other),
            },
            other => panic!("expected a select, got {:?}", other),
        }
    }

    #[test]
    fn parses_joins() {
        match parse_one("SELECT * FROM a LEFT JOIN b ON a.id = b.a_id CROSS JOIN c") {
            Statement::Select(select) => {
                assert_eq!(select.joins.len(), 2);
                assert_eq!(select.joins[0].join_type, JoinType::Left);
                assert_eq!(select.joins[1].join_type, JoinType::Cross);
            }
            other => panic!("expected a select, got {:?}", other),
        }
    }

    #[test]
    fn parses_create_table_with_constraints_and_defaults() {
        match parse_one("CREATE TABLE IF NOT EXISTS t (id INT PRIMARY KEY, name VARCHAR(20) NOT NULL UNIQUE, score REAL DEFAULT 0.5, active BOOL DEFAULT TRUE);") {
            Statement::CreateTable(create) => {
                assert!(create.if_not_exists);
                assert_eq!(create.columns.len(), 4);
                assert!(create.columns[0].primary_key);
                assert!(!create.columns[0].nullable);
                assert!(!create.columns[1].nullable);
                assert!(create.columns[1].unique);
                assert!(create.columns[2].default.is_some());
                assert_eq!(create.columns[3].data_type, DataType::Bool);
            }
            other => panic!("expected a create table, got {:?}", other),
        }
    }

    #[test]
    fn parses_index_and_transaction_control() {
        let statements = parse("CREATE UNIQUE INDEX by_name ON t (name); DROP INDEX IF EXISTS by_name; BEGIN; COMMIT; ROLLBACK;").expect("script parses");
        assert_eq!(statements.len(), 5);
        assert_eq!(
            statements[0],
            Statement::CreateIndex {
                name: "by_name".to_string(),
                table: "t".to_string(),
                column: "name".to_string(),
                unique: true,
            }
        );
        assert_eq!(statements[1], Statement::DropIndex { name: "by_name".to_string(), if_exists: true });
        assert_eq!(statements[2], Statement::Begin);
        assert_eq!(statements[3], Statement::Commit);
        assert_eq!(statements[4], Statement::Rollback);
    }

    #[test]
    fn parses_case_cast_and_in_lists() {
        let statement = parse_one("SELECT CASE WHEN a = 1 THEN 'one' ELSE 'many' END, CAST(a AS INTEGER) FROM t WHERE a IN (1, 2, 3) AND b IS NOT NULL");
        match statement {
            Statement::Select(_) => {}
            other => panic!("expected a select, got {:?}", other),
        }
    }

    #[test]
    fn reports_line_and_column_in_errors() {
        let message = parse_error("SELECT * FROM");
        assert!(message.contains("line 1"), "missing line info: {}", message);
        assert!(message.contains("column"), "missing column info: {}", message);
    }

    #[test]
    fn rejects_reserved_words_as_bare_identifiers() {
        let message = parse_error("CREATE TABLE t (select INTEGER)");
        assert!(message.contains("unexpected keyword"), "unexpected message: {}", message);
    }

    #[test]
    fn quoted_identifiers_allow_reserved_words() {
        let statement = parse_one("CREATE TABLE \"order\" (\"select\" INTEGER)");
        match statement {
            Statement::CreateTable(create) => {
                assert_eq!(create.name, "order");
                assert_eq!(create.columns[0].name, "select");
            }
            other => panic!("expected a create table, got {:?}", other),
        }
    }
}
