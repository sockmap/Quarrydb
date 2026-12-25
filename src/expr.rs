use crate::ast::BinaryOp;
use crate::error::{Error, Result};
use crate::functions::Function;
use crate::value::{DataType, Value};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Column(usize),
    Literal(Value),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    IsNull {
        operand: Box<Expr>,
        negated: bool,
    },
    IsBool {
        operand: Box<Expr>,
        value: bool,
        negated: bool,
    },
    IsDistinct {
        left: Box<Expr>,
        right: Box<Expr>,
        negated: bool,
    },
    InList {
        operand: Box<Expr>,
        list: Vec<Expr>,
        negated: bool,
    },
    Like {
        operand: Box<Expr>,
        pattern: Box<Expr>,
        escape: Option<char>,
        ignore_case: bool,
        negated: bool,
    },
    Case {
        branches: Vec<(Expr, Expr)>,
        otherwise: Box<Expr>,
    },
    Cast {
        operand: Box<Expr>,
        target: DataType,
        lenient: bool,
    },
    Call {
        function: Function,
        args: Vec<Expr>,
    },
}

impl Expr {
    pub fn children(&self) -> Vec<&Expr> {
        match self {
            Expr::Column(_) | Expr::Literal(_) => Vec::new(),
            Expr::Not(operand)
            | Expr::Negate(operand)
            | Expr::IsNull { operand, .. }
            | Expr::IsBool { operand, .. }
            | Expr::Cast { operand, .. } => vec![operand],
            Expr::And(items) | Expr::Or(items) | Expr::Call { args: items, .. } => {
                items.iter().collect()
            }
            Expr::Binary { left, right, .. } | Expr::IsDistinct { left, right, .. } => {
                vec![left, right]
            }
            Expr::InList { operand, list, .. } => {
                std::iter::once(operand.as_ref()).chain(list).collect()
            }
            Expr::Like {
                operand, pattern, ..
            } => vec![operand, pattern],
            Expr::Case {
                branches,
                otherwise,
            } => branches
                .iter()
                .flat_map(|(condition, result)| [condition, result])
                .chain(std::iter::once(otherwise.as_ref()))
                .collect(),
        }
    }

    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        match self {
            Expr::Column(_) | Expr::Literal(_) => Vec::new(),
            Expr::Not(operand)
            | Expr::Negate(operand)
            | Expr::IsNull { operand, .. }
            | Expr::IsBool { operand, .. }
            | Expr::Cast { operand, .. } => vec![operand],
            Expr::And(items) | Expr::Or(items) | Expr::Call { args: items, .. } => {
                items.iter_mut().collect()
            }
            Expr::Binary { left, right, .. } | Expr::IsDistinct { left, right, .. } => {
                vec![left, right]
            }
            Expr::InList { operand, list, .. } => {
                std::iter::once(operand.as_mut()).chain(list).collect()
            }
            Expr::Like {
                operand, pattern, ..
            } => vec![operand, pattern],
            Expr::Case {
                branches,
                otherwise,
            } => branches
                .iter_mut()
                .flat_map(|(condition, result)| [condition, result])
                .chain(std::iter::once(otherwise.as_mut()))
                .collect(),
        }
    }

    pub fn size(&self) -> usize {
        1 + self.children().into_iter().map(Expr::size).sum::<usize>()
    }

    pub fn visit_columns(&self, visit: &mut impl FnMut(usize)) {
        if let Expr::Column(id) = self {
            visit(*id);
        }
        for child in self.children() {
            child.visit_columns(visit);
        }
    }

    pub fn refers_only_to(&self, accept: impl Fn(usize) -> bool) -> bool {
        let mut accepted = true;
        self.visit_columns(&mut |id| accepted &= accept(id));
        accepted
    }

    pub fn replace_columns(&mut self, replacement: &impl Fn(usize) -> Option<Expr>) {
        if let Expr::Column(id) = self {
            if let Some(expr) = replacement(*id) {
                *self = expr;
            }
            return;
        }
        for child in self.children_mut() {
            child.replace_columns(replacement);
        }
    }

    pub fn can_fail(&self) -> bool {
        let fails_here = match self {
            Expr::Negate(_) => true,
            Expr::Binary { op, .. } => matches!(
                op,
                BinaryOp::Add
                    | BinaryOp::Subtract
                    | BinaryOp::Multiply
                    | BinaryOp::Divide
                    | BinaryOp::Modulo
            ),
            Expr::Cast {
                target, lenient, ..
            } => !lenient && *target != DataType::Text,
            Expr::Call { function, .. } => function.can_fail(),
            _ => false,
        };
        fails_here || self.children().into_iter().any(Expr::can_fail)
    }

    fn borrow<'a>(&'a self, row: &'a [Value]) -> Result<Cow<'a, Value>> {
        match self {
            Expr::Column(index) => Ok(Cow::Borrowed(&row[*index])),
            Expr::Literal(value) => Ok(Cow::Borrowed(value)),
            _ => self.eval(row).map(Cow::Owned),
        }
    }

    pub fn is_true(&self, row: &[Value]) -> Result<bool> {
        Ok(self.truth(row)? == Some(true))
    }

    fn truth(&self, row: &[Value]) -> Result<Option<bool>> {
        match self {
            Expr::And(items) => combine(items, row, false),
            Expr::Or(items) => combine(items, row, true),
            Expr::Not(operand) => Ok(operand.truth(row)?.map(|flag| !flag)),
            Expr::Binary { op, left, right } if op.is_comparison() => {
                let (left, right) = (left.borrow(row)?, right.borrow(row)?);
                Ok(compare(*op, &left, &right))
            }
            Expr::IsNull { operand, negated } => {
                Ok(Some(operand.borrow(row)?.is_null() != *negated))
            }
            Expr::IsBool {
                operand,
                value,
                negated,
            } => Ok(Some((operand.truth(row)? == Some(*value)) != *negated)),
            Expr::IsDistinct {
                left,
                right,
                negated,
            } => {
                let (left, right) = (left.borrow(row)?, right.borrow(row)?);
                let distinct = left.compare(&right) != Ordering::Equal;
                Ok(Some(distinct != *negated))
            }
            Expr::InList {
                operand,
                list,
                negated,
            } => {
                Ok(in_list(operand.borrow(row)?.as_ref(), list, row)?
                    .map(|found| found != *negated))
            }
            Expr::Like {
                operand,
                pattern,
                escape,
                ignore_case,
                negated,
            } => {
                let (text, pattern) = (operand.borrow(row)?, pattern.borrow(row)?);
                match (text.as_ref(), pattern.as_ref()) {
                    (Value::Text(text), Value::Text(pattern)) => {
                        let matched = like(text, pattern, *escape, *ignore_case);
                        Ok(Some(matched != *negated))
                    }
                    _ => Ok(None),
                }
            }
            _ => match self.borrow(row)?.as_ref() {
                Value::Bool(flag) => Ok(Some(*flag)),
                _ => Ok(None),
            },
        }
    }

    pub fn eval(&self, row: &[Value]) -> Result<Value> {
        match self {
            Expr::Column(index) => Ok(row[*index].clone()),
            Expr::Literal(value) => Ok(value.clone()),
            Expr::Negate(operand) => negate(operand.borrow(row)?.as_ref()),
            Expr::Binary { op, left, right } if !op.is_comparison() => {
                let (left, right) = (left.borrow(row)?, right.borrow(row)?);
                match op {
                    BinaryOp::Concat => Ok(concat(&left, &right)),
                    _ => arithmetic(*op, &left, &right),
                }
            }
            Expr::Case {
                branches,
                otherwise,
            } => {
                for (condition, result) in branches {
                    if condition.is_true(row)? {
                        return result.eval(row);
                    }
                }
                otherwise.eval(row)
            }
            Expr::Cast {
                operand,
                target,
                lenient,
            } => cast(operand.borrow(row)?.as_ref(), *target, *lenient),
            Expr::Call { function, args } => function.eval(args, row),
            _ => Ok(self.truth(row)?.map_or(Value::Null, Value::Bool)),
        }
    }
}

