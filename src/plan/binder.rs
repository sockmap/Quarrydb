use super::expressions::{
    ExprBinder, Scope, ScopeTable, Typed, column_name, find_table, name_error, same,
};
use super::{AggregateCall, ColumnId, Columns, Plan, ScanColumn, SortKey, split_conjunction};
use crate::ast::{self, ExprKind, JoinKind, Name, OrderItem, SelectItem, TableRef, TableSource};
use crate::error::{Error, ErrorKind, Result, Span};
use crate::expr::Expr;
use crate::storage::Catalog;
use crate::value::{DataType, Value};

const MAX_CTE_EXPANSIONS: usize = 64;

#[derive(Debug, Clone)]
pub struct OutputColumn {
    pub name: String,
    pub data_type: DataType,
}

pub struct BoundQuery {
    pub plan: Plan,
    pub columns: Columns,
    pub output: Vec<OutputColumn>,
}

pub fn bind(catalog: &Catalog, sql: &str, query: &ast::Query) -> Result<BoundQuery> {
    let mut binder = Binder {
        catalog,
        sql,
        columns: Columns::default(),
        ctes: Vec::new(),
        expansions: 0,
    };
    let (plan, output) = binder.query(query)?;
    let output = output
        .into_iter()
        .map(|(name, id)| OutputColumn {
            name,
            data_type: match binder.columns.get(id).data_type {
                DataType::Null => DataType::Text,
                known => known,
            },
        })
        .collect();
    Ok(BoundQuery {
        plan,
        columns: binder.columns,
        output,
    })
}

type Output = Vec<(String, ColumnId)>;

#[derive(Clone)]
struct CommonTable<'a> {
    name: &'a str,
    body: &'a ast::Query,
    visible: usize,
}

struct Binder<'a> {
    catalog: &'a Catalog,
    sql: &'a str,
    columns: Columns,
    ctes: Vec<CommonTable<'a>>,
    expansions: usize,
}

struct SelectedExpr {
    name: String,
    span: Span,
    visible: bool,
    bound: Typed,
}

struct OrderTarget {
    index: usize,
    descending: bool,
    nulls_first: bool,
}

impl<'a> Binder<'a> {
    fn query(&mut self, query: &'a ast::Query) -> Result<(Plan, Output)> {
        let outer = self.ctes.len();
        for (index, (name, body)) in query.ctes.iter().enumerate() {
            let repeated = query.ctes[..index]
                .iter()
                .any(|(other, _)| same(&other.text, &name.text));
            if repeated {
                return Err(name_error(
                    name,
                    format!("\"{}\" is defined twice", name.text),
                ));
            }
            let visible = self.ctes.len();
            self.ctes.push(CommonTable {
                name: &name.text,
                body,
                visible,
            });
        }
        let result = self.select(query);
        self.ctes.truncate(outer);
        result
    }

    fn select(&mut self, query: &'a ast::Query) -> Result<(Plan, Output)> {
        let mut scope = Scope::new(&query.items);
        let mut plan = match &query.from {
            Some(table) => self.table(table, &mut scope)?,
            None => Plan::OneRow,
        };
        for join in &query.joins {
            plan = self.join(plan, join, &mut scope)?;
        }
        if let Some(filter) = &query.filter {
            let predicate = self.condition(filter, &mut scope, "WHERE")?;
            plan = filtered(plan, predicate);
        }

        scope.aliases_allowed = true;
        let groups = self.groups(query, &mut scope)?;
        scope.aggregates_allowed = true;
        scope.aliases_allowed = false;
        scope.references.clear();
        let mut selected = self.select_items(&query.items, &mut scope)?;
        scope.aliases_allowed = true;
        let mut having = match &query.having {
            Some(having) => Some((self.condition(having, &mut scope, "HAVING")?, having.span)),
            None => None,
        };
        let order = query
            .order_by
            .iter()
            .map(|item| self.order_target(item, &mut selected, &mut scope, query.distinct))
            .collect::<Result<Vec<_>>>()?;

        if !groups.is_empty() || !scope.calls.is_empty() || having.is_some() {
            for item in &mut selected {
                self.use_groups(&mut item.bound.expr, item.span, &groups, &scope)?;
            }
            if let Some((predicate, span)) = &mut having {
                self.use_groups(predicate, *span, &groups, &scope)?;
            }
            plan = Plan::Aggregate {
                input: Box::new(plan),
                groups,
                calls: std::mem::take(&mut scope.calls),
            };
        }
        if let Some((predicate, _)) = having {
            plan = filtered(plan, predicate);
        }
        Ok(self.finish(plan, query, selected, &order))
    }

