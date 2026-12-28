//! Datacian built-in function library: scalar functions, aggregates and the
//! catalog exposed verbatim by `SHOW FUNCTIONS` and the HTTP API.
//!
//! Function names are matched case-insensitively. Scalar functions propagate
//! `NULL` (any `NULL` argument yields `Value::Null`) except `COALESCE`,
//! `IFNULL`, `NULLIF` and the type-inspection helper `TYPEOF`.

use std::cmp::Ordering;

use crate::types::{iso8601_from_millis, now_millis, parse_iso8601, DbError, DbResult, Value};

/// One entry in the function catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionInfo {
    pub name: &'static str,
    pub kind: &'static str,
    pub signature: &'static str,
    pub description: &'static str,
}

const fn scalar(
    name: &'static str,
    signature: &'static str,
    description: &'static str,
) -> FunctionInfo {
    FunctionInfo {
        name,
        kind: "scalar",
        signature,
        description,
    }
}

const fn aggregate(
    name: &'static str,
    signature: &'static str,
    description: &'static str,
) -> FunctionInfo {
    FunctionInfo {
        name,
        kind: "aggregate",
        signature,
        description,
    }
}

const SCALARS: &[FunctionInfo] = &[
    scalar("ABS", "ABS(x)", "Absolute value of a number"),
    scalar("ROUND", "ROUND(x[, digits])", "Rounds a number to the given decimal places"),
    scalar("FLOOR", "FLOOR(x)", "Largest integer less than or equal to x"),
    scalar("CEIL", "CEIL(x)", "Smallest integer greater than or equal to x"),
    scalar("SQRT", "SQRT(x)", "Square root of a non-negative number"),
    scalar("POWER", "POWER(base, exponent)", "Raises base to the given exponent"),
    scalar("MOD", "MOD(a, b)", "Remainder of a divided by b"),
    scalar("SIGN", "SIGN(x)", "Returns -1, 0 or 1 according to the sign of x"),
    scalar("LENGTH", "LENGTH(s)", "Number of characters in s"),
    scalar("LOWER", "LOWER(s)", "Converts s to lower case"),
    scalar("UPPER", "UPPER(s)", "Converts s to upper case"),
    scalar("TRIM", "TRIM(s)", "Removes leading and trailing whitespace"),
    scalar("LTRIM", "LTRIM(s)", "Removes leading whitespace"),
    scalar("RTRIM", "RTRIM(s)", "Removes trailing whitespace"),
    scalar("SUBSTR", "SUBSTR(s, start[, len])", "Extracts a 1-indexed substring of length len"),
    scalar("REPLACE", "REPLACE(s, from, to)", "Replaces every occurrence of from with to in s"),
    scalar("INSTR", "INSTR(s, sub)", "1-indexed position of sub in s, or 0 when absent"),
    scalar("CONCAT", "CONCAT(x, ...)", "Concatenates all arguments into one text value"),
    scalar("CONCAT_WS", "CONCAT_WS(sep, x, ...)", "Concatenates arguments separated by sep"),
    scalar("LEFT", "LEFT(s, n)", "First n characters of s"),
    scalar("RIGHT", "RIGHT(s, n)", "Last n characters of s"),
    scalar("REVERSE", "REVERSE(s)", "Reverses the characters of s"),
    scalar("LPAD", "LPAD(s, n, pad)", "Left-pads s to length n using pad"),
    scalar("RPAD", "RPAD(s, n, pad)", "Right-pads s to length n using pad"),
    scalar("COALESCE", "COALESCE(x, ...)", "First argument that is not NULL"),
    scalar("IFNULL", "IFNULL(a, b)", "Returns a unless it is NULL, otherwise b"),
    scalar("NULLIF", "NULLIF(a, b)", "Returns NULL when a equals b, otherwise a"),
    scalar("GREATEST", "GREATEST(x, ...)", "Largest of its arguments"),
    scalar("LEAST", "LEAST(x, ...)", "Smallest of its arguments"),
    scalar("NOW", "NOW()", "Current UTC time as a timestamp"),
    scalar("TODAY", "TODAY()", "Start of the current UTC day as a timestamp"),
    scalar(
        "CURRENT_TIMESTAMP",
        "CURRENT_TIMESTAMP()",
        "Current UTC time as a timestamp",
    ),
    scalar("DATE", "DATE(ts)", "Formats a timestamp as YYYY-MM-DD"),
    scalar("YEAR", "YEAR(ts)", "Extracts the UTC year from a timestamp"),
    scalar("MONTH", "MONTH(ts)", "Extracts the UTC month (1-12) from a timestamp"),
    scalar("DAY", "DAY(ts)", "Extracts the UTC day of month from a timestamp"),
    scalar("HOUR", "HOUR(ts)", "Extracts the UTC hour from a timestamp"),
    scalar("MINUTE", "MINUTE(ts)", "Extracts the UTC minute from a timestamp"),
    scalar("SECOND", "SECOND(ts)", "Extracts the UTC second from a timestamp"),
    scalar(
        "DATE_TRUNC",
        "DATE_TRUNC(unit, ts)",
        "Truncates a timestamp to hour, day, month or year",
    ),
    scalar("TO_TEXT", "TO_TEXT(x)", "Converts any value to text"),
    scalar("TO_INT", "TO_INT(x)", "Converts a value to an integer"),
    scalar("TO_FLOAT", "TO_FLOAT(x)", "Converts a value to a float"),
    scalar("TYPEOF", "TYPEOF(x)", "Runtime type name of a value"),
    scalar("HEX", "HEX(x)", "Uppercase hexadecimal rendering of a value"),
];

const AGGREGATES: &[FunctionInfo] = &[
    aggregate("COUNT", "COUNT(v)", "Counts non-NULL values"),
    aggregate("SUM", "SUM(v)", "Sum of non-NULL numeric values"),
    aggregate("AVG", "AVG(v)", "Average of non-NULL numeric values"),
    aggregate("MIN", "MIN(v)", "Smallest non-NULL value"),
    aggregate("MAX", "MAX(v)", "Largest non-NULL value"),
    aggregate(
        "GROUP_CONCAT",
        "GROUP_CONCAT(v[, sep])",
        "Concatenates non-NULL values with a separator",
    ),
    aggregate("STDDEV", "STDDEV(v)", "Population standard deviation of numeric values"),
];

