//! Datacql lexer: turns SQL source text into a flat stream of [`Token`] values.
//!
//! The lexer is deliberately context-free: it never interprets keywords, never
//! matches parentheses and never splits statements on `;`. Every token records
//! the byte offset, 1-based line and 1-based character column of its first
//! character. Whitespace and comments (`-- ...`, `# ...` and nested `/* ... */`)
//! are skipped. The returned vector always ends with exactly one
//! [`TokenKind::Eof`] token positioned at the end of the input.
//!
//! This module is `std`-only and contains no `unsafe` code.

use crate::ast::{Token, TokenKind};
use crate::types::DbError;

/// Tokenizes a Datacql source string into a stream ending with a single
/// [`TokenKind::Eof`] token.
///
/// Bare words keep their original casing, string literals have their quotes
/// stripped and `''` escapes decoded, and numbers keep their raw spelling.
/// Double quotes, backticks and square brackets delimit identifiers; single
/// quotes delimit strings. Comments and whitespace are not emitted.
///
/// # Errors
///
/// Returns [`DbError::Lex`] with the offending character and its 1-based line
/// and column for unterminated strings, unterminated quoted identifiers,
/// unterminated (possibly nested) block comments, incomplete `!` / `|`
/// operators, and any character outside the Datacql alphabet.
pub fn tokenize(sql: &str) -> Result<Vec<Token>, DbError> {
    Lexer::new(sql).run()
}

