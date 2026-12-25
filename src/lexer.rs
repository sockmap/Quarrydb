use crate::error::{Error, ErrorKind, Result, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Word(String),
    QuotedName(String),
    Text(String),
    Integer(String),
    Decimal(String),
    Symbol(&'static str),
    End,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

const SYMBOLS: [&str; 20] = [
    "<>", "!=", "<=", ">=", "||", "==", "<", ">", "=", "+", "-", "*", "/", "%", "(", ")", ",", ".",
    ";", "::",
];

pub fn tokenize(sql: &str) -> Result<Vec<Token>> {
    Lexer { sql, offset: 0 }.run()
}

struct Lexer<'a> {
    sql: &'a str,
    offset: usize,
}

impl<'a> Lexer<'a> {
    fn run(mut self) -> Result<Vec<Token>> {
        let mut tokens = Vec::new();
        loop {
            self.skip_trivia()?;
            let start = self.offset;
            let kind = match self.peek() {
                None => TokenKind::End,
                Some(first) => self.token(first)?,
            };
            let finished = kind == TokenKind::End;
            tokens.push(Token {
                kind,
                span: Span::new(start, self.offset),
            });
            if finished {
                return Ok(tokens);
            }
        }
    }

    fn rest(&self) -> &'a str {
        &self.sql[self.offset..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn take_while(&mut self, accept: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let length = rest.find(|c| !accept(c)).unwrap_or(rest.len());
        self.offset += length;
        &rest[..length]
    }

    fn skip_trivia(&mut self) -> Result<()> {
        loop {
            self.take_while(|c| c.is_whitespace() || c == '\u{feff}');
            if self.rest().starts_with("--") {
                self.take_while(|c| c != '\n');
            } else if self.rest().starts_with("/*") {
                let start = self.offset;
                match self.rest()[2..].find("*/") {
                    Some(length) => self.offset += length + 4,
                    None => {
                        return Err(Error::at(
                            ErrorKind::Syntax,
                            Span::new(start, start + 2),
                            "this comment is never closed",
                        ));
                    }
                }
            } else {
                return Ok(());
            }
        }
    }

    fn token(&mut self, first: char) -> Result<TokenKind> {
        let digit_follows =
            self.rest()[first.len_utf8()..].starts_with(|c: char| c.is_ascii_digit());
        if first.is_alphabetic() || first == '_' {
            let word = self.take_while(|c| c.is_alphanumeric() || c == '_');
            return Ok(TokenKind::Word(word.to_string()));
        }
        if first.is_ascii_digit() || (first == '.' && digit_follows) {
            return self.number();
        }
        match first {
            '\'' => self.quoted('\'', "string").map(TokenKind::Text),
            '"' | '`' => self.quoted_name(first),
            _ => self.symbol(first),
        }
    }

    fn quoted_name(&mut self, quote: char) -> Result<TokenKind> {
        let start = self.offset;
        let name = self.quoted(quote, "quoted name")?;
        if name.is_empty() {
            return Err(Error::at(
                ErrorKind::Syntax,
                Span::new(start, self.offset),
                "a quoted name cannot be empty",
            ));
        }
        Ok(TokenKind::QuotedName(name))
    }

    fn quoted(&mut self, quote: char, what: &str) -> Result<String> {
        let start = self.offset;
        self.offset += 1;
        let mut content = String::new();
        loop {
            content.push_str(self.take_while(|c| c != quote));
            if self.peek().is_none() {
                return Err(Error::at(
                    ErrorKind::Syntax,
                    Span::new(start, start + 1),
                    format!("this {what} is never closed"),
                ));
            }
            self.offset += 1;
            if self.peek() != Some(quote) {
                return Ok(content);
            }
            content.push(quote);
            self.offset += 1;
        }
    }

    fn number(&mut self) -> Result<TokenKind> {
        let start = self.offset;
        self.take_while(|c| c.is_ascii_digit());
        let mut decimal = false;
        if self.peek() == Some('.') {
            decimal = true;
            self.offset += 1;
            self.take_while(|c| c.is_ascii_digit());
        }
        if let Some(length) = exponent_prefix(self.rest()) {
            decimal = true;
            self.offset += length;
            self.take_while(|c| c.is_ascii_digit());
        }
        if self.peek().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            self.take_while(|c| c.is_alphanumeric() || c == '_');
            return Err(Error::at(
                ErrorKind::Syntax,
                Span::new(start, self.offset),
                format!("'{}' is not a valid number", &self.sql[start..self.offset]),
            )
            .with_hint("names that start with a digit need double quotes"));
        }
        let text = self.sql[start..self.offset].to_string();
        Ok(if decimal {
            TokenKind::Decimal(text)
        } else {
            TokenKind::Integer(text)
        })
    }

    fn symbol(&mut self, first: char) -> Result<TokenKind> {
        let rest = self.rest();
        let longest = SYMBOLS
            .iter()
            .filter(|symbol| rest.starts_with(**symbol))
            .max_by_key(|symbol| symbol.len());
        match longest {
            Some(symbol) => {
                self.offset += symbol.len();
                Ok(TokenKind::Symbol(symbol))
            }
            None => Err(Error::at(
                ErrorKind::Syntax,
                Span::new(self.offset, self.offset + first.len_utf8()),
                format!("unexpected character '{first}'"),
            )),
        }
    }
}

fn exponent_prefix(rest: &str) -> Option<usize> {
    let after = rest.strip_prefix(['e', 'E'])?;
    let unsigned = after.strip_prefix(['+', '-']).unwrap_or(after);
    unsigned
        .starts_with(|c: char| c.is_ascii_digit())
        .then_some(rest.len() - unsigned.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(sql: &str) -> Vec<TokenKind> {
        tokenize(sql).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn splits_symbols_greedily() {
        assert_eq!(
            kinds("a<=b||c"),
            vec![
                TokenKind::Word("a".into()),
                TokenKind::Symbol("<="),
                TokenKind::Word("b".into()),
                TokenKind::Symbol("||"),
                TokenKind::Word("c".into()),
                TokenKind::End
            ]
        );
    }

    #[test]
    fn unescapes_doubled_quotes() {
        assert_eq!(kinds("'it''s'")[0], TokenKind::Text("it's".into()));
        assert_eq!(kinds("\"a\"\"b\"")[0], TokenKind::QuotedName("a\"b".into()));
    }

    #[test]
    fn reads_number_forms() {
        assert_eq!(kinds("42")[0], TokenKind::Integer("42".into()));
        assert_eq!(kinds("1.5e-3")[0], TokenKind::Decimal("1.5e-3".into()));
        assert_eq!(kinds(".5")[0], TokenKind::Decimal(".5".into()));
        assert_eq!(tokenize("12ab").unwrap_err().span, Some(Span::new(0, 4)));
    }

    #[test]
    fn skips_comments() {
        assert_eq!(kinds("-- one\n/* two */ x").len(), 2);
        assert_eq!(tokenize("x /* y").unwrap_err().span, Some(Span::new(2, 4)));
    }

    #[test]
    fn reports_positions_after_multibyte_text() {
        let sql = "SELECT 'é' ?";
        let error = tokenize(sql).unwrap_err();
        assert_eq!(error.position(sql).unwrap().column, 12);
    }

    #[test]
    fn reports_unclosed_string_at_its_start() {
        assert_eq!(
            tokenize("x = 'abc").unwrap_err().span,
            Some(Span::new(4, 5))
        );
    }
}