    fn finish(
        &mut self,
        input: Plan,
        query: &ast::Query,
        selected: Vec<SelectedExpr>,
        order: &[OrderTarget],
    ) -> (Plan, Output) {
        let mut exprs = Vec::new();
        let mut output = Vec::new();
        for item in selected {
            let id = self.columns.add(item.name.clone(), item.bound.data_type);
            exprs.push((id, item.bound.expr));
            if item.visible {
                output.push((item.name, id));
            }
        }
        let ids: Vec<ColumnId> = exprs.iter().map(|(id, _)| *id).collect();
        let mut plan = Plan::Project {
            input: Box::new(input),
            exprs,
        };
        if query.distinct {
            plan = Plan::Distinct {
                input: Box::new(plan),
            };
        }
        if !order.is_empty() {
            plan = Plan::Sort {
                input: Box::new(plan),
                keys: order
                    .iter()
                    .map(|target| SortKey {
                        column: ids[target.index],
                        descending: target.descending,
                        nulls_first: target.nulls_first,
                    })
                    .collect(),
                top: None,
            };
        }
        if query.limit.is_some() || query.offset > 0 {
            plan = Plan::Limit {
                input: Box::new(plan),
                limit: query.limit,
                offset: query.offset,
            };
        }
        if output.len() < ids.len() {
            plan = self.without_hidden(plan, &mut output);
        }
        (plan, output)
    }

    fn without_hidden(&mut self, input: Plan, output: &mut Output) -> Plan {
        let mut exprs = Vec::new();
        for (name, id) in output {
            let kept = self
                .columns
                .add(name.clone(), self.columns.get(*id).data_type);
            exprs.push((kept, Expr::Column(*id)));
            *id = kept;
        }
        Plan::Project {
            input: Box::new(input),
            exprs,
        }
    }

    fn table(&mut self, reference: &'a TableRef, scope: &mut Scope<'a>) -> Result<Plan> {
        let (plan, default_alias, columns) = match &reference.source {
            TableSource::Derived(query) => {
                let (plan, output) = self.query(query)?;
                (plan, String::new(), output)
            }
            TableSource::Named(name) => self.named_table(name, reference)?,
        };
        let alias = reference
            .alias
            .as_ref()
            .map_or(default_alias, |alias| alias.text.clone());
        if !alias.is_empty() && scope.tables.iter().any(|table| same(&table.alias, &alias)) {
            return Err(Error::at(
                ErrorKind::Name,
                reference.span,
                format!("the table name \"{alias}\" is used twice"),
            )
            .with_hint("give each table its own alias, for example orders AS o"));
        }
        scope.tables.push(ScopeTable { alias, columns });
        Ok(plan)
    }

    fn named_table(
        &mut self,
        name: &'a Name,
        reference: &TableRef,
    ) -> Result<(Plan, String, Output)> {
        let cte = self
            .ctes
            .iter()
            .rev()
            .find(|cte| same(cte.name, &name.text));
        if let Some(cte) = cte.cloned() {
            let (plan, output) = self.common_table(&cte, name)?;
            return Ok((plan, cte.name.to_string(), output));
        }
        let table = self
            .catalog
            .table(&name.text)
            .map_err(|error| error.or_span(name.span))?;
        let alias = match &reference.alias {
            Some(alias) => alias.text.clone(),
            None => table
                .name
                .rsplit('/')
                .next()
                .unwrap_or(&table.name)
                .to_string(),
        };
        let mut output = Vec::new();
        let mut names = Vec::new();
        for (source, column) in table.columns.iter().enumerate() {
            let label = format!("{alias}.{}", column.name);
            let id = self.columns.add(label, column.data_type);
            output.push(ScanColumn { id, source });
            names.push((column.name.clone(), id));
        }
        let plan = Plan::Scan {
            table,
            alias: alias.clone(),
            output,
            filter_only: Vec::new(),
            filters: Vec::new(),
        };
        Ok((plan, alias, names))
    }