/// Every built-in function, scalars first then aggregates, each listed once.
pub fn catalog() -> Vec<FunctionInfo> {
    SCALARS.iter().chain(AGGREGATES.iter()).copied().collect()
}

/// Look up the signature of a function by case-insensitive name.
pub fn signature(name: &str) -> Option<&'static str> {
    let upper = normalize(name);
    SCALARS
        .iter()
        .chain(AGGREGATES.iter())
        .find(|f| f.name == upper)
        .map(|f| f.signature)
}

/// True when `name` names a scalar built-in.
pub fn is_scalar(name: &str) -> bool {
    let upper = normalize(name);
    SCALARS.iter().any(|f| f.name == upper)
}

/// True when `name` names an aggregate built-in.
pub fn is_aggregate(name: &str) -> bool {
    let upper = normalize(name);
    AGGREGATES.iter().any(|f| f.name == upper)
}

fn normalize(name: &str) -> String {
    name.trim().to_ascii_uppercase()
}

fn describe(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_string(),
        Value::Text(s) => format!("'{}'", s),
        other => other.display(),
    }
}

fn check_arity(raw: &str, args: &[Value], min: usize, max: usize) -> DbResult<()> {
    if args.len() < min || args.len() > max {
        let sig = signature(raw).unwrap_or("(unknown signature)");
        return Err(DbError::Semantic(format!(
            "function '{}' expects {} but received {} argument(s)",
            normalize(raw),
            sig,
            args.len()
        )));
    }
    Ok(())
}

fn any_null(args: &[Value]) -> bool {
    args.iter().any(|v| v.is_null())
}

fn number_arg(raw: &str, value: &Value) -> DbResult<f64> {
    match value {
        Value::Integer(i) => Ok(*i as f64),
        Value::Float(f) => Ok(*f),
        Value::Timestamp(ms) => Ok(*ms as f64),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Text(s) => s.trim().parse::<f64>().map_err(|_| {
            DbError::Semantic(format!(
                "function '{}' expects a numeric argument, got {}",
                normalize(raw),
                describe(value)
            ))
        }),
        Value::Null => Err(DbError::Semantic(format!(
            "function '{}' expects a numeric argument, got NULL",
            normalize(raw)
        ))),
    }
}

fn int_arg(raw: &str, value: &Value) -> DbResult<i64> {
    match value {
        Value::Integer(i) => Ok(*i),
        Value::Timestamp(ms) => Ok(*ms),
        Value::Float(f) => Ok(*f as i64),
        Value::Bool(b) => Ok(if *b { 1 } else { 0 }),
        Value::Text(s) => s.trim().parse::<i64>().map_err(|_| {
            DbError::Semantic(format!(
                "function '{}' expects an integer argument, got {}",
                normalize(raw),
                describe(value)
            ))
        }),
        Value::Null => Err(DbError::Semantic(format!(
            "function '{}' expects an integer argument, got NULL",
            normalize(raw)
        ))),
    }
}

fn text_of(value: &Value) -> String {
    match value {
        Value::Text(s) => s.clone(),
        other => other.display(),
    }
}

fn millis_of(raw: &str, value: &Value) -> DbResult<i64> {
    match value {
        Value::Timestamp(ms) => Ok(*ms),
        Value::Integer(ms) => Ok(*ms),
        Value::Float(f) => Ok(*f as i64),
        Value::Text(s) => parse_iso8601(s).ok_or_else(|| {
            DbError::Semantic(format!(
                "function '{}' cannot parse {} as a timestamp",
                normalize(raw),
                describe(value)
            ))
        }),
        other => Err(DbError::Semantic(format!(
            "function '{}' expects a timestamp, got {}",
            normalize(raw),
            describe(other)
        ))),
    }
}

/// Civil date components (year, month, day, hour, minute, second) in UTC.
fn civil_parts(ms: i64) -> (i64, u32, u32, i64, i64, i64) {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (y, m, d, sod / 3600, (sod % 3600) / 60, sod % 60)
}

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

// ---------------------------------------------------------------------------
// Scalar dispatch
// ---------------------------------------------------------------------------