fn combine(items: &[Expr], row: &[Value], decisive: bool) -> Result<Option<bool>> {
    let mut unknown = false;
    for item in items {
        match item.truth(row)? {
            Some(flag) if flag == decisive => return Ok(Some(decisive)),
            Some(_) => {}
            None => unknown = true,
        }
    }
    Ok((!unknown).then_some(!decisive))
}

fn compare(op: BinaryOp, left: &Value, right: &Value) -> Option<bool> {
    if left.is_null() || right.is_null() {
        return None;
    }
    let ordering = left.compare(right);
    Some(match op {
        BinaryOp::Equal => ordering.is_eq(),
        BinaryOp::NotEqual => ordering.is_ne(),
        BinaryOp::Less => ordering.is_lt(),
        BinaryOp::LessEqual => ordering.is_le(),
        BinaryOp::Greater => ordering.is_gt(),
        _ => ordering.is_ge(),
    })
}

fn in_list(operand: &Value, list: &[Expr], row: &[Value]) -> Result<Option<bool>> {
    if operand.is_null() {
        return Ok(None);
    }
    let mut unknown = false;
    for item in list {
        let candidate = item.borrow(row)?;
        if candidate.is_null() {
            unknown = true;
        } else if operand.compare(&candidate).is_eq() {
            return Ok(Some(true));
        }
    }
    Ok((!unknown).then_some(false))
}

