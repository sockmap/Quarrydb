use super::binder::Calls;
use super::{AggregateCall, AggregateFunction, ColumnId, Columns};
use crate::ast::{self, BinaryOp, ExprKind, Name, SelectItem};
use crate::error::{Error, ErrorKind, Result, Span};
use crate::expr::Expr;
use crate::functions::{self, FUNCTIONS, Params, Returns, Signature};
use crate::suggest::closest;
use crate::value::{DataType, Value};

const MAX_EXPRESSION_NODES: usize = 200_000;

pub struct ScopeTable {
    pub alias: String,
    pub columns: Vec<(String, ColumnId)>,
}

pub struct Scope<'a> {
    pub tables: Vec<ScopeTable>,
    pub aliases: Vec<(&'a str, &'a ast::Expr)>,
    pub calls: Calls,
    pub references: Vec<(ColumnId, Span)>,
    pub aggregates_allowed: bool,
    pub aliases_allowed: bool,
    inside_aggregate: bool,
    size: usize,
}

impl<'a> Scope<'a> {
    pub fn new(items: &'a [SelectItem]) -> Self {
        let aliases = items
            .iter()
            .filter_map(|item| match item {
                SelectItem::Expr {
                    expr,
                    alias: Some(alias),
                } => Some((alias.text.as_str(), expr)),
                _ => None,
            })
            .collect();
        Self {
            tables: Vec::new(),
            aliases,
            calls: Vec::new(),
            references: Vec::new(),
            aggregates_allowed: false,
            aliases_allowed: false,
            inside_aggregate: false,
            size: 0,
        }
    }

    fn grow(&mut self, nodes: usize, span: Span) -> Result<()> {
        self.size += nodes;
        if self.size <= MAX_EXPRESSION_NODES {
            return Ok(());
        }
        Err(Error::at(
            ErrorKind::Limit,
            span,
            format!(
                "the expressions in this query expand to more than {MAX_EXPRESSION_NODES} operations"
            ),
        ))
    }

    fn alias(&self, name: &str) -> Option<&'a ast::Expr> {
        self.aliases
            .iter()
            .find(|(alias, _)| same(alias, name))
            .map(|(_, expr)| *expr)
    }
}

pub struct Typed {
    pub expr: Expr,
    pub data_type: DataType,
}

impl Typed {
    pub fn new(expr: Expr, data_type: DataType) -> Self {
        Self { expr, data_type }
    }

    fn boolean(expr: Expr) -> Result<Self> {
        Ok(Self::new(expr, DataType::Boolean))
    }

    fn boxed(self) -> Box<Expr> {
        Box::new(self.expr)
    }

    fn coerced(self, target: DataType) -> Expr {
        match (self.data_type, target) {
            (DataType::Integer, DataType::Double) => Expr::Cast {
                operand: Box::new(self.expr),
                target,
                lenient: false,
            },
            _ => self.expr,
        }
    }
}

pub fn same(left: &str, right: &str) -> bool {
    left == right || left.to_lowercase() == right.to_lowercase()
}

pub fn name_error(name: &Name, message: String) -> Error {
    Error::at(ErrorKind::Name, name.span, message)
}

pub fn find_table(scope: &Scope<'_>, name: &Name) -> Result<usize> {
    scope
        .tables
        .iter()
        .position(|table| same(&table.alias, &name.text))
        .ok_or_else(|| {
            let error = name_error(
                name,
                format!("\"{}\" is not a table in this query", name.text),
            );
            let aliases: Vec<&str> = scope
                .tables
                .iter()
                .map(|table| table.alias.as_str())
                .collect();
            match closest(&name.text, &aliases) {
                Some(similar) => error.with_hint(format!("did you mean \"{similar}\"?")),
                None => error,
            }
        })
}

pub fn column_name(scope: &Scope<'_>, id: ColumnId) -> String {
    scope
        .tables
        .iter()
        .flat_map(|table| &table.columns)
        .find(|(_, column)| *column == id)
        .map(|(name, _)| name.clone())
        .unwrap_or_default()
}