    fn common_table(&mut self, cte: &CommonTable<'a>, name: &Name) -> Result<(Plan, Output)> {
        self.expansions += 1;
        if self.expansions > MAX_CTE_EXPANSIONS {
            return Err(Error::at(
                ErrorKind::Limit,
                name.span,
                format!("WITH queries are used more than {MAX_CTE_EXPANSIONS} times"),
            ));
        }
        let hidden = self.ctes.split_off(cte.visible);
        let result = self.query(cte.body);
        self.ctes.extend(hidden);
        result
    }

    fn join(&mut self, left: Plan, join: &'a ast::Join, scope: &mut Scope<'a>) -> Result<Plan> {
        let right = self.table(&join.table, scope)?;
        let residual = match &join.on {
            Some(on) => split_conjunction(self.condition(on, scope, "ON")?),
            None => Vec::new(),
        };
        let kind = match join.kind {
            JoinKind::Cross => JoinKind::Inner,
            kind => kind,
        };
        Ok(Plan::Join {
            kind,
            left: Box::new(left),
            right: Box::new(right),
            keys: Vec::new(),
            residual,
            build_left: false,
        })
    }

    fn typed(&mut self, expr: &'a ast::Expr, scope: &mut Scope<'a>) -> Result<Typed> {
        ExprBinder {
            columns: &mut self.columns,
            scope,
        }
        .bind(expr)
    }

    fn condition(
        &mut self,
        expr: &'a ast::Expr,
        scope: &mut Scope<'a>,
        clause: &str,
    ) -> Result<Expr> {
        let bound = self.typed(expr, scope)?;
        if matches!(bound.data_type, DataType::Boolean | DataType::Null) {
            return Ok(bound.expr);
        }
        Err(Error::at(
            ErrorKind::Type,
            expr.span,
            format!(
                "{clause} needs a BOOLEAN condition, but this is {}",
                bound.data_type
            ),
        ))
    }

    fn groups(
        &mut self,
        query: &'a ast::Query,
        scope: &mut Scope<'a>,
    ) -> Result<Vec<(ColumnId, Expr)>> {
        let mut groups: Vec<(ColumnId, Expr)> = Vec::new();
        for item in &query.group_by {
            let target = match ordinal(item) {
                None => item,
                Some(position) => match query.items.get(position.wrapping_sub(1)) {
                    Some(SelectItem::Expr { expr, .. }) => expr,
                    _ => return Err(bad_ordinal(item.span, "GROUP BY")),
                },
            };
            let bound = self.typed(target, scope)?;
            if groups.iter().all(|(_, known)| *known != bound.expr) {
                let id = self.columns.add(self.source(target.span), bound.data_type);
                groups.push((id, bound.expr));
            }
        }
        Ok(groups)
    }

    fn select_items(
        &mut self,
        items: &'a [SelectItem],
        scope: &mut Scope<'a>,
    ) -> Result<Vec<SelectedExpr>> {
        let mut selected = Vec::new();
        for item in items {
            match item {
                SelectItem::Wildcard(span) if scope.tables.is_empty() => {
                    return Err(Error::at(ErrorKind::Name, *span, "* needs a FROM clause"));
                }
                SelectItem::Wildcard(span) => {
                    for index in 0..scope.tables.len() {
                        self.expand_table(index, *span, scope, &mut selected);
                    }
                }
                SelectItem::TableWildcard(name) => {
                    let index = find_table(scope, name)?;
                    self.expand_table(index, name.span, scope, &mut selected);
                }
                SelectItem::Expr { expr, alias } => {
                    let bound = self.typed(expr, scope)?;
                    let name = match (alias, &expr.kind, &bound.expr) {
                        (Some(alias), _, _) => alias.text.clone(),
                        (None, ExprKind::Column { .. }, Expr::Column(id)) => {
                            column_name(scope, *id)
                        }
                        _ => self.source(expr.span),
                    };
                    selected.push(SelectedExpr {
                        name,
                        span: expr.span,
                        visible: true,
                        bound,
                    });
                }
            }
        }
        Ok(selected)
    }

