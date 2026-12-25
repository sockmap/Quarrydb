use crate::error::{Error, Result};
use crate::expr::{Expr, finite};
use crate::value::{DataType, Value};
use std::cmp::Ordering;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Function {
    Abs,
    Ceil,
    Coalesce,
    Day,
    Floor,
    Greatest,
    JsonGet,
    Least,
    Length,
    Lower,
    Ltrim,
    Month,
    Nullif,
    Replace,
    Round,
    Rtrim,
    Substr,
    Trim,
    Upper,
    Year,
}

pub struct Signature {
    pub function: Function,
    pub name: &'static str,
    pub usage: &'static str,
    pub min_args: usize,
    pub max_args: usize,
    pub params: Params,
    pub returns: Returns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Params {
    Number,
    NumberThenInteger,
    Text,
    TextThenIntegers,
    SameType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Returns {
    Common,
    Fixed(DataType),
}

const UNLIMITED: usize = 64;

macro_rules! signature {
    ($function:ident, $name:literal, $usage:literal, $min:expr, $max:expr, $params:ident, $returns:expr) => {
        Signature {
            function: Function::$function,
            name: $name,
            usage: $usage,
            min_args: $min,
            max_args: $max,
            params: Params::$params,
            returns: $returns,
        }
    };
}

const TEXT: Returns = Returns::Fixed(DataType::Text);
const INTEGER: Returns = Returns::Fixed(DataType::Integer);
const DOUBLE: Returns = Returns::Fixed(DataType::Double);

pub const FUNCTIONS: [Signature; 20] = [
    signature!(Abs, "abs", "abs(number)", 1, 1, Number, Returns::Common),
    signature!(Ceil, "ceil", "ceil(number)", 1, 1, Number, DOUBLE),
    signature!(
        Coalesce,
        "coalesce",
        "coalesce(value, ...)",
        1,
        UNLIMITED,
        SameType,
        Returns::Common
    ),
    signature!(Day, "day", "day(iso_date)", 1, 1, Text, INTEGER),
    signature!(Floor, "floor", "floor(number)", 1, 1, Number, DOUBLE),
    signature!(
        Greatest,
        "greatest",
        "greatest(value, ...)",
        1,
        UNLIMITED,
        SameType,
        Returns::Common
    ),
    signature!(
        JsonGet,
        "json_get",
        "json_get(json, 'path.to.0')",
        2,
        2,
        Text,
        TEXT
    ),
    signature!(
        Least,
        "least",
        "least(value, ...)",
        1,
        UNLIMITED,
        SameType,
        Returns::Common
    ),
    signature!(Length, "length", "length(text)", 1, 1, Text, INTEGER),
    signature!(Lower, "lower", "lower(text)", 1, 1, Text, TEXT),
    signature!(
        Ltrim,
        "ltrim",
        "ltrim(text [, characters])",
        1,
        2,
        Text,
        TEXT
    ),
    signature!(Month, "month", "month(iso_date)", 1, 1, Text, INTEGER),
    signature!(
        Nullif,
        "nullif",
        "nullif(value, value)",
        2,
        2,
        SameType,
        Returns::Common
    ),
    signature!(
        Replace,
        "replace",
        "replace(text, find, replacement)",
        3,
        3,
        Text,
        TEXT
    ),
    signature!(
        Round,
        "round",
        "round(number [, digits])",
        1,
        2,
        NumberThenInteger,
        DOUBLE
    ),
    signature!(
        Rtrim,
        "rtrim",
        "rtrim(text [, characters])",
        1,
        2,
        Text,
        TEXT
    ),
    signature!(
        Substr,
        "substr",
        "substr(text, start [, length])",
        2,
        3,
        TextThenIntegers,
        TEXT
    ),
    signature!(Trim, "trim", "trim(text [, characters])", 1, 2, Text, TEXT),
    signature!(Upper, "upper", "upper(text)", 1, 1, Text, TEXT),
    signature!(Year, "year", "year(iso_date)", 1, 1, Text, INTEGER),
];

pub fn lookup(name: &str) -> Option<&'static Signature> {
    let canonical = match name.to_ascii_lowercase().as_str() {
        "ifnull" => "coalesce".to_string(),
        "ceiling" => "ceil".to_string(),
        "substring" => "substr".to_string(),
        other => other.to_string(),
    };
    FUNCTIONS
        .iter()
        .find(|signature| signature.name == canonical)
}

impl Function {
    pub fn signature(self) -> &'static Signature {
        &FUNCTIONS[self as usize]
    }

    pub fn can_fail(self) -> bool {
        matches!(self, Function::Abs | Function::Round | Function::Replace)
    }