struct Lexer<'a> {
    src: &'a str,
    /// Byte offset of the next character to read.
    pos: usize,
    /// 1-based line of the next character to read.
    line: u32,
    /// 1-based character column of the next character to read.
    column: u32,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Lexer {
            src,
            pos: 0,
            line: 1,
            column: 1,
        }
    }

    fn run(mut self) -> Result<Vec<Token>, DbError> {
        let mut tokens = Vec::new();
        loop {
            self.skip_trivia()?;
            let ch = match self.peek() {
                Some(ch) => ch,
                None => break,
            };
            let token = if is_ident_start(ch) {
                self.lex_word()
            } else if ch.is_ascii_digit()
                || (ch == '.' && matches!(self.peek_nth(1), Some(next) if next.is_ascii_digit()))
            {
                self.lex_number()
            } else if ch == '\'' {
                self.lex_string()?
            } else if ch == '"' || ch == '`' || ch == '[' {
                self.lex_quoted_ident(ch)?
            } else {
                self.lex_symbol()?
            };
            tokens.push(token);
        }
        tokens.push(Token {
            kind: TokenKind::Eof,
            pos: self.pos,
            line: self.line,
            column: self.column,
        });
        Ok(tokens)
    }

    // -----------------------------------------------------------------------
    // Cursor primitives
    // -----------------------------------------------------------------------

    fn rest(&self) -> &str {
        self.src.get(self.pos..).unwrap_or("")
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek_nth(&self, n: usize) -> Option<char> {
        self.rest().chars().nth(n)
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.rest().starts_with(pat)
    }

    /// Consumes one character, advancing the byte offset and the 1-based
    /// line/column counters. Only `\n` starts a new line, so CRLF input
    /// advances the line on the `\n` half of the pair.
    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line = self.line.saturating_add(1);
            self.column = 1;
        } else {
            self.column = self.column.saturating_add(1);
        }
        Some(ch)
    }

    // -----------------------------------------------------------------------
    // Trivia: whitespace and comments
    // -----------------------------------------------------------------------

    fn skip_trivia(&mut self) -> Result<(), DbError> {
        loop {
            match self.peek() {
                Some(ch) if ch.is_whitespace() => {
                    self.bump();
                }
                Some('-') if self.starts_with("--") => {
                    self.skip_line_comment();
                }
                Some('#') => {
                    self.skip_line_comment();
                }
                Some('/') if self.starts_with("/*") => {
                    self.skip_block_comment()?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn skip_line_comment(&mut self) {
        while let Some(ch) = self.peek() {
            if ch == '\n' {
                break;
            }
            self.bump();
        }
    }

    fn skip_block_comment(&mut self) -> Result<(), DbError> {
        let start_line = self.line;
        let start_column = self.column;
        self.bump(); // '/'
        self.bump(); // '*'
        let mut depth: usize = 1;
        while depth > 0 {
            if self.starts_with("/*") {
                self.bump();
                self.bump();
                depth = depth.saturating_add(1);
            } else if self.starts_with("*/") {
                self.bump();
                self.bump();
                depth -= 1;
            } else if self.bump().is_none() {
                return Err(DbError::Lex(format!(
                    "unterminated block comment starting with '/*' at line {}, column {}",
                    start_line, start_column
                )));
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Token lexers
    // -----------------------------------------------------------------------

    fn lex_word(&mut self) -> Token {
        let start_pos = self.pos;
        let line = self.line;
        let column = self.column;
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                self.bump();
            } else {
                break;
            }
        }
        let text = self
            .src
            .get(start_pos..self.pos)
            .unwrap_or("")
            .to_string();
        Token {
            kind: TokenKind::Word(text),
            pos: start_pos,
            line,
            column,
        }
    }

    fn lex_number(&mut self) -> Token {
        let start_pos = self.pos;
        let line = self.line;
        let column = self.column;

        if self.peek() == Some('.') {
            // Leading-dot decimal such as `.5`.
            self.bump();
            self.consume_digits();
        } else {
            self.consume_digits();
            if self.peek() == Some('.')
                && matches!(self.peek_nth(1), Some(next) if next.is_ascii_digit())
            {
                self.bump();
                self.consume_digits();
            }
        }

        if matches!(self.peek(), Some('e') | Some('E')) {
            let mut offset = 1;
            if matches!(self.peek_nth(offset), Some('+') | Some('-')) {
                offset += 1;
            }
            if matches!(self.peek_nth(offset), Some(next) if next.is_ascii_digit()) {
                self.bump(); // 'e' or 'E'
                if matches!(self.peek(), Some('+') | Some('-')) {
                    self.bump();
                }
                self.consume_digits();
            }
        }

        let raw = self
            .src
            .get(start_pos..self.pos)
            .unwrap_or("")
            .to_string();
        Token {
            kind: TokenKind::Number(raw),
            pos: start_pos,
            line,
            column,
        }
    }

    fn consume_digits(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                self.bump();
            } else {
                break;
            }
        }
    }

    fn lex_string(&mut self) -> Result<Token, DbError> {
        let start_pos = self.pos;
        let line = self.line;
        let column = self.column;
        self.bump(); // opening '\''
        let mut value = String::new();
        loop {
            match self.bump() {
                Some('\'') => {
                    if self.peek() == Some('\'') {
                        // Escaped quote: '' -> '
                        self.bump();
                        value.push('\'');
                    } else {
                        break;
                    }
                }
                Some(ch) => value.push(ch),
                None => {
                    return Err(DbError::Lex(format!(
                        "unterminated string literal starting with {:?} at line {}, column {}",
                        '\'', line, column
                    )))
                }
            }
        }
        Ok(Token {
            kind: TokenKind::StringLit(value),
            pos: start_pos,
            line,
            column,
        })
    }

    fn lex_quoted_ident(&mut self, open: char) -> Result<Token, DbError> {
        let start_pos = self.pos;
        let line = self.line;
        let column = self.column;
        let close = match open {
            '[' => ']',
            other => other,
        };
        self.bump(); // opening delimiter
        let mut value = String::new();
        loop {
            match self.bump() {
                Some(ch) if ch == close => {
                    if self.peek() == Some(close) {
                        // Doubled delimiter escapes itself: "" -> ", `` -> `, ]] -> ]
                        self.bump();
                        value.push(close);
                    } else {
                        break;
                    }
                }
                Some(ch) => value.push(ch),
                None => {
                    return Err(DbError::Lex(format!(
                        "unterminated quoted identifier starting with {:?} at line {}, column {}",
                        open, line, column
                    )))
                }
            }
        }
        Ok(Token {
            kind: TokenKind::QuotedIdent(value),
            pos: start_pos,
            line,
            column,
        })
    }

    fn lex_symbol(&mut self) -> Result<Token, DbError> {
        let start_pos = self.pos;
        let line = self.line;
        let column = self.column;
        let ch = match self.peek() {
            Some(ch) => ch,
            None => {
                return Err(DbError::Lex(format!(
                    "unexpected end of input at line {}, column {}",
                    line, column
                )))
            }
        };

        let kind = match ch {
            '<' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    TokenKind::Symbol("<=".to_string())
                } else if self.peek() == Some('>') {
                    self.bump();
                    TokenKind::Symbol("<>".to_string())
                } else {
                    TokenKind::Symbol("<".to_string())
                }
            }
            '>' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    TokenKind::Symbol(">=".to_string())
                } else {
                    TokenKind::Symbol(">".to_string())
                }
            }
            '!' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    TokenKind::Symbol("!=".to_string())
                } else {
                    return Err(unexpected_char('!', line, column));
                }
            }
            '|' => {
                self.bump();
                if self.peek() == Some('|') {
                    self.bump();
                    TokenKind::Symbol("||".to_string())
                } else {
                    return Err(unexpected_char('|', line, column));
                }
            }
            '(' | ')' | ',' | ';' | '.' | '*' | '+' | '-' | '/' | '%' | '=' | ':' => {
                self.bump();
                TokenKind::Symbol(ch.to_string())
            }
            other => return Err(unexpected_char(other, line, column)),
        };

        Ok(Token {
            kind,
            pos: start_pos,
            line,
            column,
        })
    }
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