/// Evaluates a scalar built-in over already-evaluated arguments.
pub fn call_scalar(name: &str, args: &[Value]) -> DbResult<Value> {
    let upper = normalize(name);
    match upper.as_str() {
        "ABS" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let x = number_arg(name, &args[0])?;
            match &args[0] {
                Value::Integer(i) => match i.checked_abs() {
                    Some(v) => Ok(Value::Integer(v)),
                    None => Ok(Value::Float(-(*i as f64))),
                },
                Value::Timestamp(ms) => match ms.checked_abs() {
                    Some(v) => Ok(Value::Integer(v)),
                    None => Ok(Value::Float(-(*ms as f64))),
                },
                _ => Ok(Value::Float(x.abs())),
            }
        }
        "ROUND" => {
            check_arity(name, args, 1, 2)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let x = number_arg(name, &args[0])?;
            let digits = if args.len() == 2 { int_arg(name, &args[1])? } else { 0 };
            if digits <= 0 {
                let factor = 10f64.powi(digits.clamp(-15, 0) as i32);
                let rounded = (x / factor).round() * factor;
                Ok(Value::Integer(rounded as i64))
            } else {
                let factor = 10f64.powi(digits.clamp(0, 15) as i32);
                Ok(Value::Float((x * factor).round() / factor))
            }
        }
        "FLOOR" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let x = number_arg(name, &args[0])?;
            Ok(Value::Integer(x.floor() as i64))
        }
        "CEIL" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let x = number_arg(name, &args[0])?;
            Ok(Value::Integer(x.ceil() as i64))
        }
        "SQRT" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let x = number_arg(name, &args[0])?;
            if x < 0.0 {
                return Err(DbError::Semantic(format!(
                    "function 'SQRT' domain error: cannot take the square root of {}",
                    describe(&args[0])
                )));
            }
            Ok(Value::Float(x.sqrt()))
        }
        "POWER" => {
            check_arity(name, args, 2, 2)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let base = number_arg(name, &args[0])?;
            let exponent = number_arg(name, &args[1])?;
            let out = base.powf(exponent);
            if out.is_nan() {
                return Err(DbError::Semantic(format!(
                    "function 'POWER' is undefined for base {} and exponent {}",
                    describe(&args[0]),
                    describe(&args[1])
                )));
            }
            Ok(Value::Float(out))
        }
        "MOD" => {
            check_arity(name, args, 2, 2)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let a = number_arg(name, &args[0])?;
            let b = number_arg(name, &args[1])?;
            if b == 0.0 {
                return Err(DbError::Semantic(format!(
                    "function 'MOD' division by zero with divisor {}",
                    describe(&args[1])
                )));
            }
            let int_pair = match (&args[0], &args[1]) {
                (Value::Integer(x), Value::Integer(y)) => Some((*x, *y)),
                (Value::Timestamp(x), Value::Timestamp(y)) => Some((*x, *y)),
                _ => None,
            };
            if let Some((x, y)) = int_pair {
                if let Some(r) = x.checked_rem(y) {
                    return Ok(Value::Integer(r));
                }
            }
            Ok(Value::Float(a % b))
        }
        "SIGN" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let x = number_arg(name, &args[0])?;
            let sign = if x > 0.0 {
                1
            } else if x < 0.0 {
                -1
            } else {
                0
            };
            Ok(Value::Integer(sign))
        }
        "LENGTH" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let s = text_of(&args[0]);
            Ok(Value::Integer(s.chars().count() as i64))
        }
        "LOWER" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            Ok(Value::Text(text_of(&args[0]).to_lowercase()))
        }
        "UPPER" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            Ok(Value::Text(text_of(&args[0]).to_uppercase()))
        }
        "TRIM" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            Ok(Value::Text(text_of(&args[0]).trim().to_string()))
        }
        "LTRIM" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            Ok(Value::Text(text_of(&args[0]).trim_start().to_string()))
        }
        "RTRIM" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            Ok(Value::Text(text_of(&args[0]).trim_end().to_string()))
        }
        "SUBSTR" => {
            check_arity(name, args, 2, 3)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let s = text_of(&args[0]);
            let start = int_arg(name, &args[1])?;
            let len_opt = if args.len() == 3 {
                Some(int_arg(name, &args[2])?)
            } else {
                None
            };
            let chars: Vec<char> = s.chars().collect();
            let total = chars.len() as i64;
            let begin = if start > 0 {
                start - 1
            } else if start < 0 {
                total + start
            } else {
                0
            }
            .clamp(0, total);
            let length = match len_opt {
                Some(len) => len.max(0),
                None => total - begin,
            };
            // A huge len must clamp to the end of the string, not overflow.
            let end = begin.saturating_add(length).clamp(begin, total);
            let out: String = chars[begin as usize..end as usize].iter().collect();
            Ok(Value::Text(out))
        }
        "REPLACE" => {
            check_arity(name, args, 3, 3)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let s = text_of(&args[0]);
            let from = text_of(&args[1]);
            let to = text_of(&args[2]);
            if from.is_empty() {
                Ok(Value::Text(s))
            } else {
                Ok(Value::Text(s.replace(&from, &to)))
            }
        }
        "INSTR" => {
            check_arity(name, args, 2, 2)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let s = text_of(&args[0]);
            let sub = text_of(&args[1]);
            let pos = match s.find(&sub) {
                Some(byte_idx) => s[..byte_idx].chars().count() as i64 + 1,
                None => 0,
            };
            Ok(Value::Integer(pos))
        }
        "CONCAT" => {
            check_arity(name, args, 1, usize::MAX)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let mut out = String::new();
            for v in args {
                out.push_str(&text_of(v));
            }
            Ok(Value::Text(out))
        }
        "CONCAT_WS" => {
            check_arity(name, args, 2, usize::MAX)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let sep = text_of(&args[0]);
            let parts: Vec<String> = args[1..].iter().map(text_of).collect();
            Ok(Value::Text(parts.join(&sep)))
        }
        "LEFT" => {
            check_arity(name, args, 2, 2)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let s = text_of(&args[0]);
            let n = int_arg(name, &args[1])?.max(0) as usize;
            Ok(Value::Text(s.chars().take(n).collect()))
        }
        "RIGHT" => {
            check_arity(name, args, 2, 2)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let s = text_of(&args[0]);
            let chars: Vec<char> = s.chars().collect();
            let n = (int_arg(name, &args[1])?.max(0) as usize).min(chars.len());
            let start = chars.len() - n;
            Ok(Value::Text(chars[start..].iter().collect()))
        }
        "REVERSE" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            Ok(Value::Text(text_of(&args[0]).chars().rev().collect()))
        }
        "LPAD" | "RPAD" => {
            check_arity(name, args, 3, 3)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let s = text_of(&args[0]);
            let target = int_arg(name, &args[1])?.max(0) as usize;
            let pad = text_of(&args[2]);
            let chars: Vec<char> = s.chars().collect();
            if chars.len() >= target {
                return Ok(Value::Text(chars.into_iter().take(target).collect()));
            }
            if pad.is_empty() {
                return Ok(Value::Text(s));
            }
            let pad_chars: Vec<char> = pad.chars().collect();
            let need = target - chars.len();
            let mut fill = String::new();
            for i in 0..need {
                fill.push(pad_chars[i % pad_chars.len()]);
            }
            let body: String = chars.into_iter().collect();
            if upper == "LPAD" {
                Ok(Value::Text(format!("{}{}", fill, body)))
            } else {
                Ok(Value::Text(format!("{}{}", body, fill)))
            }
        }
        "COALESCE" => {
            check_arity(name, args, 1, usize::MAX)?;
            for v in args {
                if !v.is_null() {
                    return Ok(v.clone());
                }
            }
            Ok(Value::Null)
        }
        "IFNULL" => {
            check_arity(name, args, 2, 2)?;
            if args[0].is_null() {
                Ok(args[1].clone())
            } else {
                Ok(args[0].clone())
            }
        }
        "NULLIF" => {
            check_arity(name, args, 2, 2)?;
            if args[0].is_null() {
                return Ok(Value::Null);
            }
            if !args[1].is_null() && args[0].compare(&args[1])? == Ordering::Equal {
                return Ok(Value::Null);
            }
            Ok(args[0].clone())
        }
        "GREATEST" | "LEAST" => {
            check_arity(name, args, 1, usize::MAX)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let want_greater = upper == "GREATEST";
            let mut best = &args[0];
            for v in &args[1..] {
                let ord = v.compare(best)?;
                if (want_greater && ord == Ordering::Greater)
                    || (!want_greater && ord == Ordering::Less)
                {
                    best = v;
                }
            }
            Ok(best.clone())
        }
        "NOW" | "CURRENT_TIMESTAMP" => {
            check_arity(name, args, 0, 0)?;
            Ok(Value::Timestamp(now_millis()))
        }
        "TODAY" => {
            check_arity(name, args, 0, 0)?;
            let ms = now_millis();
            let day_ms = ms.div_euclid(86_400_000) * 86_400_000;
            Ok(Value::Timestamp(day_ms))
        }
        "DATE" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let ms = millis_of(name, &args[0])?;
            let (y, m, d, _, _, _) = civil_parts(ms);
            Ok(Value::Text(format!("{:04}-{:02}-{:02}", y, m, d)))
        }
        "YEAR" | "MONTH" | "DAY" | "HOUR" | "MINUTE" | "SECOND" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let ms = millis_of(name, &args[0])?;
            let (y, m, d, h, mi, s) = civil_parts(ms);
            let out = match upper.as_str() {
                "YEAR" => y,
                "MONTH" => m as i64,
                "DAY" => d as i64,
                "HOUR" => h,
                "MINUTE" => mi,
                _ => s,
            };
            Ok(Value::Integer(out))
        }
        "DATE_TRUNC" => {
            check_arity(name, args, 2, 2)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let unit = text_of(&args[0]).trim().to_ascii_lowercase();
            let ms = millis_of(name, &args[1])?;
            let truncated = match unit.as_str() {
                "hour" => ms.div_euclid(3_600_000) * 3_600_000,
                "day" => ms.div_euclid(86_400_000) * 86_400_000,
                "month" => {
                    let (y, m, _, _, _, _) = civil_parts(ms);
                    days_from_civil(y, m, 1) * 86_400_000
                }
                "year" => {
                    let (y, _, _, _, _, _) = civil_parts(ms);
                    days_from_civil(y, 1, 1) * 86_400_000
                }
                other => {
                    return Err(DbError::Semantic(format!(
                        "function 'DATE_TRUNC' does not support unit '{}'",
                        other
                    )))
                }
            };
            Ok(Value::Timestamp(truncated))
        }
        "TO_TEXT" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let out = match &args[0] {
                Value::Text(s) => s.clone(),
                Value::Timestamp(ms) => iso8601_from_millis(*ms),
                other => other.display(),
            };
            Ok(Value::Text(out))
        }
        "TO_INT" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            match &args[0] {
                Value::Integer(i) => Ok(Value::Integer(*i)),
                Value::Timestamp(ms) => Ok(Value::Integer(*ms)),
                Value::Float(f) => Ok(Value::Integer(*f as i64)),
                Value::Bool(b) => Ok(Value::Integer(if *b { 1 } else { 0 })),
                Value::Text(s) => {
                    if let Ok(i) = s.trim().parse::<i64>() {
                        Ok(Value::Integer(i))
                    } else if let Ok(f) = s.trim().parse::<f64>() {
                        Ok(Value::Integer(f as i64))
                    } else {
                        Err(DbError::Semantic(format!(
                            "function 'TO_INT' cannot convert {} to INTEGER",
                            describe(&args[0])
                        )))
                    }
                }
                Value::Null => Ok(Value::Null),
            }
        }
        "TO_FLOAT" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            match args[0].as_f64() {
                Some(f) => Ok(Value::Float(f)),
                None => Err(DbError::Semantic(format!(
                    "function 'TO_FLOAT' cannot convert {} to FLOAT",
                    describe(&args[0])
                ))),
            }
        }
        "TYPEOF" => {
            check_arity(name, args, 1, 1)?;
            Ok(Value::Text(args[0].type_name().to_string()))
        }
        "HEX" => {
            check_arity(name, args, 1, 1)?;
            if any_null(args) {
                return Ok(Value::Null);
            }
            let out = match &args[0] {
                Value::Integer(i) => format!("{:X}", *i as u64),
                Value::Timestamp(ms) => format!("{:X}", *ms as u64),
                Value::Float(f) => format!("{:X}", *f as i64 as u64),
                Value::Bool(b) => format!("{:X}", if *b { 1u64 } else { 0u64 }),
                Value::Text(s) => {
                    let mut hex = String::with_capacity(s.len() * 2);
                    for byte in s.bytes() {
                        hex.push_str(&format!("{:02X}", byte));
                    }
                    hex
                }
                Value::Null => return Ok(Value::Null),
            };
            Ok(Value::Text(out))
        }
        _ => {
            if is_aggregate(&upper) {
                Err(DbError::Semantic(format!(
                    "aggregate function '{}' cannot be used as a scalar",
                    upper
                )))
            } else {
                Err(DbError::Semantic(format!("unknown function '{}'", name)))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Aggregate dispatch
// ---------------------------------------------------------------------------

fn agg_number(name: &str, value: &Value) -> DbResult<f64> {
    match value {
        Value::Integer(i) => Ok(*i as f64),
        Value::Float(f) => Ok(*f),
        Value::Timestamp(ms) => Ok(*ms as f64),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Text(s) => s.trim().parse::<f64>().map_err(|_| {
            DbError::Semantic(format!(
                "function '{}' expects numeric values, got {}",
                normalize(name),
                describe(value)
            ))
        }),
        Value::Null => Err(DbError::Semantic(format!(
            "function '{}' cannot aggregate NULL directly",
            normalize(name)
        ))),
    }
}

/// Evaluates an aggregate over every row's value for that argument, including
/// NULLs. `NULL` entries are skipped by all aggregates.
pub fn call_aggregate(name: &str, values: &[Value]) -> DbResult<Value> {
    let upper = normalize(name);
    match upper.as_str() {
        "COUNT" => {
            let count = values.iter().filter(|v| !v.is_null()).count();
            Ok(Value::Integer(count as i64))
        }
        "SUM" => {
            let mut int_sum: i128 = 0;
            let mut float_sum = 0.0f64;
            let mut all_int = true;
            let mut seen = 0usize;
            for v in values {
                if v.is_null() {
                    continue;
                }
                seen += 1;
                match v {
                    Value::Integer(i) => {
                        int_sum += *i as i128;
                        float_sum += *i as f64;
                    }
                    Value::Timestamp(ms) => {
                        int_sum += *ms as i128;
                        float_sum += *ms as f64;
                    }
                    Value::Bool(b) => {
                        let x = if *b { 1i64 } else { 0i64 };
                        int_sum += x as i128;
                        float_sum += x as f64;
                    }
                    Value::Float(f) => {
                        all_int = false;
                        float_sum += *f;
                    }
                    Value::Text(s) => {
                        let trimmed = s.trim();
                        if let Ok(i) = trimmed.parse::<i64>() {
                            int_sum += i as i128;
                            float_sum += i as f64;
                        } else {
                            let f = agg_number(&upper, v)?;
                            all_int = false;
                            float_sum += f;
                        }
                    }
                    Value::Null => {}
                }
            }
            if seen == 0 {
                return Ok(Value::Null);
            }
            if all_int {
                match i64::try_from(int_sum) {
                    Ok(v) => Ok(Value::Integer(v)),
                    Err(_) => Ok(Value::Float(float_sum)),
                }
            } else {
                Ok(Value::Float(float_sum))
            }
        }
        "AVG" => {
            let mut sum = 0.0f64;
            let mut seen = 0usize;
            for v in values {
                if v.is_null() {
                    continue;
                }
                sum += agg_number(&upper, v)?;
                seen += 1;
            }
            if seen == 0 {
                return Ok(Value::Null);
            }
            Ok(Value::Float(sum / seen as f64))
        }
        "MIN" | "MAX" => {
            let want_max = upper == "MAX";
            let mut best: Option<&Value> = None;
            for v in values {
                if v.is_null() {
                    continue;
                }
                match best {
                    None => best = Some(v),
                    Some(current) => {
                        let ord = v.compare(current)?;
                        if (want_max && ord == Ordering::Greater)
                            || (!want_max && ord == Ordering::Less)
                        {
                            best = Some(v);
                        }
                    }
                }
            }
            Ok(best.cloned().unwrap_or(Value::Null))
        }
        "GROUP_CONCAT" => {
            let mut parts: Vec<String> = Vec::new();
            for v in values {
                if v.is_null() {
                    continue;
                }
                parts.push(text_of(v));
            }
            if parts.is_empty() {
                return Ok(Value::Null);
            }
            Ok(Value::Text(parts.join(",")))
        }
        "STDDEV" => {
            let mut nums: Vec<f64> = Vec::new();
            for v in values {
                if v.is_null() {
                    continue;
                }
                nums.push(agg_number(&upper, v)?);
            }
            if nums.is_empty() {
                return Ok(Value::Null);
            }
            let n = nums.len() as f64;
            let mean = nums.iter().sum::<f64>() / n;
            let variance = nums.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / n;
            Ok(Value::Float(variance.sqrt()))
        }
        _ => Err(DbError::Semantic(format!("unknown function '{}'", name))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Text(s.to_string())
    }

    fn ts(iso: &str) -> Value {
        Value::Timestamp(parse_iso8601(iso).expect("valid iso timestamp"))
    }

    fn aggregate_err(name: &str, args: &[Value]) -> DbError {
        match call_scalar(name, args) {
            Err(e) => e,
            Ok(other) => panic!("expected error, got {:?}", other),
        }
    }

    #[test]
    fn case_insensitive_names() {
        assert_eq!(call_scalar("upper", &[text("crab")]).expect("upper"), text("CRAB"));
        assert_eq!(call_scalar("UpPeR", &[text("crab")]).expect("upper"), text("CRAB"));
        assert!(is_scalar("abs"));
        assert!(is_scalar("Abs"));
        assert!(is_aggregate("Count"));
        assert!(!is_scalar("sum"));
        assert!(!is_aggregate("upper"));
        assert!(!is_scalar("no_such_function"));
        assert!(!is_aggregate("no_such_function"));
    }

    #[test]
    fn string_case_and_length() {
        assert_eq!(call_scalar("LOWER", &[text("DaTaCiAn")]).expect("lower"), text("datacian"));
        assert_eq!(call_scalar("LENGTH", &[text("datacian")]).expect("length"), Value::Integer(8));
        assert_eq!(call_scalar("LENGTH", &[text("")]).expect("length"), Value::Integer(0));
        assert_eq!(call_scalar("LENGTH", &[text("héllo")]).expect("length"), Value::Integer(5));
    }

    #[test]
    fn trim_family() {
        assert_eq!(call_scalar("TRIM", &[text("  crab  ")]).expect("trim"), text("crab"));
        assert_eq!(call_scalar("LTRIM", &[text("  crab  ")]).expect("ltrim"), text("crab  "));
        assert_eq!(call_scalar("RTRIM", &[text("  crab  ")]).expect("rtrim"), text("  crab"));
    }

    #[test]
    fn substr_is_one_indexed() {
        let s = text("abcdef");
        assert_eq!(
            call_scalar("SUBSTR", &[s.clone(), Value::Integer(1), Value::Integer(3)]).expect("substr"),
            text("abc")
        );
        assert_eq!(
            call_scalar("SUBSTR", &[s.clone(), Value::Integer(2), Value::Integer(3)]).expect("substr"),
            text("bcd")
        );
        assert_eq!(
            call_scalar("SUBSTR", &[s.clone(), Value::Integer(4)]).expect("substr"),
            text("def")
        );
    }

    #[test]
    fn substr_edge_cases() {
        let s = text("abcdef");
        assert_eq!(
            call_scalar("SUBSTR", &[s.clone(), Value::Integer(10)]).expect("substr"),
            text("")
        );
        assert_eq!(
            call_scalar("SUBSTR", &[s.clone(), Value::Integer(2), Value::Integer(0)]).expect("substr"),
            text("")
        );
        assert_eq!(
            call_scalar("SUBSTR", &[s.clone(), Value::Integer(2), Value::Integer(-3)]).expect("substr"),
            text("")
        );
        assert_eq!(
            call_scalar("SUBSTR", &[s.clone(), Value::Integer(0), Value::Integer(2)]).expect("substr"),
            text("ab")
        );
        assert_eq!(
            call_scalar("SUBSTR", &[s, Value::Integer(-2)]).expect("substr"),
            text("ef")
        );
        assert_eq!(
            call_scalar("SUBSTR", &[text("héllo"), Value::Integer(2), Value::Integer(2)]).expect("substr"),
            text("él")
        );
    }

    #[test]
    fn replace_instr_reverse() {
        assert_eq!(
            call_scalar("REPLACE", &[text("a-b-c"), text("-"), text("+")]).expect("replace"),
            text("a+b+c")
        );
        assert_eq!(
            call_scalar("INSTR", &[text("datacian"), text("tac")]).expect("instr"),
            Value::Integer(3)
        );
        assert_eq!(
            call_scalar("INSTR", &[text("datacian"), text("zzz")]).expect("instr"),
            Value::Integer(0)
        );
        assert_eq!(call_scalar("REVERSE", &[text("abc")]).expect("reverse"), text("cba"));
    }

    #[test]
    fn concat_and_slicing() {
        assert_eq!(
            call_scalar("CONCAT", &[text("a"), Value::Integer(2), Value::Bool(true)]).expect("concat"),
            text("a2true")
        );
        assert_eq!(
            call_scalar("CONCAT_WS", &[text("-"), text("a"), text("b"), text("c")]).expect("concat_ws"),
            text("a-b-c")
        );
        assert_eq!(call_scalar("LEFT", &[text("abcdef"), Value::Integer(3)]).expect("left"), text("abc"));
        assert_eq!(call_scalar("RIGHT", &[text("abcdef"), Value::Integer(2)]).expect("right"), text("ef"));
        assert_eq!(call_scalar("LEFT", &[text("abc"), Value::Integer(99)]).expect("left"), text("abc"));
    }

    #[test]
    fn padding_functions() {
        assert_eq!(
            call_scalar("LPAD", &[text("7"), Value::Integer(4), text("0")]).expect("lpad"),
            text("0007")
        );
        assert_eq!(
            call_scalar("RPAD", &[text("ab"), Value::Integer(5), text("xy")]).expect("rpad"),
            text("abxyx")
        );
        assert_eq!(
            call_scalar("LPAD", &[text("abcdef"), Value::Integer(3), text("0")]).expect("lpad"),
            text("abc")
        );
    }

    #[test]
    fn null_propagation_on_scalars() {
        assert_eq!(call_scalar("ABS", &[Value::Null]).expect("abs"), Value::Null);
        assert_eq!(call_scalar("UPPER", &[Value::Null]).expect("upper"), Value::Null);
        assert_eq!(
            call_scalar("SUBSTR", &[Value::Null, Value::Integer(1)]).expect("substr"),
            Value::Null
        );
        assert_eq!(
            call_scalar("SUBSTR", &[text("abc"), Value::Null]).expect("substr"),
            Value::Null
        );
        assert_eq!(
            call_scalar("POWER", &[Value::Integer(2), Value::Null]).expect("power"),
            Value::Null
        );
        assert_eq!(
            call_scalar("CONCAT", &[text("a"), Value::Null]).expect("concat"),
            Value::Null
        );
        assert_eq!(
            call_scalar("ROUND", &[Value::Float(1.5), Value::Null]).expect("round"),
            Value::Null
        );
    }

    #[test]
    fn coalesce_ifnull_nullif() {
        assert_eq!(
            call_scalar("COALESCE", &[Value::Null, Value::Null, Value::Integer(7)]).expect("coalesce"),
            Value::Integer(7)
        );
        assert_eq!(
            call_scalar("COALESCE", &[Value::Null, Value::Null]).expect("coalesce"),
            Value::Null
        );
        assert_eq!(
            call_scalar("IFNULL", &[Value::Null, text("fallback")]).expect("ifnull"),
            text("fallback")
        );
        assert_eq!(
            call_scalar("IFNULL", &[text("keep"), text("fallback")]).expect("ifnull"),
            text("keep")
        );
        assert_eq!(
            call_scalar("NULLIF", &[Value::Integer(3), Value::Integer(3)]).expect("nullif"),
            Value::Null
        );
        assert_eq!(
            call_scalar("NULLIF", &[Value::Integer(3), Value::Integer(4)]).expect("nullif"),
            Value::Integer(3)
        );
        assert_eq!(
            call_scalar("NULLIF", &[Value::Integer(3), Value::Null]).expect("nullif"),
            Value::Integer(3)
        );
    }

    #[test]
    fn greatest_and_least() {
        let args = [Value::Integer(3), Value::Float(9.5), Value::Integer(-2)];
        assert_eq!(call_scalar("GREATEST", &args).expect("greatest"), Value::Float(9.5));
        assert_eq!(call_scalar("LEAST", &args).expect("least"), Value::Integer(-2));
        assert_eq!(
            call_scalar("GREATEST", &[Value::Integer(1), Value::Null]).expect("greatest"),
            Value::Null
        );
    }

    #[test]
    fn rounding_and_integer_math() {
        assert_eq!(call_scalar("ABS", &[Value::Integer(-5)]).expect("abs"), Value::Integer(5));
        assert_eq!(call_scalar("ABS", &[Value::Float(-2.5)]).expect("abs"), Value::Float(2.5));
        assert_eq!(call_scalar("ROUND", &[Value::Float(3.6)]).expect("round"), Value::Integer(4));
        assert_eq!(
            call_scalar("ROUND", &[Value::Float(3.14159), Value::Integer(2)]).expect("round"),
            Value::Float(3.14)
        );
        assert_eq!(call_scalar("FLOOR", &[Value::Float(3.9)]).expect("floor"), Value::Integer(3));
        assert_eq!(call_scalar("CEIL", &[Value::Float(3.1)]).expect("ceil"), Value::Integer(4));
        assert_eq!(call_scalar("SIGN", &[Value::Integer(-9)]).expect("sign"), Value::Integer(-1));
        assert_eq!(call_scalar("SIGN", &[Value::Integer(0)]).expect("sign"), Value::Integer(0));
        assert_eq!(call_scalar("SIGN", &[Value::Integer(9)]).expect("sign"), Value::Integer(1));
    }

    #[test]
    fn sqrt_power_mod() {
        assert_eq!(call_scalar("SQRT", &[Value::Integer(9)]).expect("sqrt"), Value::Float(3.0));
        assert_eq!(
            call_scalar("POWER", &[Value::Integer(2), Value::Integer(10)]).expect("power"),
            Value::Float(1024.0)
        );
        assert_eq!(
            call_scalar("MOD", &[Value::Integer(17), Value::Integer(5)]).expect("mod"),
            Value::Integer(2)
        );
        assert_eq!(
            call_scalar("MOD", &[Value::Float(5.5), Value::Float(2.0)]).expect("mod"),
            Value::Float(1.5)
        );
        assert!(call_scalar("SQRT", &[Value::Integer(-1)]).is_err());
        assert!(call_scalar("MOD", &[Value::Integer(1), Value::Integer(0)]).is_err());
    }

    #[test]
    fn non_numeric_arithmetic_names_the_value() {
        let err = aggregate_err("ABS", &[text("not-a-number")]);
        match err {
            DbError::Semantic(msg) => {
                assert!(msg.contains("ABS"), "message missing function name: {}", msg);
                assert!(msg.contains("not-a-number"), "message missing value: {}", msg);
            }
            other => panic!("expected semantic error, got {:?}", other),
        }
        assert!(call_scalar("SQRT", &[text("crab")]).is_err());
        assert!(call_scalar("POWER", &[Value::Integer(2), text("x")]).is_err());
    }

    #[test]
    fn conversion_and_type_helpers() {
        assert_eq!(call_scalar("TYPEOF", &[Value::Integer(1)]).expect("typeof"), text("INTEGER"));
        assert_eq!(call_scalar("TYPEOF", &[Value::Null]).expect("typeof"), text("NULL"));
        assert_eq!(call_scalar("TYPEOF", &[text("x")]).expect("typeof"), text("TEXT"));
        assert_eq!(
            call_scalar("TO_TEXT", &[Value::Integer(42)]).expect("to_text"),
            text("42")
        );
        assert_eq!(
            call_scalar("TO_INT", &[text("42")]).expect("to_int"),
            Value::Integer(42)
        );
        assert_eq!(
            call_scalar("TO_INT", &[Value::Float(3.9)]).expect("to_int"),
            Value::Integer(3)
        );
        assert_eq!(
            call_scalar("TO_FLOAT", &[text("2.5")]).expect("to_float"),
            Value::Float(2.5)
        );
        assert!(call_scalar("TO_INT", &[text("abc")]).is_err());
        assert_eq!(call_scalar("TO_INT", &[Value::Null]).expect("to_int"), Value::Null);
    }

    #[test]
    fn hex_rendering() {
        assert_eq!(call_scalar("HEX", &[Value::Integer(255)]).expect("hex"), text("FF"));
        assert_eq!(call_scalar("HEX", &[text("AB")]).expect("hex"), text("4142"));
        assert_eq!(call_scalar("HEX", &[Value::Null]).expect("hex"), Value::Null);
    }

    #[test]
    fn now_and_today() {
        let before = now_millis();
        let now = call_scalar("NOW", &[]).expect("now");
        let current = call_scalar("current_timestamp", &[]).expect("current_timestamp");
        let today = call_scalar("TODAY", &[]).expect("today");
        let after = now_millis();
        match now {
            Value::Timestamp(ms) => assert!(ms >= before && ms <= after),
            other => panic!("NOW returned {:?}", other),
        }
        match current {
            Value::Timestamp(ms) => assert!(ms >= before && ms <= after),
            other => panic!("CURRENT_TIMESTAMP returned {:?}", other),
        }
        match today {
            Value::Timestamp(ms) => {
                assert_eq!(ms.rem_euclid(86_400_000), 0);
                assert!(ms <= after);
            }
            other => panic!("TODAY returned {:?}", other),
        }
    }

    #[test]
    fn timestamp_extraction() {
        let value = ts("2026-12-15T09:30:45Z");
        assert_eq!(call_scalar("YEAR", &[value.clone()]).expect("year"), Value::Integer(2026));
        assert_eq!(call_scalar("MONTH", &[value.clone()]).expect("month"), Value::Integer(12));
        assert_eq!(call_scalar("DAY", &[value.clone()]).expect("day"), Value::Integer(15));
        assert_eq!(call_scalar("HOUR", &[value.clone()]).expect("hour"), Value::Integer(9));
        assert_eq!(call_scalar("MINUTE", &[value.clone()]).expect("minute"), Value::Integer(30));
        assert_eq!(call_scalar("SECOND", &[value.clone()]).expect("second"), Value::Integer(45));
        assert_eq!(call_scalar("DATE", &[value]).expect("date"), text("2026-12-15"));
    }

    #[test]
    fn timestamp_accepts_integer_and_text() {
        let ms = parse_iso8601("2026-12-15T09:30:45Z").expect("iso");
        assert_eq!(
            call_scalar("YEAR", &[Value::Integer(ms)]).expect("year"),
            Value::Integer(2026)
        );
        assert_eq!(
            call_scalar("YEAR", &[text("2026-12-15 09:30:45")]).expect("year"),
            Value::Integer(2026)
        );
        assert!(call_scalar("YEAR", &[text("not-a-date")]).is_err());
    }

    #[test]
    fn date_trunc_units() {
        let value = ts("2026-12-15T09:30:45Z");
        assert_eq!(
            call_scalar("DATE_TRUNC", &[text("hour"), value.clone()]).expect("trunc hour"),
            ts("2026-12-15T09:00:00Z")
        );
        assert_eq!(
            call_scalar("DATE_TRUNC", &[text("day"), value.clone()]).expect("trunc day"),
            ts("2026-12-15T00:00:00Z")
        );
        assert_eq!(
            call_scalar("DATE_TRUNC", &[text("month"), value.clone()]).expect("trunc month"),
            ts("2026-12-01T00:00:00Z")
        );
        assert_eq!(
            call_scalar("DATE_TRUNC", &[text("year"), value.clone()]).expect("trunc year"),
            ts("2026-01-01T00:00:00Z")
        );
        let err = aggregate_err("DATE_TRUNC", &[text("week"), value]);
        match err {
            DbError::Semantic(msg) => assert!(msg.contains("week"), "message missing unit: {}", msg),
            other => panic!("expected semantic error, got {:?}", other),
        }
    }

    #[test]
    fn unknown_functions_are_semantic_errors() {
        match call_scalar("frobnicate", &[]) {
            Err(DbError::Semantic(msg)) => assert_eq!(msg, "unknown function 'frobnicate'"),
            other => panic!("expected semantic error, got {:?}", other),
        }
        match call_aggregate("frobnicate", &[]) {
            Err(DbError::Semantic(msg)) => assert_eq!(msg, "unknown function 'frobnicate'"),
            other => panic!("expected semantic error, got {:?}", other),
        }
        assert!(call_aggregate("upper", &[]).is_err());
    }

    #[test]
    fn arity_errors_name_function_and_signature() {
        match call_scalar("ABS", &[]) {
            Err(DbError::Semantic(msg)) => {
                assert!(msg.contains("ABS"), "missing name: {}", msg);
                assert!(msg.contains("ABS(x)"), "missing signature: {}", msg);
            }
            other => panic!("expected semantic error, got {:?}", other),
        }
        match call_scalar("round", &[Value::Integer(1), Value::Integer(2), Value::Integer(3)]) {
            Err(DbError::Semantic(msg)) => {
                assert!(msg.contains("ROUND"), "missing name: {}", msg);
                assert!(msg.contains("ROUND(x[, digits])"), "missing signature: {}", msg);
            }
            other => panic!("expected semantic error, got {:?}", other),
        }
        assert!(call_scalar("NOW", &[Value::Integer(0)]).is_err());
        assert!(call_scalar("IFNULL", &[Value::Null]).is_err());
    }

    #[test]
    fn aggregate_count_skips_nulls_and_handles_empty() {
        assert_eq!(call_aggregate("COUNT", &[]).expect("count"), Value::Integer(0));
        assert_eq!(
            call_aggregate("COUNT", &[Value::Null, Value::Null]).expect("count"),
            Value::Integer(0)
        );
        let values = vec![Value::Integer(1), Value::Null, Value::Integer(3), Value::Integer(5)];
        assert_eq!(call_aggregate("count", &values).expect("count"), Value::Integer(3));
    }

    #[test]
    fn aggregate_sum_and_avg_empty_set_is_null() {
        assert_eq!(call_aggregate("SUM", &[]).expect("sum"), Value::Null);
        assert_eq!(
            call_aggregate("SUM", &[Value::Null, Value::Null]).expect("sum"),
            Value::Null
        );
        assert_eq!(call_aggregate("AVG", &[]).expect("avg"), Value::Null);
        assert_eq!(
            call_aggregate("AVG", &[Value::Null]).expect("avg"),
            Value::Null
        );
    }

    #[test]
    fn aggregate_sum_and_avg_coerce_numeric_text() {
        let values = vec![text("1.5"), text("2.5"), Value::Null, text("3")];
        assert_eq!(call_aggregate("SUM", &values).expect("sum"), Value::Float(7.0));
        assert_eq!(call_aggregate("AVG", &values).expect("avg"), Value::Float(7.0 / 3.0));
        assert!(call_aggregate("SUM", &[text("abc")]).is_err());
    }

    #[test]
    fn aggregate_min_max_compare_values() {
        assert_eq!(call_aggregate("MIN", &[]).expect("min"), Value::Null);
        assert_eq!(call_aggregate("MAX", &[]).expect("max"), Value::Null);
        let values = vec![Value::Integer(4), Value::Null, Value::Integer(-1), Value::Integer(9)];
        assert_eq!(call_aggregate("MIN", &values).expect("min"), Value::Integer(-1));
        assert_eq!(call_aggregate("MAX", &values).expect("max"), Value::Integer(9));
        let words = vec![text("pear"), text("apple"), text("zebra")];
        assert_eq!(call_aggregate("MIN", &words).expect("min"), text("apple"));
        assert_eq!(call_aggregate("MAX", &words).expect("max"), text("zebra"));
    }

    #[test]
    fn aggregate_group_concat_skips_nulls() {
        let values = vec![Value::Integer(1), Value::Null, Value::Integer(3), Value::Integer(5)];
        assert_eq!(
            call_aggregate("group_concat", &values).expect("group_concat"),
            text("1,3,5")
        );
        assert_eq!(
            call_aggregate("GROUP_CONCAT", &[Value::Null]).expect("group_concat"),
            Value::Null
        );
        assert_eq!(
            call_aggregate("GROUP_CONCAT", &[text("a"), text("b")]).expect("group_concat"),
            text("a,b")
        );
    }

    #[test]
    fn aggregate_stddev_population() {
        let values = vec![
            Value::Integer(2),
            Value::Integer(4),
            Value::Integer(4),
            Value::Integer(4),
            Value::Integer(5),
            Value::Integer(5),
            Value::Integer(7),
            Value::Integer(9),
        ];
        assert_eq!(call_aggregate("STDDEV", &values).expect("stddev"), Value::Float(2.0));
        assert_eq!(call_aggregate("STDDEV", &[]).expect("stddev"), Value::Null);
        assert_eq!(
            call_aggregate("STDDEV", &[Value::Null, text("4"), text("4")]).expect("stddev"),
            Value::Float(0.0)
        );
    }

    #[test]
    fn catalog_lists_every_function_once() {
        let entries = catalog();
        assert_eq!(entries.len(), SCALARS.len() + AGGREGATES.len());
        let mut names: Vec<&str> = Vec::new();
        for entry in &entries {
            assert!(!names.contains(&entry.name), "duplicate catalog entry {}", entry.name);
            names.push(entry.name);
            assert!(!entry.description.is_empty());
            assert!(!entry.description.contains('\n'));
            assert_eq!(signature(entry.name), Some(entry.signature));
            if entry.kind == "scalar" {
                assert!(is_scalar(entry.name));
                assert!(!is_aggregate(entry.name));
            } else {
                assert_eq!(entry.kind, "aggregate");
                assert!(is_aggregate(entry.name));
                assert!(!is_scalar(entry.name));
            }
        }
        for required in [
            "ABS",
            "ROUND",
            "FLOOR",
            "CEIL",
            "SQRT",
            "POWER",
            "MOD",
            "SIGN",
            "LENGTH",
            "LOWER",
            "UPPER",
            "TRIM",
            "LTRIM",
            "RTRIM",
            "SUBSTR",
            "REPLACE",
            "INSTR",
            "CONCAT",
            "CONCAT_WS",
            "LEFT",
            "RIGHT",
            "REVERSE",
            "LPAD",
            "RPAD",
            "COALESCE",
            "IFNULL",
            "NULLIF",
            "GREATEST",
            "LEAST",
            "NOW",
            "TODAY",
            "CURRENT_TIMESTAMP",
            "YEAR",
            "MONTH",
            "DAY",
            "HOUR",
            "MINUTE",
            "SECOND",
            "DATE_TRUNC",
            "TO_TEXT",
            "TO_INT",
            "TO_FLOAT",
            "TYPEOF",
        ] {
            assert!(names.contains(&required), "catalog missing scalar {}", required);
        }
        for required in ["COUNT", "SUM", "AVG", "MIN", "MAX", "GROUP_CONCAT", "STDDEV"] {
            assert!(names.contains(&required), "catalog missing aggregate {}", required);
        }
    }

    #[test]
    fn signature_lookup_is_case_insensitive() {
        assert_eq!(signature("abs"), Some("ABS(x)"));
        assert_eq!(signature("SubStr"), Some("SUBSTR(s, start[, len])"));
        assert_eq!(signature("group_concat"), Some("GROUP_CONCAT(v[, sep])"));
        assert_eq!(signature("does_not_exist"), None);
    }
}
