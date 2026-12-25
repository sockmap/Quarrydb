use crate::value::DataType;

pub fn parse_integer(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = digits.bytes().all(|byte| byte.is_ascii_digit())
        && !digits.is_empty()
        && (digits.len() == 1 || !digits.starts_with('0'))
        && text != "-0";
    canonical.then(|| text.parse().ok()).flatten()
}

pub fn parse_double(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let integer_part = digits.split(['.', 'e', 'E']).next().unwrap_or("");
    let padded = integer_part.len() > 1 && integer_part.starts_with('0');
    let oversized_integer =
        integer_part.len() == digits.len() && parse_integer(text).is_none() && text != "-0";
    let numeric = digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && digits
            .bytes()
            .all(|byte| byte.is_ascii_digit() || b".eE+-".contains(&byte));
    if padded || oversized_integer || !numeric {
        return None;
    }
    text.parse::<f64>().ok().filter(|number| number.is_finite())
}

pub fn parse_boolean(text: &str) -> Option<bool> {
    if text.eq_ignore_ascii_case("true") {
        Some(true)
    } else if text.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub fn text_type(text: &str) -> DataType {
    if parse_integer(text).is_some() {
        DataType::Integer
    } else if parse_double(text).is_some() {
        DataType::Double
    } else if parse_boolean(text).is_some() {
        DataType::Boolean
    } else {
        DataType::Text
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TypeGuess {
    current: DataType,
    pub null_count: u64,
}

impl Default for TypeGuess {
    fn default() -> Self {
        Self {
            current: DataType::Null,
            null_count: 0,
        }
    }
}

impl TypeGuess {
    pub fn observe_text(&mut self, text: &str) {
        if self.current == DataType::Text {
            return;
        }
        if self.current == DataType::Integer && parse_integer(text).is_some() {
            return;
        }
        self.observe(text_type(text));
    }

    pub fn observe(&mut self, seen: DataType) {
        self.current = self.current.common(seen).unwrap_or(DataType::Text);
    }

    pub fn data_type(&self) -> DataType {
        match self.current {
            DataType::Null => DataType::Text,
            known => known,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_each_type() {
        for (text, expected) in [
            ("0", DataType::Integer),
            ("-42", DataType::Integer),
            ("9223372036854775807", DataType::Integer),
            ("1.50", DataType::Double),
            ("-0.5", DataType::Double),
            ("1e5", DataType::Double),
            ("TRUE", DataType::Boolean),
            ("false", DataType::Boolean),
        ] {
            assert_eq!(text_type(text), expected, "{text}");
        }
    }

    #[test]
    fn keeps_identifiers_as_text() {
        for text in [
            "007",
            "-07",
            "00.5",
            "9223372036854775808",
            "+1",
            " 1",
            "1 ",
            "1,000",
            "nan",
            "inf",
            "1e999",
            "0x10",
            "1-2",
            "2024-01-02",
            ".",
            "-",
            "e5",
            "",
        ] {
            assert_eq!(text_type(text), DataType::Text, "{text}");
        }
    }

    #[test]
    fn mixed_columns_widen() {
        let mut guess = TypeGuess::default();
        guess.observe_text("1");
        guess.observe_text("2.5");
        assert_eq!(guess.data_type(), DataType::Double);
        guess.observe_text("true");
        assert_eq!(guess.data_type(), DataType::Text);
    }

    #[test]
    fn a_column_without_values_is_text() {
        assert_eq!(TypeGuess::default().data_type(), DataType::Text);
    }
}