    pub fn eval(self, args: &[Expr], row: &[Value]) -> Result<Value> {
        match self {
            Function::Coalesce => coalesce(args, row),
            Function::Greatest => extreme(args, row, Ordering::Greater),
            Function::Least => extreme(args, row, Ordering::Less),
            Function::Nullif => nullif(&args[0].eval(row)?, &args[1].eval(row)?),
            _ => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    let value = arg.eval(row)?;
                    if value.is_null() {
                        return Ok(Value::Null);
                    }
                    values.push(value);
                }
                self.apply(&values)
            }
        }
    }

    fn apply(self, values: &[Value]) -> Result<Value> {
        match (self, values) {
            (Function::Abs, [Value::Int(number)]) => number
                .checked_abs()
                .map(Value::Int)
                .ok_or_else(|| Error::execution("abs() overflowed a 64-bit integer")),
            (Function::Abs, [Value::Float(number)]) => Ok(Value::Float(number.abs())),
            (Function::Ceil, [number]) => Ok(Value::Float(as_double(number).ceil())),
            (Function::Floor, [number]) => Ok(Value::Float(as_double(number).floor())),
            (Function::Round, [number]) => Ok(Value::Float(as_double(number).round())),
            (Function::Round, [number, Value::Int(digits)]) => round(as_double(number), *digits),
            (Function::Year, [Value::Text(date)]) => Ok(date_part(date, 0)),
            (Function::Month, [Value::Text(date)]) => Ok(date_part(date, 1)),
            (Function::Day, [Value::Text(date)]) => Ok(date_part(date, 2)),
            (Function::JsonGet, [Value::Text(json), Value::Text(path)]) => Ok(json_get(json, path)),
            (Function::Length, [Value::Text(text)]) => Ok(Value::Int(text.chars().count() as i64)),
            (Function::Lower, [Value::Text(text)]) => Ok(Value::text(text.to_lowercase())),
            (Function::Upper, [Value::Text(text)]) => Ok(Value::text(text.to_uppercase())),
            (
                Function::Trim | Function::Ltrim | Function::Rtrim,
                [Value::Text(text), rest @ ..],
            ) => Ok(Value::text(self.trimmed(text, rest))),
            (Function::Replace, [Value::Text(text), Value::Text(find), Value::Text(with)]) => {
                replace(text, find, with)
            }
            (Function::Substr, [Value::Text(text), Value::Int(start)]) => {
                Ok(substr(text, *start, None))
            }
            (Function::Substr, [Value::Text(text), Value::Int(start), Value::Int(length)]) => {
                Ok(substr(text, *start, Some(*length)))
            }
            _ => Err(Error::execution(format!(
                "{} received arguments it cannot use",
                self.signature().usage
            ))),
        }
    }

    fn trimmed<'a>(self, text: &'a str, rest: &[Value]) -> &'a str {
        let set: Vec<char> = match rest {
            [Value::Text(set)] => set.chars().collect(),
            _ => vec![' '],
        };
        let listed = |c: char| set.contains(&c);
        match self {
            Function::Ltrim => text.trim_start_matches(listed),
            Function::Rtrim => text.trim_end_matches(listed),
            _ => text.trim_matches(listed),
        }
    }
}

const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;

fn replace(text: &Arc<str>, find: &str, with: &str) -> Result<Value> {
    if find.is_empty() {
        return Ok(Value::Text(text.clone()));
    }
    let matches = text.matches(find).count();
    if text.len() + matches * with.len() > MAX_TEXT_BYTES {
        return Err(Error::execution(
            "replace() would create more than 64 MiB of text",
        ));
    }
    Ok(Value::text(text.replace(find, with)))
}

fn as_double(value: &Value) -> f64 {
    match value {
        Value::Int(number) => *number as f64,
        Value::Float(number) => *number,
        _ => 0.0,
    }
}

fn round(number: f64, digits: i64) -> Result<Value> {
    let digits = digits.clamp(0, 15) as i32;
    let scale = 10_f64.powi(digits);
    let scaled = number * scale;
    if scaled.abs() >= 9_007_199_254_740_992.0 {
        return Ok(Value::Float(number));
    }
    finite(scaled.round() / scale)
}

fn coalesce(args: &[Expr], row: &[Value]) -> Result<Value> {
    for arg in args {
        let value = arg.eval(row)?;
        if !value.is_null() {
            return Ok(value);
        }
    }
    Ok(Value::Null)
}

fn extreme(args: &[Expr], row: &[Value], wanted: Ordering) -> Result<Value> {
    let mut best = args[0].eval(row)?;
    for arg in &args[1..] {
        let value = arg.eval(row)?;
        if best.is_null() || value.is_null() {
            return Ok(Value::Null);
        }
        if value.compare(&best) == wanted {
            best = value;
        }
    }
    Ok(best)
}

