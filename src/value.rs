use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataType {
    Null,
    Boolean,
    Integer,
    Double,
    Text,
}

impl DataType {
    pub fn is_numeric(self) -> bool {
        matches!(self, DataType::Integer | DataType::Double | DataType::Null)
    }

    pub fn common(self, other: DataType) -> Option<DataType> {
        match (self, other) {
            (a, b) if a == b => Some(a),
            (DataType::Null, other) | (other, DataType::Null) => Some(other),
            (DataType::Integer, DataType::Double) | (DataType::Double, DataType::Integer) => {
                Some(DataType::Double)
            }
            _ => None,
        }
    }

    pub fn parse(name: &str) -> Option<DataType> {
        match name.to_ascii_uppercase().as_str() {
            "INTEGER" | "INT" | "BIGINT" => Some(DataType::Integer),
            "DOUBLE" | "REAL" | "FLOAT" => Some(DataType::Double),
            "TEXT" | "VARCHAR" | "STRING" => Some(DataType::Text),
            "BOOLEAN" | "BOOL" => Some(DataType::Boolean),
            _ => None,
        }
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DataType::Null => "NULL",
            DataType::Boolean => "BOOLEAN",
            DataType::Integer => "INTEGER",
            DataType::Double => "DOUBLE",
            DataType::Text => "TEXT",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Arc<str>),
}

pub type Row = Vec<Value>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Null,
    Bool(bool),
    Int(i64),
    Float(u64),
    Text(Arc<str>),
}

const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;

impl Value {
    pub fn text(text: impl AsRef<str>) -> Value {
        Value::Text(Arc::from(text.as_ref()))
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn data_type(&self) -> DataType {
        match self {
            Value::Null => DataType::Null,
            Value::Bool(_) => DataType::Boolean,
            Value::Int(_) => DataType::Integer,
            Value::Float(_) => DataType::Double,
            Value::Text(_) => DataType::Text,
        }
    }

    pub fn key(&self) -> Key {
        match self {
            Value::Null => Key::Null,
            Value::Bool(flag) => Key::Bool(*flag),
            Value::Int(number) => Key::Int(*number),
            Value::Float(number) => match exact_integer(*number) {
                Some(integer) => Key::Int(integer),
                None => Key::Float(number.to_bits()),
            },
            Value::Text(text) => Key::Text(text.clone()),
        }
    }

    pub fn compare(&self, other: &Value) -> Ordering {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a.cmp(b),
            (Value::Float(a), Value::Float(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Value::Int(a), Value::Float(b)) => compare_int_float(*a, *b),
            (Value::Float(a), Value::Int(b)) => compare_int_float(*b, *a).reverse(),
            (Value::Text(a), Value::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
            (a, b) => a.rank().cmp(&b.rank()),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Int(_) | Value::Float(_) => 2,
            Value::Text(_) => 3,
        }
    }
}

fn exact_integer(number: f64) -> Option<i64> {
    let in_range = (-TWO_POW_63..TWO_POW_63).contains(&number);
    (in_range && number.fract() == 0.0).then_some(number as i64)
}

fn compare_int_float(integer: i64, float: f64) -> Ordering {
    if float >= TWO_POW_63 {
        return Ordering::Less;
    }
    if float < -TWO_POW_63 {
        return Ordering::Greater;
    }
    let whole = float.trunc();
    integer.cmp(&(whole as i64)).then_with(|| {
        0.0_f64
            .partial_cmp(&(float - whole))
            .unwrap_or(Ordering::Equal)
    })
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("NULL"),
            Value::Bool(flag) => write!(f, "{flag}"),
            Value::Int(number) => write!(f, "{number}"),
            Value::Float(number) => write!(f, "{number:?}"),
            Value::Text(text) => f.write_str(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_numeric_comparison_is_exact() {
        let big = 9_007_199_254_740_993_i64;
        assert_eq!(
            Value::Int(big).compare(&Value::Float(9_007_199_254_740_992.0)),
            Ordering::Greater
        );
        assert_eq!(
            Value::Int(i64::MAX).compare(&Value::Float(TWO_POW_63)),
            Ordering::Less
        );
        assert_eq!(
            Value::Int(i64::MIN).compare(&Value::Float(-TWO_POW_63)),
            Ordering::Equal
        );
        assert_eq!(Value::Float(-1.5).compare(&Value::Int(-1)), Ordering::Less);
        assert_eq!(
            Value::Int(-1).compare(&Value::Float(-1.5)),
            Ordering::Greater
        );
    }

    #[test]
    fn keys_agree_with_comparison() {
        assert_eq!(Value::Int(2).key(), Value::Float(2.0).key());
        assert_eq!(Value::Float(0.0).key(), Value::Float(-0.0).key());
        assert_ne!(Value::Float(2.5).key(), Value::Int(2).key());
        assert_ne!(Value::Text("1".into()).key(), Value::Int(1).key());
    }
}