fn overflow() -> Error {
    Error::execution("the result of this arithmetic does not fit in a 64-bit integer")
        .with_hint("cast an operand to DOUBLE to work with larger numbers")
}

pub fn finite(number: f64) -> Result<Value> {
    if number.is_finite() {
        Ok(Value::Float(number))
    } else {
        Err(Error::execution(
            "the result of this arithmetic is too large for a DOUBLE",
        ))
    }
}

fn negate(value: &Value) -> Result<Value> {
    match value {
        Value::Int(number) => number.checked_neg().map(Value::Int).ok_or_else(overflow),
        Value::Float(number) => Ok(Value::Float(-number)),
        _ => Ok(Value::Null),
    }
}

fn arithmetic(op: BinaryOp, left: &Value, right: &Value) -> Result<Value> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => integer_arithmetic(op, *a, *b),
        (Value::Int(a), Value::Float(b)) => float_arithmetic(op, *a as f64, *b),
        (Value::Float(a), Value::Int(b)) => float_arithmetic(op, *a, *b as f64),
        (Value::Float(a), Value::Float(b)) => float_arithmetic(op, *a, *b),
        _ => Ok(Value::Null),
    }
}

fn integer_arithmetic(op: BinaryOp, a: i64, b: i64) -> Result<Value> {
    let result = match op {
        BinaryOp::Add => a.checked_add(b),
        BinaryOp::Subtract => a.checked_sub(b),
        BinaryOp::Multiply => a.checked_mul(b),
        BinaryOp::Divide | BinaryOp::Modulo if b == 0 => return Ok(Value::Null),
        BinaryOp::Divide => a.checked_div(b),
        _ => Some(a.wrapping_rem(b)),
    };
    result.map(Value::Int).ok_or_else(overflow)
}

fn float_arithmetic(op: BinaryOp, a: f64, b: f64) -> Result<Value> {
    finite(match op {
        BinaryOp::Add => a + b,
        BinaryOp::Subtract => a - b,
        BinaryOp::Multiply => a * b,
        BinaryOp::Divide | BinaryOp::Modulo if b == 0.0 => return Ok(Value::Null),
        BinaryOp::Divide => a / b,
        _ => a % b,
    })
}

fn concat(left: &Value, right: &Value) -> Value {
    if left.is_null() || right.is_null() {
        return Value::Null;
    }
    Value::Text(Arc::from(format!("{left}{right}")))
}

pub fn cast(value: &Value, target: DataType, lenient: bool) -> Result<Value> {
    let converted = match (value, target) {
        (Value::Null, _) => Some(Value::Null),
        (value, target) if value.data_type() == target => Some(value.clone()),
        (value, DataType::Text) => Some(Value::text(value.to_string())),
        (Value::Int(number), DataType::Double) => Some(Value::Float(*number as f64)),
        (Value::Float(number), DataType::Integer) => truncate(*number),
        (Value::Bool(flag), DataType::Integer) => Some(Value::Int(i64::from(*flag))),
        (Value::Bool(flag), DataType::Double) => Some(Value::Float(f64::from(u8::from(*flag)))),
        (Value::Int(number), DataType::Boolean) => Some(Value::Bool(*number != 0)),
        (Value::Float(number), DataType::Boolean) => Some(Value::Bool(*number != 0.0)),
        (Value::Text(text), target) => parse_text(text.trim(), target),
        _ => None,
    };
    match converted {
        Some(value) => Ok(value),
        None if lenient => Ok(Value::Null),
        None => {
            let shown: String = value.to_string().chars().take(40).collect();
            Err(
                Error::execution(format!("cannot cast '{shown}' to {target}"))
                    .with_hint("TRY_CAST returns NULL for values that do not convert"),
            )
        }
    }
}

fn truncate(number: f64) -> Option<Value> {
    let whole = number.trunc();
    let fits = (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&whole);
    fits.then_some(Value::Int(whole as i64))
}