fn unexpected_char(ch: char, line: u32, column: u32) -> DbError {
    DbError::Lex(format!(
        "unexpected character {:?} at line {}, column {}",
        ch, line, column
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(sql: &str) -> Vec<Token> {
        tokenize(sql).expect("expected SQL to tokenize")
    }

    fn kinds(sql: &str) -> Vec<TokenKind> {
        tokens(sql).into_iter().map(|token| token.kind).collect()
    }

    fn lex_error(sql: &str) -> String {
        match tokenize(sql) {
            Err(DbError::Lex(message)) => message,
            other => panic!("expected DbError::Lex, got {:?}", other),
        }
    }

    fn sym(symbol: &str) -> TokenKind {
        TokenKind::Symbol(symbol.to_string())
    }

    #[test]
    fn empty_input_yields_only_eof() {
        let toks = tokens("");
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].kind, TokenKind::Eof);
        assert_eq!((toks[0].pos, toks[0].line, toks[0].column), (0, 1, 1));
    }

    #[test]
    fn words_preserve_casing_and_allow_digits_and_underscores() {
        assert_eq!(
            kinds("select SeLeCt col_1 _private utf8_name; CREATE"),
            vec![
                TokenKind::Word("select".into()),
                TokenKind::Word("SeLeCt".into()),
                TokenKind::Word("col_1".into()),
                TokenKind::Word("_private".into()),
                TokenKind::Word("utf8_name".into()),
                sym(";"),
                TokenKind::Word("CREATE".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn operators_are_matched_longest_first() {
        let sql = "( ) , ; . * + - / % = != <> < <= > >= || :";
        let expected: Vec<TokenKind> = [
            "(", ")", ",", ";", ".", "*", "+", "-", "/", "%", "=", "!=", "<>", "<", "<=", ">", ">=",
            "||", ":",
        ]
        .into_iter()
        .map(sym)
        .chain(std::iter::once(TokenKind::Eof))
        .collect();
        assert_eq!(kinds(sql), expected);
    }

    #[test]
    fn operators_do_not_require_whitespace() {
        assert_eq!(
            kinds("a<=b,a<>b,a>=b,a!=b,a||b"),
            vec![
                TokenKind::Word("a".into()),
                sym("<="),
                TokenKind::Word("b".into()),
                sym(","),
                TokenKind::Word("a".into()),
                sym("<>"),
                TokenKind::Word("b".into()),
                sym(","),
                TokenKind::Word("a".into()),
                sym(">="),
                TokenKind::Word("b".into()),
                sym(","),
                TokenKind::Word("a".into()),
                sym("!="),
                TokenKind::Word("b".into()),
                sym(","),
                TokenKind::Word("a".into()),
                sym("||"),
                TokenKind::Word("b".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn numbers_keep_raw_text() {
        assert_eq!(
            kinds("42 3.14 .5 1e6 1E-6 3.14e+2 0"),
            vec![
                TokenKind::Number("42".into()),
                TokenKind::Number("3.14".into()),
                TokenKind::Number(".5".into()),
                TokenKind::Number("1e6".into()),
                TokenKind::Number("1E-6".into()),
                TokenKind::Number("3.14e+2".into()),
                TokenKind::Number("0".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn dot_is_a_symbol_unless_followed_by_a_digit() {
        assert_eq!(
            kinds("SELECT t.col, 1.5 FROM t"),
            vec![
                TokenKind::Word("SELECT".into()),
                TokenKind::Word("t".into()),
                sym("."),
                TokenKind::Word("col".into()),
                sym(","),
                TokenKind::Number("1.5".into()),
                TokenKind::Word("FROM".into()),
                TokenKind::Word("t".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn strings_support_escaped_quotes_and_backslashes_are_literal() {
        let sql = r"'it''s' 'a\nb' ''";
        assert_eq!(
            kinds(sql),
            vec![
                TokenKind::StringLit("it's".into()),
                TokenKind::StringLit("a\\nb".into()),
                TokenKind::StringLit(String::new()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn strings_may_span_newlines_and_track_positions_afterward() {
        let toks = tokens("'line1\nline2' x");
        assert_eq!(toks.len(), 3);
        assert_eq!(toks[0].kind, TokenKind::StringLit("line1\nline2".into()));
        assert_eq!((toks[0].pos, toks[0].line, toks[0].column), (0, 1, 1));
        assert_eq!(toks[1].kind, TokenKind::Word("x".into()));
        assert_eq!((toks[1].pos, toks[1].line, toks[1].column), (14, 2, 8));
        assert_eq!(toks[2].kind, TokenKind::Eof);
    }

    #[test]
    fn quoted_identifiers_cover_all_three_delimiters_and_escapes() {
        let sql = r#""users" `order` [my col] "a""b" `x``y` [p]]q]"#;
        assert_eq!(
            kinds(sql),
            vec![
                TokenKind::QuotedIdent("users".into()),
                TokenKind::QuotedIdent("order".into()),
                TokenKind::QuotedIdent("my col".into()),
                TokenKind::QuotedIdent("a\"b".into()),
                TokenKind::QuotedIdent("x`y".into()),
                TokenKind::QuotedIdent("p]q".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn double_quoted_words_are_identifiers_not_keywords() {
        assert_eq!(
            kinds(r#""select""#),
            vec![
                TokenKind::QuotedIdent("select".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn line_comments_are_skipped_and_single_minus_is_an_operator() {
        let sql = "-- leading\nSELECT 1 - 2 -- trailing\n# hash comment\n+ 3";
        assert_eq!(
            kinds(sql),
            vec![
                TokenKind::Word("SELECT".into()),
                TokenKind::Number("1".into()),
                sym("-"),
                TokenKind::Number("2".into()),
                sym("+"),
                TokenKind::Number("3".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn nested_block_comments_are_skipped() {
        let sql = "1 /* outer /* inner */ still outer */ + /* x */ 2";
        assert_eq!(
            kinds(sql),
            vec![
                TokenKind::Number("1".into()),
                sym("+"),
                TokenKind::Number("2".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn unterminated_block_comment_reports_opening_position() {
        let msg = lex_error("SELECT 1\n/* outer /* inner */\n");
        assert!(msg.contains("unterminated block comment"), "{}", msg);
        assert!(msg.contains("line 2"), "{}", msg);
        assert!(msg.contains("column 1"), "{}", msg);
    }

    #[test]
    fn unterminated_string_reports_quote_and_position() {
        let msg = lex_error("SELECT 1\n  'oops");
        assert!(msg.contains("unterminated string literal"), "{}", msg);
        assert!(msg.contains("starting with '\\''"), "{}", msg);
        assert!(msg.contains("line 2, column 3"), "{}", msg);
    }

    #[test]
    fn unterminated_quoted_identifiers_report_delimiter_and_position() {
        let cases = [
            ("\"oops", "\""),
            ("`oops", "`"),
            ("SELECT [oops", "["),
        ];
        for (sql, delimiter) in cases {
            let msg = lex_error(sql);
            assert!(msg.contains("unterminated quoted identifier"), "{}", msg);
            assert!(msg.contains(delimiter), "{}", msg);
        }
        let msg = lex_error("SELECT 1\n  \"oops");
        assert!(msg.contains("line 2, column 3"), "{}", msg);
    }

    #[test]
    fn invalid_character_reports_char_and_position() {
        let msg = lex_error("SELECT 1\nFROM t\nWHERE $ = 1");
        assert!(msg.contains("unexpected character"), "{}", msg);
        assert!(msg.contains('$'), "{}", msg);
        assert!(msg.contains("line 3, column 7"), "{}", msg);
    }

    #[test]
    fn incomplete_multi_char_operators_are_lex_errors() {
        let pipe = lex_error("a | b");
        assert!(pipe.contains('|'), "{}", pipe);
        assert!(pipe.contains("line 1, column 3"), "{}", pipe);

        let bang = lex_error("a ! b");
        assert!(bang.contains('!'), "{}", bang);
        assert!(bang.contains("line 1, column 3"), "{}", bang);
    }

    #[test]
    fn crlf_counts_newline_on_line_feed() {
        let toks = tokens("SELECT 1\r\nFROM t\r\n");
        assert_eq!(toks.len(), 5);
        assert_eq!(toks[0].kind, TokenKind::Word("SELECT".into()));
        assert_eq!((toks[0].pos, toks[0].line, toks[0].column), (0, 1, 1));
        assert_eq!(toks[1].kind, TokenKind::Number("1".into()));
        assert_eq!((toks[1].pos, toks[1].line, toks[1].column), (7, 1, 8));
        assert_eq!(toks[2].kind, TokenKind::Word("FROM".into()));
        assert_eq!((toks[2].pos, toks[2].line, toks[2].column), (10, 2, 1));
        assert_eq!(toks[3].kind, TokenKind::Word("t".into()));
        assert_eq!((toks[3].pos, toks[3].line, toks[3].column), (15, 2, 6));
        assert_eq!(toks[4].kind, TokenKind::Eof);
        assert_eq!((toks[4].pos, toks[4].line, toks[4].column), (18, 3, 1));
    }

    #[test]
    fn utf8_positions_are_bytes_while_columns_are_characters() {
        let toks = tokens("SELECT 'h\u00e9llo', caf\u00e9 FROM t");
        assert_eq!(toks[0].kind, TokenKind::Word("SELECT".into()));
        assert_eq!(toks[1].kind, TokenKind::StringLit("h\u00e9llo".into()));
        assert_eq!((toks[1].pos, toks[1].line, toks[1].column), (7, 1, 8));
        assert_eq!(toks[2].kind, sym(","));
        assert_eq!((toks[2].pos, toks[2].line, toks[2].column), (15, 1, 15));
        assert_eq!(toks[3].kind, TokenKind::Word("caf\u00e9".into()));
        assert_eq!((toks[3].pos, toks[3].line, toks[3].column), (17, 1, 17));
        assert_eq!(toks[4].kind, TokenKind::Word("FROM".into()));
        assert_eq!((toks[4].pos, toks[4].line, toks[4].column), (23, 1, 22));
        assert_eq!(toks[5].kind, TokenKind::Word("t".into()));
        assert_eq!((toks[5].pos, toks[5].line, toks[5].column), (28, 1, 27));
    }

    #[test]
    fn token_positions_track_bytes_lines_and_columns() {
        let toks = tokens("SELECT\n  name,\n  age\nFROM users;");
        assert_eq!((toks[0].pos, toks[0].line, toks[0].column), (0, 1, 1));
        assert_eq!(toks[1].kind, TokenKind::Word("name".into()));
        assert_eq!((toks[1].pos, toks[1].line, toks[1].column), (9, 2, 3));
        assert_eq!(toks[2].kind, sym(","));
        assert_eq!((toks[2].pos, toks[2].line, toks[2].column), (13, 2, 7));
        assert_eq!(toks[3].kind, TokenKind::Word("age".into()));
        assert_eq!((toks[3].pos, toks[3].line, toks[3].column), (17, 3, 3));
        assert_eq!(toks[4].kind, TokenKind::Word("FROM".into()));
        assert_eq!((toks[4].pos, toks[4].line, toks[4].column), (21, 4, 1));
        assert_eq!(toks[5].kind, TokenKind::Word("users".into()));
        assert_eq!((toks[5].pos, toks[5].line, toks[5].column), (26, 4, 6));
        assert_eq!(toks[6].kind, sym(";"));
        assert_eq!((toks[6].pos, toks[6].line, toks[6].column), (31, 4, 11));
        assert_eq!(toks[7].kind, TokenKind::Eof);
        assert_eq!((toks[7].pos, toks[7].line, toks[7].column), (32, 4, 12));
    }
}