fn candidates(tables: &[ScopeTable], name: &str) -> Vec<(ColumnId, String)> {
    let matching = |accept: &dyn Fn(&str) -> bool| -> Vec<(ColumnId, String)> {
        tables
            .iter()
            .flat_map(|table| table.columns.iter().map(move |column| (table, column)))
            .filter(|(_, (column, _))| accept(column))
            .map(|(table, (column, id))| (*id, format!("{}.{column}", table.alias)))
            .collect()
    };
    let exact = matching(&|column| column == name);
    if exact.is_empty() {
        matching(&|column| same(column, name))
    } else {
        exact
    }
}

pub struct ExprBinder<'b, 'a> {
    pub columns: &'b mut Columns,
    pub scope: &'b mut Scope<'a>,
}

impl<'a> ExprBinder<'_, 'a> {
    pub fn bind(&mut self, expr: &'a ast::Expr) -> Result<Typed> {
        self.scope.grow(1, expr.span)?;
        match &expr.kind {
            ExprKind::Literal(value) => {
                Ok(Typed::new(Expr::Literal(value.clone()), value.data_type()))
            }
            ExprKind::Column { table, name } => self.column(table.as_ref(), name),
            ExprKind::Not(operand) => {
                let operand = self.boolean(operand, "NOT")?;
                Typed::boolean(Expr::Not(Box::new(operand)))
            }
            ExprKind::Negate(operand) => {
                let bound = self.number(operand, "-")?;
                let data_type = bound.data_type;
                Ok(Typed::new(Expr::Negate(bound.boxed()), data_type))
            }
            ExprKind::And(items) => Typed::boolean(Expr::And(self.booleans(items, "AND")?)),
            ExprKind::Or(items) => Typed::boolean(Expr::Or(self.booleans(items, "OR")?)),
            ExprKind::Binary { op, left, right } => self.binary(*op, left, right),
            ExprKind::IsNull { operand, negated } => Typed::boolean(Expr::IsNull {
                operand: self.bind(operand)?.boxed(),
                negated: *negated,
            }),
            ExprKind::IsBool {
                operand,
                value,
                negated,
            } => Typed::boolean(Expr::IsBool {
                operand: Box::new(self.boolean(operand, "IS TRUE and IS FALSE")?),
                value: *value,
                negated: *negated,
            }),
            ExprKind::IsDistinct {
                left,
                right,
                negated,
            } => {
                let (left, right) = self.comparable(left, right)?;
                Typed::boolean(Expr::IsDistinct {
                    left: left.boxed(),
                    right: right.boxed(),
                    negated: *negated,
                })
            }
            ExprKind::InList {
                operand,
                list,
                negated,
            } => self.in_list(operand, list, *negated),
            ExprKind::Between {
                operand,
                low,
                high,
                negated,
            } => self.between(operand, low, high, *negated),
            ExprKind::Like {
                operand,
                pattern,
                escape,
                ignore_case,
                negated,
            } => Typed::boolean(Expr::Like {
                operand: Box::new(self.text(operand, "LIKE")?),
                pattern: Box::new(self.text(pattern, "LIKE")?),
                escape: *escape,
                ignore_case: *ignore_case,
                negated: *negated,
            }),
            ExprKind::Case {
                operand,
                branches,
                otherwise,
            } => self.case(operand.as_deref(), branches, otherwise.as_deref()),
            ExprKind::Cast {
                operand,
                target,
                lenient,
            } => Ok(Typed::new(
                Expr::Cast {
                    operand: self.bind(operand)?.boxed(),
                    target: *target,
                    lenient: *lenient,
                },
                *target,
            )),
            ExprKind::Call {
                name,
                distinct,
                star,
                args,
            } => self.call(expr.span, name, *distinct, *star, args),
        }
    }

    fn column(&mut self, table: Option<&Name>, name: &Name) -> Result<Typed> {
        let found = match table {
            Some(table) => {
                let index = find_table(self.scope, table)?;
                candidates(&self.scope.tables[index..=index], &name.text)
            }
            None => candidates(&self.scope.tables, &name.text),
        };
        match found.as_slice() {
            [(id, _)] => {
                if !self.scope.inside_aggregate {
                    self.scope.references.push((*id, name.span));
                }
                Ok(Typed::new(
                    Expr::Column(*id),
                    self.columns.get(*id).data_type,
                ))
            }
            [] => self.alias_or_error(table, name),
            several => {
                let options: Vec<&str> = several.iter().map(|(_, label)| label.as_str()).collect();
                Err(name_error(name, format!("\"{}\" is ambiguous", name.text))
                    .with_hint(format!("it could be {}", options.join(" or "))))
            }
        }
    }

    fn alias_or_error(&mut self, table: Option<&Name>, name: &Name) -> Result<Typed> {
        let aliased = match table {
            Some(_) => None,
            None => self.scope.alias(&name.text),
        };
        if let Some(expr) = aliased
            && self.scope.aliases_allowed
        {
            self.scope.aliases_allowed = false;
            let bound = self.bind(expr);
            self.scope.aliases_allowed = true;
            return bound;
        }
        let error = name_error(name, format!("there is no column \"{}\"", name.text));
        if aliased.is_some() {
            return Err(error.with_hint(format!(
                "\"{}\" is a select alias, which is not available here; repeat its expression",
                name.text
            )));
        }
        let names: Vec<&str> = self
            .scope
            .tables
            .iter()
            .filter(|scope_table| table.is_none_or(|table| same(&scope_table.alias, &table.text)))
            .flat_map(|scope_table| scope_table.columns.iter().map(|(name, _)| name.as_str()))
            .collect();
        Err(match closest(&name.text, &names) {
            Some(similar) => error.with_hint(format!("did you mean \"{similar}\"?")),
            None if names.is_empty() => error.with_hint("this query has no FROM clause"),
            None => error,
        })
    }

    fn typed_operand(
        &mut self,
        expr: &'a ast::Expr,
        wanted: DataType,
        accept: fn(DataType) -> bool,
        user: &str,
    ) -> Result<Typed> {
        let bound = self.bind(expr)?;
        if accept(bound.data_type) {
            return Ok(bound);
        }
        let error = Error::at(
            ErrorKind::Type,
            expr.span,
            format!("{user} needs {wanted}, but this is {}", bound.data_type),
        );
        Err(if wanted == DataType::Boolean {
            error
        } else {
            error.with_hint(format!("convert it with CAST(... AS {wanted})"))
        })
    }

    fn boolean(&mut self, expr: &'a ast::Expr, user: &str) -> Result<Expr> {
        let accept = |found| matches!(found, DataType::Boolean | DataType::Null);
        Ok(self
            .typed_operand(expr, DataType::Boolean, accept, user)?
            .expr)
    }

    fn booleans(&mut self, items: &'a [ast::Expr], user: &str) -> Result<Vec<Expr>> {
        items.iter().map(|item| self.boolean(item, user)).collect()
    }

    fn text(&mut self, expr: &'a ast::Expr, user: &str) -> Result<Expr> {
        let accept = |found| matches!(found, DataType::Text | DataType::Null);
        Ok(self.typed_operand(expr, DataType::Text, accept, user)?.expr)
    }

    fn number(&mut self, expr: &'a ast::Expr, user: &str) -> Result<Typed> {
        self.typed_operand(expr, DataType::Double, DataType::is_numeric, user)
    }

    fn integer(&mut self, expr: &'a ast::Expr, user: &str) -> Result<Expr> {
        let accept = |found| matches!(found, DataType::Integer | DataType::Null);
        Ok(self
            .typed_operand(expr, DataType::Integer, accept, user)?
            .expr)
    }

    fn comparable(&mut self, left: &'a ast::Expr, right: &'a ast::Expr) -> Result<(Typed, Typed)> {
        let (first, second) = (self.bind(left)?, self.bind(right)?);
        require_common(first.data_type, second.data_type, left.span.to(right.span))?;
        Ok((first, second))
    }

    fn binary(&mut self, op: BinaryOp, left: &'a ast::Expr, right: &'a ast::Expr) -> Result<Typed> {
        if op.is_comparison() {
            let (left, right) = self.comparable(left, right)?;
            return Typed::boolean(Expr::Binary {
                op,
                left: left.boxed(),
                right: right.boxed(),
            });
        }
        if op == BinaryOp::Concat {
            let (left, right) = (self.bind(left)?, self.bind(right)?);
            let expr = Expr::Binary {
                op,
                left: left.boxed(),
                right: right.boxed(),
            };
            return Ok(Typed::new(expr, DataType::Text));
        }
        let (left, right) = (
            self.number(left, op.symbol())?,
            self.number(right, op.symbol())?,
        );
        let data_type = left
            .data_type
            .common(right.data_type)
            .unwrap_or(DataType::Double);
        let expr = Expr::Binary {
            op,
            left: left.boxed(),
            right: right.boxed(),
        };
        Ok(Typed::new(expr, data_type))
    }

    fn in_list(
        &mut self,
        operand: &'a ast::Expr,
        list: &'a [ast::Expr],
        negated: bool,
    ) -> Result<Typed> {
        let bound = self.bind(operand)?;
        let mut items = Vec::with_capacity(list.len());
        for item in list {
            let candidate = self.bind(item)?;
            require_common(bound.data_type, candidate.data_type, item.span)?;
            items.push(candidate.expr);
        }
        Typed::boolean(Expr::InList {
            operand: bound.boxed(),
            list: items,
            negated,
        })
    }

    fn between(
        &mut self,
        operand: &'a ast::Expr,
        low: &'a ast::Expr,
        high: &'a ast::Expr,
        negated: bool,
    ) -> Result<Typed> {
        let (value, low) = self.comparable(operand, low)?;
        self.scope.grow(value.expr.size(), operand.span)?;
        let high_span = high.span;
        let high = self.bind(high)?;
        require_common(value.data_type, high.data_type, high_span)?;
        let range = Expr::And(vec![
            Expr::Binary {
                op: BinaryOp::GreaterEqual,
                left: Box::new(value.expr.clone()),
                right: low.boxed(),
            },
            Expr::Binary {
                op: BinaryOp::LessEqual,
                left: value.boxed(),
                right: high.boxed(),
            },
        ]);
        Typed::boolean(if negated {
            Expr::Not(Box::new(range))
        } else {
            range
        })
    }

    fn case(
        &mut self,
        operand: Option<&'a ast::Expr>,
        branches: &'a [(ast::Expr, ast::Expr)],
        otherwise: Option<&'a ast::Expr>,
    ) -> Result<Typed> {
        let mut conditions = Vec::new();
        let mut results = Vec::new();
        for (condition, result) in branches {
            conditions.push(match operand {
                None => self.boolean(condition, "WHEN")?,
                Some(operand) => {
                    let (left, right) = self.comparable(operand, condition)?;
                    Expr::Binary {
                        op: BinaryOp::Equal,
                        left: left.boxed(),
                        right: right.boxed(),
                    }
                }
            });
            results.push((self.bind(result)?, result.span));
        }
        if let Some(otherwise) = otherwise {
            results.push((self.bind(otherwise)?, otherwise.span));
        }
        let (mut results, data_type) = unify(results)?;
        let otherwise = if results.len() > conditions.len() {
            results.pop()
        } else {
            None
        };
        let expr = Expr::Case {
            branches: conditions.into_iter().zip(results).collect(),
            otherwise: Box::new(otherwise.unwrap_or(Expr::Literal(Value::Null))),
        };
        Ok(Typed::new(expr, data_type))
    }

    fn call(
        &mut self,
        span: Span,
        name: &Name,
        distinct: bool,
        star: bool,
        args: &'a [ast::Expr],
    ) -> Result<Typed> {
        if let Some(function) = AggregateFunction::parse(&name.text) {
            return self.aggregate(span, function, distinct, star, args);
        }
        let Some(signature) = functions::lookup(&name.text) else {
            return Err(unknown_function(name));
        };
        if distinct || star {
            return Err(Error::at(
                ErrorKind::Type,
                span,
                format!(
                    "{} is not an aggregate, so it takes plain arguments",
                    signature.name
                ),
            ));
        }
        if !(signature.min_args..=signature.max_args).contains(&args.len()) {
            return Err(Error::at(
                ErrorKind::Type,
                span,
                format!("{} was given {} arguments", signature.name, args.len()),
            )
            .with_hint(format!("usage: {}", signature.usage)));
        }
        let (args, common) = self.arguments(signature, args)?;
        let data_type = match signature.returns {
            Returns::Common => common,
            Returns::Fixed(data_type) => data_type,
        };
        let expr = Expr::Call {
            function: signature.function,
            args,
        };
        Ok(Typed::new(expr, data_type))
    }

    fn arguments(
        &mut self,
        signature: &Signature,
        args: &'a [ast::Expr],
    ) -> Result<(Vec<Expr>, DataType)> {
        let user = format!("{}()", signature.name);
        if signature.params == Params::SameType {
            let mut bound = Vec::new();
            for arg in args {
                bound.push((self.bind(arg)?, arg.span));
            }
            return unify(bound);
        }
        let mut common = DataType::Null;
        let mut exprs = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let leading = index == 0;
            exprs.push(match signature.params {
                Params::NumberThenInteger | Params::TextThenIntegers if !leading => {
                    self.integer(arg, &user)?
                }
                Params::Number | Params::NumberThenInteger => {
                    let bound = self.number(arg, &user)?;
                    common = bound.data_type;
                    bound.expr
                }
                _ => self.text(arg, &user)?,
            });
        }
        Ok((exprs, common))
    }

    fn aggregate(
        &mut self,
        span: Span,
        function: AggregateFunction,
        distinct: bool,
        star: bool,
        args: &'a [ast::Expr],
    ) -> Result<Typed> {
        let name = function.name();
        if !self.scope.aggregates_allowed {
            return Err(Error::at(
                ErrorKind::Name,
                span,
                format!("{name}() is an aggregate and cannot be used here"),
            )
            .with_hint("filter on aggregates with HAVING"));
        }
        if self.scope.inside_aggregate {
            return Err(Error::at(
                ErrorKind::Name,
                span,
                "aggregates cannot be nested",
            ));
        }
        let usable = if star {
            function == AggregateFunction::Count && !distinct
        } else {
            args.len() == 1
        };
        if !usable {
            return Err(Error::at(
                ErrorKind::Type,
                span,
                format!("{name}() takes exactly one argument"),
            ));
        }
        let (argument, data_type) = match args.first() {
            None => (None, DataType::Integer),
            Some(arg) => {
                self.scope.inside_aggregate = true;
                let bound = match function {
                    AggregateFunction::Sum | AggregateFunction::Avg => {
                        self.number(arg, &format!("{name}()"))
                    }
                    _ => self.bind(arg),
                };
                self.scope.inside_aggregate = false;
                let bound = bound?;
                let data_type = match function {
                    AggregateFunction::Count => DataType::Integer,
                    AggregateFunction::Avg => DataType::Double,
                    _ => bound.data_type,
                };
                (Some(bound.expr), data_type)
            }
        };
        let call = AggregateCall {
            function,
            argument,
            distinct: distinct
                && !matches!(function, AggregateFunction::Min | AggregateFunction::Max),
        };
        Ok(Typed::new(
            Expr::Column(self.register(call, data_type)),
            data_type,
        ))
    }

    fn register(&mut self, call: AggregateCall, data_type: DataType) -> ColumnId {
        if let Some((id, _)) = self.scope.calls.iter().find(|(_, known)| *known == call) {
            return *id;
        }
        let label = super::explain::aggregate_text(&call, self.columns);
        let id = self.columns.add(label, data_type);
        self.scope.calls.push((id, call));
        id
    }
}