fn parse_text(text: &str, target: DataType) -> Option<Value> {
    match target {
        DataType::Integer => text.parse().ok().map(Value::Int),
        DataType::Double => text
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(Value::Float),
        DataType::Boolean if text.eq_ignore_ascii_case("true") || text == "1" => {
            Some(Value::Bool(true))
        }
        DataType::Boolean if text.eq_ignore_ascii_case("false") || text == "0" => {
            Some(Value::Bool(false))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PatternPart {
    AnyRun,
    AnyOne,
    Exact(char),
}

fn like(text: &str, pattern: &str, escape: Option<char>, ignore_case: bool) -> bool {
    let fold = |text: &str| -> Vec<char> {
        if ignore_case {
            text.to_lowercase().chars().collect()
        } else {
            text.chars().collect()
        }
    };
    let text = fold(text);
    let mut parts = Vec::new();
    let mut characters = fold(pattern).into_iter();
    while let Some(character) = characters.next() {
        parts.push(match character {
            c if Some(c) == escape => match characters.next() {
                Some(escaped) => PatternPart::Exact(escaped),
                None => return false,
            },
            '%' => PatternPart::AnyRun,
            '_' => PatternPart::AnyOne,
            c => PatternPart::Exact(c),
        });
    }
    matches_parts(&text, &parts)
}

fn matches_parts(text: &[char], parts: &[PatternPart]) -> bool {
    let (mut at, mut part) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while at < text.len() {
        match parts.get(part) {
            Some(PatternPart::AnyRun) => {
                resume = Some((at, part));
                part += 1;
            }
            Some(PatternPart::AnyOne) => {
                at += 1;
                part += 1;
            }
            Some(PatternPart::Exact(expected)) if *expected == text[at] => {
                at += 1;
                part += 1;
            }
            _ => match resume {
                Some((start, run)) => {
                    resume = Some((start + 1, run));
                    at = start + 1;
                    part = run + 1;
                }
                None => return false,
            },
        }
    }
    parts[part..]
        .iter()
        .all(|part| *part == PatternPart::AnyRun)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag(value: Option<bool>) -> Expr {
        Expr::Literal(value.map_or(Value::Null, Value::Bool))
    }

    #[test]
    fn logic_follows_three_valued_tables() {
        let states = [Some(true), Some(false), None];
        for a in states {
            for b in states {
                let and = Expr::And(vec![flag(a), flag(b)]).truth(&[]).unwrap();
                let or = Expr::Or(vec![flag(a), flag(b)]).truth(&[]).unwrap();
                let expected_and = match (a, b) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                };
                let expected_or = match (a, b) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                };
                assert_eq!(and, expected_and);
                assert_eq!(or, expected_or);
            }
        }
    }

    #[test]
    fn not_in_with_null_is_unknown() {
        let expr = Expr::InList {
            operand: Box::new(Expr::Literal(Value::Int(3))),
            list: vec![Expr::Literal(Value::Int(1)), Expr::Literal(Value::Null)],
            negated: true,
        };
        assert_eq!(expr.eval(&[]).unwrap(), Value::Null);
    }

    #[test]
    fn like_handles_wildcards_and_escapes() {
        for (text, pattern, expected) in [
            ("granite", "gran%", true),
            ("granite", "%nit_", true),
            ("granite", "%x%", false),
            ("", "%", true),
            ("", "_", false),
            ("aab", "%ab", true),
            ("mississippi", "%iss%ip%", true),
            ("é", "_", true),
        ] {
            assert_eq!(
                like(text, pattern, None, false),
                expected,
                "{text} {pattern}"
            );
        }
        assert!(like("50%", "50!%", Some('!'), false));
        assert!(!like("500", "50!%", Some('!'), false));
        assert!(like("GRANITE", "gran%", None, true));
        assert!(!like("GRANITE", "gran%", None, false));
    }

    #[test]
    fn pathological_like_patterns_stay_fast() {
        let text = "a".repeat(5_000);
        let pattern = format!("{}b", "%a".repeat(500));
        assert!(!like(&text, &pattern, None, false));
    }

    #[test]
    fn integer_overflow_is_an_error() {
        assert!(integer_arithmetic(BinaryOp::Add, i64::MAX, 1).is_err());
        assert!(integer_arithmetic(BinaryOp::Divide, i64::MIN, -1).is_err());
        assert_eq!(
            integer_arithmetic(BinaryOp::Modulo, i64::MIN, -1).unwrap(),
            Value::Int(0)
        );
        assert_eq!(
            integer_arithmetic(BinaryOp::Divide, 1, 0).unwrap(),
            Value::Null
        );
        assert!(float_arithmetic(BinaryOp::Multiply, 1e308, 10.0).is_err());
    }

    #[test]
    fn casts_check_their_range() {
        assert_eq!(
            cast(&Value::Float(-2.9), DataType::Integer, false).unwrap(),
            Value::Int(-2)
        );
        assert!(cast(&Value::Float(1e19), DataType::Integer, false).is_err());
        assert!(cast(&Value::text("nan"), DataType::Double, false).is_err());
        assert_eq!(
            cast(&Value::text("x"), DataType::Integer, true).unwrap(),
            Value::Null
        );
        assert_eq!(
            cast(&Value::text(" 7 "), DataType::Integer, false).unwrap(),
            Value::Int(7)
        );
    }
}