fn nullif(value: &Value, unwanted: &Value) -> Result<Value> {
    let equal = !unwanted.is_null() && value.compare(unwanted).is_eq();
    Ok(if equal { Value::Null } else { value.clone() })
}

fn substr(text: &str, start: i64, length: Option<i64>) -> Value {
    let count = text.chars().count() as i128;
    let mut first = i128::from(start);
    let mut remaining = i128::from(length.unwrap_or(i64::MAX));
    if first < 0 {
        first += count;
        if first < 0 {
            if remaining >= 0 {
                remaining = (remaining + first).max(0);
            }
            first = 0;
        }
    } else if first > 0 {
        first -= 1;
    } else if remaining > 0 && length.is_some() {
        remaining -= 1;
    }
    if remaining < 0 {
        let end = first;
        first = (first + remaining).max(0);
        remaining = end - first;
    }
    Value::Text(
        text.chars()
            .skip(first.max(0) as usize)
            .take(remaining as usize)
            .collect::<String>()
            .into(),
    )
}

fn date_part(date: &str, part: usize) -> Value {
    parse_date(date).map_or(Value::Null, |parts| Value::Int(parts[part]))
}

fn parse_date(text: &str) -> Option<[i64; 3]> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() >= 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && matches!(bytes.get(10), None | Some(b'T' | b't' | b' '));
    if !shaped {
        return None;
    }
    let number = |from: usize, to: usize| {
        let digits = &bytes[from..to];
        digits.iter().all(u8::is_ascii_digit).then(|| {
            digits
                .iter()
                .fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0'))
        })
    };
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (1..=days).contains(&day).then_some([year, month, day])
}

fn json_get(json: &str, path: &str) -> Value {
    let Ok(document) = serde_json::from_str::<serde_json::Value>(json) else {
        return Value::Null;
    };
    let mut current = &document;
    for step in path.split('.') {
        let next = match current {
            serde_json::Value::Array(items) => {
                step.parse().ok().and_then(|index: usize| items.get(index))
            }
            other => other.get(step),
        };
        match next {
            Some(found) => current = found,
            None => return Value::Null,
        }
    }
    match current {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::String(text) => Value::text(text),
        other => Value::text(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_order_matches_the_enum() {
        for (index, signature) in FUNCTIONS.iter().enumerate() {
            assert_eq!(signature.function as usize, index, "{}", signature.name);
        }
    }

    #[test]
    fn dates_are_validated() {
        assert_eq!(date_part("2024-02-29", 2), Value::Int(29));
        assert_eq!(date_part("2023-02-29", 2), Value::Null);
        assert_eq!(date_part("2024-11-05T10:00:00Z", 1), Value::Int(11));
        assert_eq!(date_part("2024-1-5", 1), Value::Null);
        assert_eq!(date_part("2024-01-05x", 1), Value::Null);
        assert_eq!(date_part("éééééé", 1), Value::Null);
    }

    #[test]
    fn json_paths_reach_nested_values() {
        let json = r#"{"a":{"b":[10,{"c":"x"}]},"n":null}"#;
        assert_eq!(json_get(json, "a.b.0"), Value::text("10"));
        assert_eq!(json_get(json, "a.b.1.c"), Value::text("x"));
        assert_eq!(json_get(json, "a.b"), Value::text(r#"[10,{"c":"x"}]"#));
        assert_eq!(json_get(json, "n"), Value::Null);
        assert_eq!(json_get(json, "a.z"), Value::Null);
        assert_eq!(json_get("not json", "a"), Value::Null);
    }

    #[test]
    fn rounding_leaves_large_numbers_alone() {
        assert_eq!(round(2.5, 0).unwrap(), Value::Float(3.0));
        assert_eq!(round(-2.5, 0).unwrap(), Value::Float(-3.0));
        assert_eq!(round(1.25, 1).unwrap(), Value::Float(1.3));
        assert_eq!(round(1e300, 5).unwrap(), Value::Float(1e300));
    }

    #[test]
    fn substr_accepts_extreme_arguments() {
        assert_eq!(
            substr("stone", i64::MIN, Some(i64::MAX)),
            Value::text("ston")
        );
        assert_eq!(substr("stone", -7, None), Value::text("stone"));
        assert_eq!(
            substr("stone", i64::MAX, Some(i64::MIN)),
            Value::text("stone")
        );
        assert_eq!(substr("stone", -3, None), Value::text("one"));
        assert_eq!(substr("stone", 0, Some(2)), Value::text("s"));
    }
}