fn require_common(left: DataType, right: DataType, span: Span) -> Result<()> {
    if left.common(right).is_some() {
        return Ok(());
    }
    Err(Error::at(
        ErrorKind::Type,
        span,
        format!("cannot compare {left} with {right}"),
    )
    .with_hint("convert one side with CAST or TRY_CAST"))
}

fn unify(items: Vec<(Typed, Span)>) -> Result<(Vec<Expr>, DataType)> {
    let mut common = DataType::Null;
    for (item, span) in &items {
        common = common.common(item.data_type).ok_or_else(|| {
            Error::at(
                ErrorKind::Type,
                *span,
                format!(
                    "this is {}, but the values before it are {common}",
                    item.data_type
                ),
            )
            .with_hint("all results must share one type; convert them with CAST")
        })?;
    }
    let exprs = items
        .into_iter()
        .map(|(item, _)| item.coerced(common))
        .collect();
    Ok((exprs, common))
}

fn unknown_function(name: &Name) -> Error {
    let error = name_error(name, format!("there is no function {}()", name.text));
    let mut names: Vec<&str> = FUNCTIONS.iter().map(|signature| signature.name).collect();
    names.extend(["count", "sum", "avg", "min", "max"]);
    match closest(&name.text, &names) {
        Some(similar) => error.with_hint(format!("did you mean {similar}()?")),
        None => error,
    }
}