    fn expand_table(
        &self,
        index: usize,
        span: Span,
        scope: &mut Scope<'a>,
        selected: &mut Vec<SelectedExpr>,
    ) {
        for (name, id) in &scope.tables[index].columns {
            scope.references.push((*id, span));
            selected.push(SelectedExpr {
                name: name.clone(),
                span,
                visible: true,
                bound: Typed::new(Expr::Column(*id), self.columns.get(*id).data_type),
            });
        }
    }

    fn order_target(
        &mut self,
        item: &'a OrderItem,
        selected: &mut Vec<SelectedExpr>,
        scope: &mut Scope<'a>,
        distinct: bool,
    ) -> Result<OrderTarget> {
        Ok(OrderTarget {
            index: self.order_index(&item.expr, selected, scope, distinct)?,
            descending: item.descending,
            nulls_first: item.nulls_first.unwrap_or(!item.descending),
        })
    }

    fn order_index(
        &mut self,
        expr: &'a ast::Expr,
        selected: &mut Vec<SelectedExpr>,
        scope: &mut Scope<'a>,
        distinct: bool,
    ) -> Result<usize> {
        let visible = selected.iter().filter(|item| item.visible).count();
        if let Some(position) = ordinal(expr) {
            return if (1..=visible).contains(&position) {
                Ok(position - 1)
            } else {
                Err(bad_ordinal(expr.span, "ORDER BY"))
            };
        }
        if let ExprKind::Column { table: None, name } = &expr.kind
            && let Some(index) = selected[..visible]
                .iter()
                .position(|item| same(&item.name, &name.text))
        {
            return Ok(index);
        }
        let bound = self.typed(expr, scope)?;
        if let Some(index) = selected
            .iter()
            .position(|item| item.bound.expr == bound.expr)
        {
            return Ok(index);
        }
        if distinct {
            return Err(Error::at(
                ErrorKind::Name,
                expr.span,
                "with SELECT DISTINCT, ORDER BY can only use selected columns",
            ));
        }
        selected.push(SelectedExpr {
            name: self.source(expr.span),
            span: expr.span,
            visible: false,
            bound,
        });
        Ok(selected.len() - 1)
    }

    fn use_groups(
        &self,
        expr: &mut Expr,
        span: Span,
        groups: &[(ColumnId, Expr)],
        scope: &Scope<'a>,
    ) -> Result<()> {
        substitute_groups(expr, groups);
        let known = |id: ColumnId| {
            groups.iter().any(|(group, _)| *group == id)
                || scope.calls.iter().any(|(call, _)| *call == id)
        };
        let mut ungrouped = None;
        expr.visit_columns(&mut |id| {
            if !known(id) && ungrouped.is_none() {
                ungrouped = Some(id);
            }
        });
        let Some(id) = ungrouped else { return Ok(()) };
        let within = |place: &Span| place.start >= span.start && place.end <= span.end;
        let place = scope
            .references
            .iter()
            .find(|(reference, place)| *reference == id && within(place))
            .map_or(span, |(_, place)| *place);
        Err(Error::at(
            ErrorKind::Name,
            place,
            format!(
                "{} must appear in GROUP BY or inside an aggregate function",
                self.columns.get(id).label
            ),
        ))
    }

    fn source(&self, span: Span) -> String {
        let text = &self.sql[span.start..span.end];
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

fn filtered(input: Plan, predicate: Expr) -> Plan {
    Plan::Filter {
        input: Box::new(input),
        predicates: split_conjunction(predicate),
    }
}

fn substitute_groups(expr: &mut Expr, groups: &[(ColumnId, Expr)]) {
    if let Some((id, _)) = groups.iter().find(|(_, group)| group == expr) {
        *expr = Expr::Column(*id);
        return;
    }
    for child in expr.children_mut() {
        substitute_groups(child, groups);
    }
}

fn ordinal(expr: &ast::Expr) -> Option<usize> {
    match expr.kind {
        ExprKind::Literal(Value::Int(position)) => Some(usize::try_from(position).unwrap_or(0)),
        _ => None,
    }
}

fn bad_ordinal(span: Span, clause: &str) -> Error {
    Error::at(
        ErrorKind::Name,
        span,
        format!("this {clause} position is not in the select list"),
    )
}

pub(super) type Calls = Vec<(ColumnId, AggregateCall)>;
