use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn to(self, other: Span) -> Span {
        Span::new(self.start.min(other.start), self.end.max(other.end))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Syntax,
    Name,
    Type,
    Execution,
    Data,
    Cancelled,
    Limit,
}

impl ErrorKind {
    pub fn label(self) -> &'static str {
        match self {
            ErrorKind::Syntax => "syntax",
            ErrorKind::Name => "name",
            ErrorKind::Type => "type",
            ErrorKind::Execution => "execution",
            ErrorKind::Data => "data",
            ErrorKind::Cancelled => "cancelled",
            ErrorKind::Limit => "limit",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    pub span: Option<Span>,
    pub hint: Option<String>,
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            span: None,
            hint: None,
        }
    }

    pub fn at(kind: ErrorKind, span: Span, message: impl Into<String>) -> Self {
        Self {
            span: Some(span),
            ..Self::new(kind, message)
        }
    }

    pub fn execution(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Execution, message)
    }

    pub fn data(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Data, message)
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn or_span(mut self, span: Span) -> Self {
        self.span = self.span.or(Some(span));
        self
    }

    pub fn position(&self, sql: &str) -> Option<Position> {
        self.span.map(|span| locate(sql, span.start))
    }

    pub fn render(&self, sql: &str) -> String {
        let mut text = format!("{} error: {}", self.kind.label(), self.message);
        if let Some(span) = self.span {
            let position = locate(sql, span.start);
            let line_start = sql[..span.start].rfind('\n').map_or(0, |index| index + 1);
            let line = sql[line_start..].lines().next().unwrap_or("");
            let line_end = line_start + line.len();
            let width = sql[span.start..span.end.clamp(span.start, line_end.max(span.start))]
                .chars()
                .count()
                .max(1);
            let gutter = position.line.to_string();
            let indent: String = sql[line_start..span.start]
                .chars()
                .map(|c| if c == '\t' { '\t' } else { ' ' })
                .collect();
            text.push_str(&format!(
                " (line {}, column {})\n {gutter} | {line}\n {} | {indent}{}",
                position.line,
                position.column,
                " ".repeat(gutter.len()),
                "^".repeat(width)
            ));
        }
        if let Some(hint) = &self.hint {
            text.push_str(&format!("\n hint: {hint}"));
        }
        text
    }
}

pub fn locate(sql: &str, offset: usize) -> Position {
    let before = &sql[..offset.min(sql.len())];
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    Position {
        line: before.matches('\n').count() + 1,
        column: before[line_start..].chars().count() + 1,
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} error: {}", self.kind.label(), self.message)
    }
}

impl std::error::Error for Error {}
