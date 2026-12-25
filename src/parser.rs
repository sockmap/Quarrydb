use crate::ast::*;
use crate::error::{Error, ErrorKind, Result, Span};
use crate::lexer::{Token, TokenKind, tokenize};
use crate::value::{DataType, Value};

const MAX_DEPTH: usize = 64;
const MAX_HEIGHT: usize = 200;
const MAX_JOINS: usize = 32;

const RESERVED: [&str; 45] = [
    "ALL", "AND", "AS", "ASC", "BETWEEN", "BY", "CASE", "CAST", "CROSS", "DESC", "DISTINCT",
    "ELSE", "END", "EXPLAIN", "FALSE", "FROM", "FULL", "GROUP", "HAVING", "ILIKE", "IN", "INNER",
    "IS", "JOIN", "LEFT", "LIKE", "LIMIT", "NOT", "NULL", "OFFSET", "ON", "OR", "ORDER", "OUTER",
    "RIGHT", "SELECT", "THEN", "TRUE", "TRY_CAST", "UNION", "USING", "WHEN", "WHERE", "WITH",
    "EXCEPT",
];

pub fn parse(sql: &str) -> Result<Statement> {
    let tokens = tokenize(sql)?;
    let mut parser = Parser {
        tokens,
        index: 0,
        depth: 0,
    };
    parser.statement()
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn peek_after(&self) -> &TokenKind {
        &self.tokens[(self.index + 1).min(self.tokens.len() - 1)].kind
    }

    fn previous_span(&self) -> Span {
        self.tokens[self.index.saturating_sub(1)].span
    }

    fn advance(&mut self) -> Token {
        let token = self.tokens[self.index].clone();
        if self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn at_word(&self, word: &str) -> bool {
        is_word(&self.peek().kind, word)
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.at_word(word);
        if found {
            self.advance();
        }
        found
    }

    fn expect_word(&mut self, word: &str) -> Result<Span> {
        if self.at_word(word) {
            Ok(self.advance().span)
        } else {
            Err(self.unexpected(&format!("expected {word}")))
        }
    }

    fn at_symbol(&self, symbol: &str) -> bool {
        matches!(&self.peek().kind, TokenKind::Symbol(found) if *found == symbol)
    }

    fn eat_symbol(&mut self, symbol: &str) -> bool {
        let found = self.at_symbol(symbol);
        if found {
            self.advance();
        }
        found
    }

    fn expect_symbol(&mut self, symbol: &str) -> Result<Span> {
        if self.at_symbol(symbol) {
            Ok(self.advance().span)
        } else {
            Err(self.unexpected(&format!("expected '{symbol}'")))
        }
    }

    fn unexpected(&self, expectation: &str) -> Error {
        let token = self.peek();
        let found = match &token.kind {
            TokenKind::End => "the end of the query".to_string(),
            TokenKind::Word(word) => format!("'{word}'"),
            TokenKind::QuotedName(name) => format!("\"{name}\""),
            TokenKind::Text(_) => "a string".to_string(),
            TokenKind::Integer(text) | TokenKind::Decimal(text) => format!("'{text}'"),
            TokenKind::Symbol(symbol) => format!("'{symbol}'"),
        };
        Error::at(
            ErrorKind::Syntax,
            token.span,
            format!("{expectation}, found {found}"),
        )
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::at(
                ErrorKind::Syntax,
                self.peek().span,
                format!("the query is nested more than {MAX_DEPTH} levels deep"),
            ));
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn statement(&mut self) -> Result<Statement> {
        let statement = if self.eat_word("EXPLAIN") {
            let analyze = self.eat_word("ANALYZE");
            Statement::Explain {
                analyze,
                query: self.query()?,
            }
        } else {
            Statement::Query(self.query()?)
        };
        self.eat_symbol(";");
        if self.peek().kind != TokenKind::End {
            return Err(self.unexpected("expected the end of the query"));
        }
        Ok(statement)
    }

    fn query(&mut self) -> Result<Query> {
        let ctes = if self.eat_word("WITH") {
            self.common_tables()?
        } else {
            Vec::new()
        };
        if !self.at_word("SELECT") {
            return Err(self
                .unexpected("expected SELECT")
                .with_hint("Quarrydb is read-only: it runs SELECT, WITH and EXPLAIN"));
        }
        self.advance();
        let distinct = self.eat_word("DISTINCT");
        if !distinct {
            self.eat_word("ALL");
        }
        let items = self.comma_separated(Self::select_item)?;
        let (from, joins) = if self.eat_word("FROM") {
            self.table_list()?
        } else {
            (None, Vec::new())
        };
        let filter = self.optional_clause("WHERE")?;
        let group_by = if self.eat_word("GROUP") {
            self.expect_word("BY")?;
            self.comma_separated(Self::expr)?
        } else {
            Vec::new()
        };
        let having = self.optional_clause("HAVING")?;
        for operator in ["UNION", "EXCEPT", "INTERSECT"] {
            if self.at_word(operator) {
                return Err(self.unsupported(&format!("{operator} is not supported")));
            }
        }
        let order_by = if self.eat_word("ORDER") {
            self.expect_word("BY")?;
            self.comma_separated(Self::order_item)?
        } else {
            Vec::new()
        };
        let limit = if self.eat_word("LIMIT") {
            Some(self.row_count("LIMIT")?)
        } else {
            None
        };
        let offset = if self.eat_word("OFFSET") {
            self.row_count("OFFSET")?
        } else {
            0
        };
        Ok(Query {
            ctes,
            distinct,
            items,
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

    fn unsupported(&self, message: &str) -> Error {
        Error::at(ErrorKind::Syntax, self.peek().span, message)
    }

    fn common_tables(&mut self) -> Result<Vec<(Name, Query)>> {
        if self.at_word("RECURSIVE") {
            return Err(self.unsupported("recursive queries are not supported"));
        }
        self.comma_separated(|parser| {
            let name = parser.name("a name for the WITH query")?;
            parser.expect_word("AS")?;
            parser.expect_symbol("(")?;
            let query = parser.nested(Self::query)?;
            parser.expect_symbol(")")?;
            Ok((name, query))
        })
    }

    fn comma_separated<T>(
        &mut self,
        mut parse: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut items = vec![parse(self)?];
        while self.eat_symbol(",") {
            items.push(parse(self)?);
        }
        Ok(items)
    }

    fn optional_clause(&mut self, word: &str) -> Result<Option<Expr>> {
        if self.eat_word(word) {
            self.expr().map(Some)
        } else {
            Ok(None)
        }
    }

    fn row_count(&mut self, clause: &str) -> Result<usize> {
        let parsed = match &self.peek().kind {
            TokenKind::Integer(text) => text.parse::<usize>().ok(),
            _ => None,
        };
        match parsed {
            Some(count) => {
                self.advance();
                Ok(count)
            }
            None => Err(self.unexpected(&format!("{clause} needs a whole number"))),
        }
    }

    fn select_item(&mut self) -> Result<SelectItem> {
        if self.at_symbol("*") {
            return Ok(SelectItem::Wildcard(self.advance().span));
        }
        if self.at_table_wildcard() {
            let table = self.name("a table name")?;
            self.advance();
            self.advance();
            return Ok(SelectItem::TableWildcard(table));
        }
        let expr = self.expr()?;
        let alias = self.alias()?;
        Ok(SelectItem::Expr { expr, alias })
    }

    fn at_table_wildcard(&self) -> bool {
        let after_dot = self.tokens.get(self.index + 2).map(|token| &token.kind);
        self.at_name()
            && matches!(self.peek_after(), TokenKind::Symbol("."))
            && matches!(after_dot, Some(TokenKind::Symbol("*")))
    }

    fn at_name(&self) -> bool {
        match &self.peek().kind {
            TokenKind::QuotedName(_) => true,
            TokenKind::Word(word) => !is_reserved(word),
            _ => false,
        }
    }

    fn name(&mut self, what: &str) -> Result<Name> {
        if !self.at_name() {
            let error = self.unexpected(&format!("expected {what}"));
            return Err(match &self.peek().kind {
                TokenKind::Word(word) => error.with_hint(format!(
                    "{word} is a keyword; write \"{word}\" to use it as a name"
                )),
                _ => error,
            });
        }
        let token = self.advance();
        match token.kind {
            TokenKind::Word(text) | TokenKind::QuotedName(text) => Ok(Name {
                text,
                span: token.span,
            }),
            _ => Err(self.unexpected("expected a name")),
        }
    }

    fn alias(&mut self) -> Result<Option<Name>> {
        if self.eat_word("AS") || self.at_name() {
            self.name("an alias").map(Some)
        } else {
            Ok(None)
        }
    }

    fn table_list(&mut self) -> Result<(Option<TableRef>, Vec<Join>)> {
        let first = self.table_ref()?;
        let mut joins = Vec::new();
        while let Some(kind) = self.join_kind()? {
            if joins.len() == MAX_JOINS {
                return Err(self.unsupported(&format!(
                    "a query can join at most {} tables",
                    MAX_JOINS + 1
                )));
            }
            let table = self.table_ref()?;
            if self.at_word("USING") {
                return Err(self
                    .unsupported("USING is not supported")
                    .with_hint("write the condition with ON, for example ON a.id = b.id"));
            }
            let on = if kind == JoinKind::Cross {
                None
            } else {
                self.expect_word("ON")?;
                Some(self.expr()?)
            };
            joins.push(Join { kind, table, on });
        }
        Ok((Some(first), joins))
    }

    fn join_kind(&mut self) -> Result<Option<JoinKind>> {
        if self.eat_symbol(",") {
            return Ok(Some(JoinKind::Cross));
        }
        let kind = if self.eat_word("INNER") {
            JoinKind::Inner
        } else if self.eat_word("CROSS") {
            JoinKind::Cross
        } else if self.eat_word("LEFT") {
            self.eat_word("OUTER");
            JoinKind::Left
        } else if self.eat_word("RIGHT") {
            self.eat_word("OUTER");
            JoinKind::Right
        } else if self.eat_word("FULL") {
            self.eat_word("OUTER");
            JoinKind::Full
        } else if self.at_word("JOIN") {
            JoinKind::Inner
        } else {
            return Ok(None);
        };
        self.expect_word("JOIN")?;
        Ok(Some(kind))
    }

    fn table_ref(&mut self) -> Result<TableRef> {
        let start = self.peek().span;
        let source = if self.eat_symbol("(") {
            let query = self.nested(Self::query)?;
            self.expect_symbol(")")?;
            TableSource::Derived(Box::new(query))
        } else if let TokenKind::Text(text) = &self.peek().kind {
            let name = Name {
                text: text.clone(),
                span: start,
            };
            self.advance();
            TableSource::Named(name)
        } else {
            TableSource::Named(self.name("a table name")?)
        };
        let span = start.to(self.previous_span());
        let alias = self.alias()?;
        Ok(TableRef {
            source,
            alias,
            span,
        })
    }

    fn order_item(&mut self) -> Result<OrderItem> {
        let expr = self.expr()?;
        let descending = self.eat_word("DESC");
        if !descending {
            self.eat_word("ASC");
        }
        let nulls_first = if self.eat_word("NULLS") {
            if self.eat_word("FIRST") {
                Some(true)
            } else {
                self.expect_word("LAST")?;
                Some(false)
            }
        } else {
            None
        };
        Ok(OrderItem {
            expr,
            descending,
            nulls_first,
        })
    }

    fn expr(&mut self) -> Result<Expr> {
        self.nested(Self::disjunction)
    }

    fn disjunction(&mut self) -> Result<Expr> {
        self.logical_chain("OR", Self::conjunction, ExprKind::Or)
    }

    fn conjunction(&mut self) -> Result<Expr> {
        self.logical_chain("AND", Self::negation, ExprKind::And)
    }

    fn logical_chain(
        &mut self,
        word: &str,
        operand: fn(&mut Self) -> Result<Expr>,
        build: fn(Vec<Expr>) -> ExprKind,
    ) -> Result<Expr> {
        let first = operand(self)?;
        if !self.at_word(word) {
            return Ok(first);
        }
        let mut span = first.span;
        let mut operands = vec![first];
        while self.eat_word(word) {
            operands.push(operand(self)?);
        }
        let height = operands
            .iter()
            .map(|operand| operand.height)
            .max()
            .unwrap_or(0);
        span = span.to(self.previous_span());
        node(build(operands), span, height)
    }

    fn negation(&mut self) -> Result<Expr> {
        if !self.at_word("NOT") {
            return self.predicate();
        }
        let start = self.advance().span;
        let operand = self.nested(Self::negation)?;
        let (span, height) = (start.to(operand.span), operand.height);
        node(ExprKind::Not(Box::new(operand)), span, height)
    }

    fn predicate(&mut self) -> Result<Expr> {
        let mut left = self.additive()?;
        let mut compared = false;
        loop {
            if let Some(op) = self.comparison_op() {
                if compared {
                    return Err(self
                        .unsupported("comparisons cannot be chained")
                        .with_hint("join them with AND, or add parentheses"));
                }
                compared = true;
                self.advance();
                let right = self.additive()?;
                left = binary(op, left, right)?;
            } else if self.at_word("IS") {
                left = self.is_suffix(left)?;
            } else {
                let negated = self.at_word("NOT") && self.predicate_follows_not();
                if negated {
                    self.advance();
                }
                left = if self.at_word("IN") {
                    self.in_suffix(left, negated)?
                } else if self.at_word("BETWEEN") {
                    self.between_suffix(left, negated)?
                } else if self.at_word("LIKE") || self.at_word("ILIKE") {
                    self.like_suffix(left, negated)?
                } else {
                    return Ok(left);
                };
            }
        }
    }

    fn predicate_follows_not(&self) -> bool {
        ["IN", "BETWEEN", "LIKE", "ILIKE"]
            .iter()
            .any(|word| is_word(self.peek_after(), word))
    }

    fn comparison_op(&self) -> Option<BinaryOp> {
        match &self.peek().kind {
            TokenKind::Symbol("=" | "==") => Some(BinaryOp::Equal),
            TokenKind::Symbol("<>" | "!=") => Some(BinaryOp::NotEqual),
            TokenKind::Symbol("<") => Some(BinaryOp::Less),
            TokenKind::Symbol("<=") => Some(BinaryOp::LessEqual),
            TokenKind::Symbol(">") => Some(BinaryOp::Greater),
            TokenKind::Symbol(">=") => Some(BinaryOp::GreaterEqual),
            _ => None,
        }
    }

    fn is_suffix(&mut self, left: Expr) -> Result<Expr> {
        self.advance();
        let negated = self.eat_word("NOT");
        let operand = Box::new(left);
        let (start, mut height) = (operand.span, operand.height);
        let kind = if self.eat_word("NULL") {
            ExprKind::IsNull { operand, negated }
        } else if self.at_word("TRUE") || self.at_word("FALSE") {
            let value = self.at_word("TRUE");
            self.advance();
            ExprKind::IsBool {
                operand,
                value,
                negated,
            }
        } else if self.eat_word("DISTINCT") {
            self.expect_word("FROM")?;
            let right = self.additive()?;
            height = height.max(right.height);
            ExprKind::IsDistinct {
                left: operand,
                right: Box::new(right),
                negated,
            }
        } else {
            return Err(self.unexpected("expected NULL, TRUE, FALSE or DISTINCT FROM after IS"));
        };
        node(kind, start.to(self.previous_span()), height)
    }

    fn in_suffix(&mut self, left: Expr, negated: bool) -> Result<Expr> {
        self.advance();
        self.expect_symbol("(")?;
        if self.at_word("SELECT") || self.at_word("WITH") {
            return Err(self
                .unsupported("subqueries are only supported in FROM")
                .with_hint("rewrite the condition as a join"));
        }
        let list = self.comma_separated(Self::expr)?;
        let end = self.expect_symbol(")")?;
        let tallest = list.iter().map(|item| item.height).max().unwrap_or(0);
        let (span, height) = (left.span.to(end), left.height.max(tallest));
        let kind = ExprKind::InList {
            operand: Box::new(left),
            list,
            negated,
        };
        node(kind, span, height)
    }

    fn between_suffix(&mut self, left: Expr, negated: bool) -> Result<Expr> {
        self.advance();
        let low = self.additive()?;
        self.expect_word("AND")?;
        let high = self.additive()?;
        let span = left.span.to(high.span);
        let height = left.height.max(low.height).max(high.height);
        let kind = ExprKind::Between {
            operand: Box::new(left),
            low: Box::new(low),
            high: Box::new(high),
            negated,
        };
        node(kind, span, height)
    }

    fn like_suffix(&mut self, left: Expr, negated: bool) -> Result<Expr> {
        let ignore_case = self.at_word("ILIKE");
        self.advance();
        let pattern = self.additive()?;
        let escape = if self.eat_word("ESCAPE") {
            Some(self.escape_character()?)
        } else {
            None
        };
        let span = left.span.to(self.previous_span());
        let height = left.height.max(pattern.height);
        let kind = ExprKind::Like {
            operand: Box::new(left),
            pattern: Box::new(pattern),
            escape,
            ignore_case,
            negated,
        };
        node(kind, span, height)
    }

    fn escape_character(&mut self) -> Result<char> {
        if let TokenKind::Text(text) = &self.peek().kind {
            let mut characters = text.chars();
            if let (Some(escape), None) = (characters.next(), characters.next()) {
                self.advance();
                return Ok(escape);
            }
        }
        Err(self.unexpected("ESCAPE needs a string with exactly one character"))
    }

    fn additive(&mut self) -> Result<Expr> {
        self.binary_chain(Self::multiplicative, |symbol| match symbol {
            "+" => Some(BinaryOp::Add),
            "-" => Some(BinaryOp::Subtract),
            _ => None,
        })
    }

    fn multiplicative(&mut self) -> Result<Expr> {
        self.binary_chain(Self::concatenation, |symbol| match symbol {
            "*" => Some(BinaryOp::Multiply),
            "/" => Some(BinaryOp::Divide),
            "%" => Some(BinaryOp::Modulo),
            _ => None,
        })
    }

    fn concatenation(&mut self) -> Result<Expr> {
        self.binary_chain(Self::unary, |symbol| {
            (symbol == "||").then_some(BinaryOp::Concat)
        })
    }

    fn binary_chain(
        &mut self,
        operand: fn(&mut Self) -> Result<Expr>,
        operator: fn(&str) -> Option<BinaryOp>,
    ) -> Result<Expr> {
        let mut left = operand(self)?;
        while let TokenKind::Symbol(symbol) = self.peek().kind {
            let Some(op) = operator(symbol) else { break };
            self.advance();
            let right = operand(self)?;
            left = binary(op, left, right)?;
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        if self.at_symbol("+") {
            self.advance();
            return self.nested(Self::unary);
        }
        if !self.at_symbol("-") {
            return self.postfix_cast();
        }
        let start = self.advance().span;
        if let TokenKind::Integer(text) = &self.peek().kind {
            let text = format!("-{text}");
            let span = start.to(self.advance().span);
            return node(ExprKind::Literal(integer_literal(&text, span)?), span, 0);
        }
        let operand = self.nested(Self::unary)?;
        let (span, height) = (start.to(operand.span), operand.height);
        node(ExprKind::Negate(Box::new(operand)), span, height)
    }

    fn postfix_cast(&mut self) -> Result<Expr> {
        let mut operand = self.primary()?;
        while self.eat_symbol("::") {
            let target = self.data_type()?;
            let (span, height) = (operand.span.to(self.previous_span()), operand.height);
            let kind = ExprKind::Cast {
                operand: Box::new(operand),
                target,
                lenient: false,
            };
            operand = node(kind, span, height)?;
        }
        Ok(operand)
    }

    fn primary(&mut self) -> Result<Expr> {
        let token = self.peek().clone();
        match token.kind {
            TokenKind::Integer(text) => {
                self.advance();
                node(
                    ExprKind::Literal(integer_literal(&text, token.span)?),
                    token.span,
                    0,
                )
            }
            TokenKind::Decimal(text) => {
                self.advance();
                node(
                    ExprKind::Literal(decimal_literal(&text, token.span)?),
                    token.span,
                    0,
                )
            }
            TokenKind::Text(text) => {
                self.advance();
                node(ExprKind::Literal(Value::text(text)), token.span, 0)
            }
            TokenKind::Symbol("(") => self.parenthesized(),
            TokenKind::Word(word) => self.word_expression(&word, token.span),
            TokenKind::QuotedName(_) => self.column(),
            _ => Err(self.unexpected("expected an expression")),
        }
    }

    fn parenthesized(&mut self) -> Result<Expr> {
        let start = self.advance().span;
        if self.at_word("SELECT") || self.at_word("WITH") {
            return Err(self.unsupported("subqueries are only supported in FROM"));
        }
        let mut inner = self.expr()?;
        inner.span = start.to(self.expect_symbol(")")?);
        Ok(inner)
    }

    fn word_expression(&mut self, word: &str, span: Span) -> Result<Expr> {
        let literal = match word.to_ascii_uppercase().as_str() {
            "NULL" => Some(Value::Null),
            "TRUE" => Some(Value::Bool(true)),
            "FALSE" => Some(Value::Bool(false)),
            "CASE" => return self.case(),
            "CAST" => return self.cast(false),
            "TRY_CAST" => return self.cast(true),
            _ => None,
        };
        if let Some(value) = literal {
            self.advance();
            return node(ExprKind::Literal(value), span, 0);
        }
        if is_word(&self.peek().kind, "EXISTS")
            && matches!(self.peek_after(), TokenKind::Symbol("("))
        {
            return Err(self.unsupported("EXISTS is not supported"));
        }
        let function_name =
            !is_reserved(word) || ["LEFT", "RIGHT"].contains(&word.to_ascii_uppercase().as_str());
        if function_name && matches!(self.peek_after(), TokenKind::Symbol("(")) {
            return self.call(word, span);
        }
        self.column()
    }

    fn column(&mut self) -> Result<Expr> {
        if !self.at_name() {
            return Err(self.unexpected("expected an expression"));
        }
        let first = self.name("a column name")?;
        let start = first.span;
        let kind = if self.eat_symbol(".") {
            let name = self.name("a column name")?;
            ExprKind::Column {
                table: Some(first),
                name,
            }
        } else {
            ExprKind::Column {
                table: None,
                name: first,
            }
        };
        node(kind, start.to(self.previous_span()), 0)
    }

    fn call(&mut self, word: &str, start: Span) -> Result<Expr> {
        self.advance();
        self.advance();
        let mut star = false;
        let mut distinct = false;
        let mut args = Vec::new();
        if self.eat_symbol("*") {
            star = true;
        } else if !self.at_symbol(")") {
            distinct = self.eat_word("DISTINCT");
            args = self.comma_separated(Self::expr)?;
        }
        let end = self.expect_symbol(")")?;
        if self.at_word("OVER") {
            return Err(self.unsupported("window functions are not supported"));
        }
        let height = args.iter().map(|arg| arg.height).max().unwrap_or(0);
        let kind = ExprKind::Call {
            name: Name {
                text: word.to_string(),
                span: start,
            },
            distinct,
            star,
            args,
        };
        node(kind, start.to(end), height)
    }

    fn case(&mut self) -> Result<Expr> {
        let start = self.advance().span;
        let operand = if self.at_word("WHEN") {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        let mut branches = Vec::new();
        while self.eat_word("WHEN") {
            let condition = self.expr()?;
            self.expect_word("THEN")?;
            branches.push((condition, self.expr()?));
        }
        if branches.is_empty() {
            return Err(self.unexpected("expected WHEN"));
        }
        let otherwise = self.optional_clause("ELSE")?.map(Box::new);
        let end = self.expect_word("END")?;
        let height = branches
            .iter()
            .flat_map(|(condition, result)| [condition.height, result.height])
            .chain(operand.iter().map(|expr| expr.height))
            .chain(otherwise.iter().map(|expr| expr.height))
            .max()
            .unwrap_or(0);
        let kind = ExprKind::Case {
            operand,
            branches,
            otherwise,
        };
        node(kind, start.to(end), height)
    }

    fn cast(&mut self, lenient: bool) -> Result<Expr> {
        let start = self.advance().span;
        self.expect_symbol("(")?;
        let operand = self.expr()?;
        self.expect_word("AS")?;
        let target = self.data_type()?;
        let end = self.expect_symbol(")")?;
        let height = operand.height;
        let kind = ExprKind::Cast {
            operand: Box::new(operand),
            target,
            lenient,
        };
        node(kind, start.to(end), height)
    }

    fn data_type(&mut self) -> Result<DataType> {
        let target = match &self.peek().kind {
            TokenKind::Word(word) => DataType::parse(word),
            _ => None,
        };
        match target {
            Some(target) => {
                self.advance();
                Ok(target)
            }
            None => Err(self
                .unexpected("expected a type name")
                .with_hint("the types are INTEGER, DOUBLE, TEXT and BOOLEAN")),
        }
    }
}

fn is_word(kind: &TokenKind, word: &str) -> bool {
    matches!(kind, TokenKind::Word(found) if found.eq_ignore_ascii_case(word))
}

fn is_reserved(word: &str) -> bool {
    RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(word))
}

fn node(kind: ExprKind, span: Span, child_height: usize) -> Result<Expr> {
    let height = child_height + 1;
    if height > MAX_HEIGHT {
        return Err(Error::at(
            ErrorKind::Syntax,
            span,
            format!("this expression has more than {MAX_HEIGHT} nested operations"),
        ));
    }
    Ok(Expr { kind, span, height })
}

fn binary(op: BinaryOp, left: Expr, right: Expr) -> Result<Expr> {
    let span = left.span.to(right.span);
    let height = left.height.max(right.height);
    let kind = ExprKind::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    };
    node(kind, span, height)
}

fn integer_literal(text: &str, span: Span) -> Result<Value> {
    text.parse().map(Value::Int).map_err(|_| {
        Error::at(
            ErrorKind::Syntax,
            span,
            format!("{text} does not fit in a 64-bit integer"),
        )
    })
}

fn decimal_literal(text: &str, span: Span) -> Result<Value> {
    match text.parse::<f64>() {
        Ok(number) if number.is_finite() => Ok(Value::Float(number)),
        _ => Err(Error::at(
            ErrorKind::Syntax,
            span,
            format!("{text} is too large for a DOUBLE"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(sql: &str) -> Query {
        match parse(sql).unwrap() {
            Statement::Query(query) => query,
            Statement::Explain { query, .. } => query,
        }
    }

    fn first_expr(sql: &str) -> Expr {
        match query(sql).items.remove(0) {
            SelectItem::Expr { expr, .. } => expr,
            other => panic!("{other:?}"),
        }
    }

    fn failure(sql: &str) -> (usize, usize, String) {
        let error = parse(sql).unwrap_err();
        let position = error.position(sql).unwrap();
        (position.line, position.column, error.message)
    }

    #[test]
    fn multiplication_binds_tighter_than_addition() {
        let ExprKind::Binary { op, right, .. } = first_expr("SELECT 1 + 2 * 3").kind else {
            panic!()
        };
        assert_eq!(op, BinaryOp::Add);
        assert!(matches!(
            right.kind,
            ExprKind::Binary {
                op: BinaryOp::Multiply,
                ..
            }
        ));
    }

    #[test]
    fn not_covers_the_whole_predicate() {
        let expr = first_expr("SELECT NOT a IS NULL");
        let ExprKind::Not(inner) = expr.kind else {
            panic!()
        };
        assert!(matches!(inner.kind, ExprKind::IsNull { .. }));
    }

    #[test]
    fn between_does_not_swallow_the_outer_and() {
        let expr = first_expr("SELECT a BETWEEN 1 AND 2 AND b");
        assert!(matches!(expr.kind, ExprKind::And(ref parts) if parts.len() == 2));
    }

    #[test]
    fn accepts_the_smallest_integer() {
        let expr = first_expr("SELECT -9223372036854775808");
        assert_eq!(expr.kind, ExprKind::Literal(Value::Int(i64::MIN)));
        assert!(parse("SELECT 9223372036854775808").is_err());
    }

    #[test]
    fn errors_point_at_the_offending_token() {
        assert_eq!(
            failure("SELECT a\nFROM t\nWHERE AND b"),
            (3, 7, "expected an expression, found 'AND'".into())
        );
        assert_eq!(failure("SELECT a FROM").1, 14);
        assert_eq!(failure("SELECT a b c FROM t").1, 12);
        assert_eq!(
            failure("SELECT (1 + 2").2,
            "expected ')', found the end of the query"
        );
        assert_eq!(failure("SELECT 1 < 2 < 3").1, 14);
        assert_eq!(failure("DELETE FROM t").1, 1);
        assert_eq!(failure("SELECT 1; SELECT 2").1, 11);
        assert_eq!(failure("SELECT a FROM t LIMIT -1").1, 23);
    }

    #[test]
    fn keywords_can_be_quoted_names() {
        assert!(parse("SELECT \"order\" FROM \"group\"").is_ok());
        assert!(parse("SELECT order FROM t").is_err());
    }

    #[test]
    fn unsupported_syntax_is_named() {
        for sql in [
            "SELECT 1 UNION SELECT 2",
            "SELECT a FROM t JOIN u USING (a)",
            "SELECT a IN (SELECT 1)",
            "SELECT sum(a) OVER () FROM t",
            "WITH RECURSIVE x AS (SELECT 1) SELECT 1",
        ] {
            assert!(parse(sql).unwrap_err().message.contains("support"), "{sql}");
        }
    }

    #[test]
    fn deep_nesting_is_refused_without_overflow() {
        let parens = format!("SELECT {}1{}", "(".repeat(50_000), ")".repeat(50_000));
        assert!(parse(&parens).is_err());
        let nots = format!("SELECT {} TRUE", "NOT ".repeat(50_000));
        assert!(parse(&nots).is_err());
        let minuses = format!("SELECT {}x", "- ".repeat(50_000));
        assert!(parse(&minuses).is_err());
        let sums = format!("SELECT 1{}", " + 1".repeat(50_000));
        assert!(parse(&sums).is_err());
        let ors = format!("SELECT x{}", " OR x".repeat(50_000));
        assert!(parse(&ors).is_ok());
    }

    #[test]
    fn arbitrary_input_never_panics() {
        let pieces = [
            "SELECT", "FROM", "(", ")", ",", "'", "\"", "1", "a", ".", "*", "CASE", "WHEN", "NOT",
            "IN", "é", "--", "/*", "BETWEEN", "AND", "::", "JOIN", "ON", "1e", ";",
        ];
        let mut state = 7_u64;
        for _ in 0..20_000 {
            let mut sql = String::from("SELECT ");
            for _ in 0..12 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                sql.push_str(pieces[(state >> 33) as usize % pieces.len()]);
                if state & (1 << 40) != 0 {
                    sql.push(' ');
                }
            }
            if let Err(error) = parse(&sql) {
                error.render(&sql);
            }
        }
    }
}
