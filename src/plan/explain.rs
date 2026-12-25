use super::{AggregateCall, Columns, Plan};
use crate::ast::JoinKind;
use crate::expr::Expr;
use crate::value::{DataType, Value};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanNode {
    pub operator: String,
    pub details: Vec<PlanDetail>,
    pub measured: Option<Measured>,
    pub children: Vec<PlanNode>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanDetail {
    pub label: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct Measured {
    pub rows: u64,
    pub total_ms: f64,
    pub self_ms: f64,
}

pub fn describe(plan: &Plan, columns: &Columns) -> PlanNode {
    let list = |exprs: &[Expr], separator: &str| {
        exprs
            .iter()
            .map(|expr| expr_text(expr, columns))
            .collect::<Vec<_>>()
            .join(separator)
    };
    let (operator, details) = match plan {
        Plan::OneRow => ("One row".to_string(), Vec::new()),
        Plan::Scan {
            table,
            alias,
            output,
            filters,
            ..
        } => {
            let names: Vec<&str> = output
                .iter()
                .map(|column| table.columns[column.source].name.as_str())
                .collect();
            let read = if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            };
            let mut details = vec![detail("file", table.file.clone())];
            if *alias != table.name {
                details.push(detail("alias", alias.clone()));
            }
            details.push(detail("rows in file", table.row_count.to_string()));
            details.push(detail(
                "columns",
                format!("{read} ({} of {})", names.len(), table.columns.len()),
            ));
            if !filters.is_empty() {
                details.push(detail("filter", list(filters, " AND ")));
            }
            (format!("{} scan", table.format.label()), details)
        }
        Plan::Filter { predicates, .. } => (
            "Filter".to_string(),
            vec![detail("condition", list(predicates, " AND "))],
        ),
        Plan::Project { exprs, .. } => {
            let text = exprs
                .iter()
                .map(|(id, expr)| projection_text(&columns.get(*id).label, expr, columns))
                .collect::<Vec<_>>()
                .join(", ");
            ("Project".to_string(), vec![detail("output", text)])
        }
        Plan::Join {
            kind,
            keys,
            residual,
            build_left,
            ..
        } => {
            let mut details = Vec::new();
            if !keys.is_empty() {
                let text = keys
                    .iter()
                    .map(|(left, right)| {
                        format!(
                            "{} = {}",
                            expr_text(left, columns),
                            expr_text(right, columns)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" AND ");
                details.push(detail("on", text));
            }
            if !residual.is_empty() {
                details.push(detail("also", list(residual, " AND ")));
            }
            details.push(detail(
                "held in memory",
                if *build_left {
                    "left input"
                } else {
                    "right input"
                }
                .to_string(),
            ));
            let method = if keys.is_empty() {
                "nested loop join"
            } else {
                "hash join"
            };
            (format!("{} {method}", join_name(*kind)), details)
        }
        Plan::Aggregate { groups, calls, .. } => {
            let mut details = Vec::new();
            if !groups.is_empty() {
                let exprs: Vec<Expr> = groups.iter().map(|(_, expr)| expr.clone()).collect();
                details.push(detail("group by", list(&exprs, ", ")));
            }
            if !calls.is_empty() {
                let text = calls
                    .iter()
                    .map(|(_, call)| aggregate_text(call, columns))
                    .collect::<Vec<_>>()
                    .join(", ");
                details.push(detail("compute", text));
            }
            ("Aggregate".to_string(), details)
        }
        Plan::Distinct { .. } => ("Distinct".to_string(), Vec::new()),
        Plan::Sort { keys, top, .. } => {
            let text = keys
                .iter()
                .map(|key| {
                    let direction = if key.descending { " DESC" } else { "" };
                    let nulls = match (key.descending, key.nulls_first) {
                        (false, false) => " NULLS LAST",
                        (true, true) => " NULLS FIRST",
                        _ => "",
                    };
                    format!("{}{direction}{nulls}", columns.get(key.column).label)
                })
                .collect::<Vec<_>>()
                .join(", ");
            let mut details = vec![detail("by", text)];
            if let Some(top) = top {
                details.push(detail("keep", format!("first {top}")));
            }
            let name = if top.is_some() { "Top rows" } else { "Sort" };
            (name.to_string(), details)
        }
        Plan::Limit { limit, offset, .. } => {
            let mut details = Vec::new();
            if let Some(limit) = limit {
                details.push(detail("rows", limit.to_string()));
            }
            if *offset > 0 {
                details.push(detail("skip", offset.to_string()));
            }
            ("Limit".to_string(), details)
        }
    };
    PlanNode {
        operator,
        details,
        measured: None,
        children: plan
            .children()
            .into_iter()
            .map(|child| describe(child, columns))
            .collect(),
    }
}

pub fn render(node: &PlanNode) -> String {
    let mut lines = Vec::new();
    render_node(node, "", "", &mut lines);
    lines.join("\n")
}

fn render_node(node: &PlanNode, first: &str, rest: &str, lines: &mut Vec<String>) {
    let measured = node.measured.map_or(String::new(), |measured| {
        format!(
            "  [rows {}, self {:.3} ms, total {:.3} ms]",
            measured.rows, measured.self_ms, measured.total_ms
        )
    });
    lines.push(format!("{first}{}{measured}", node.operator));
    let bar = if node.children.is_empty() {
        "    "
    } else {
        "│   "
    };
    for detail in &node.details {
        lines.push(format!("{rest}{bar}{}: {}", detail.label, detail.text));
    }
    for (index, child) in node.children.iter().enumerate() {
        let last = index + 1 == node.children.len();
        let (branch, continuation) = if last {
            ("└─ ", "   ")
        } else {
            ("├─ ", "│  ")
        };
        render_node(
            child,
            &format!("{rest}{branch}"),
            &format!("{rest}{continuation}"),
            lines,
        );
    }
}

fn detail(label: &'static str, text: String) -> PlanDetail {
    PlanDetail { label, text }
}

fn join_name(kind: JoinKind) -> &'static str {
    match kind {
        JoinKind::Inner | JoinKind::Cross => "Inner",
        JoinKind::Left => "Left",
        JoinKind::Right => "Right",
        JoinKind::Full => "Full",
    }
}

fn projection_text(label: &str, expr: &Expr, columns: &Columns) -> String {
    let text = expr_text(expr, columns);
    if text == label || text.rsplit('.').next() == Some(label) {
        text
    } else {
        format!("{text} AS {label}")
    }
}

pub fn aggregate_text(call: &AggregateCall, columns: &Columns) -> String {
    let argument = call
        .argument
        .as_ref()
        .map_or_else(|| "*".to_string(), |argument| expr_text(argument, columns));
    let distinct = if call.distinct { "DISTINCT " } else { "" };
    format!("{}({distinct}{argument})", call.function.name())
}

fn literal_text(value: &Value) -> String {
    match value {
        Value::Text(text) => format!("'{}'", text.replace('\'', "''")),
        Value::Bool(flag) => flag.to_string().to_uppercase(),
        other => other.to_string(),
    }
}

pub fn expr_text(expr: &Expr, columns: &Columns) -> String {
    let show = |expr: &Expr| operand_text(expr, columns);
    let join = |items: &[Expr], separator: &str| {
        items.iter().map(show).collect::<Vec<_>>().join(separator)
    };
    let not = |negated: bool| if negated { "NOT " } else { "" };
    match expr {
        Expr::Column(id) => columns.get(*id).label.clone(),
        Expr::Literal(value) => literal_text(value),
        Expr::Not(operand) => format!("NOT {}", show(operand)),
        Expr::Negate(operand) => format!("-{}", show(operand)),
        Expr::And(items) => join(items, " AND "),
        Expr::Or(items) => join(items, " OR "),
        Expr::Binary { op, left, right } => {
            format!("{} {} {}", show(left), op.symbol(), show(right))
        }
        Expr::IsNull { operand, negated } => format!("{} IS {}NULL", show(operand), not(*negated)),
        Expr::IsBool {
            operand,
            value,
            negated,
        } => format!(
            "{} IS {}{}",
            show(operand),
            not(*negated),
            value.to_string().to_uppercase()
        ),
        Expr::IsDistinct {
            left,
            right,
            negated,
        } => format!(
            "{} IS {}DISTINCT FROM {}",
            show(left),
            not(*negated),
            show(right)
        ),
        Expr::InList {
            operand,
            list,
            negated,
        } => format!(
            "{} {}IN ({})",
            show(operand),
            not(*negated),
            join(list, ", ")
        ),
        Expr::Like {
            operand,
            pattern,
            escape,
            ignore_case,
            negated,
        } => {
            let word = if *ignore_case { "ILIKE" } else { "LIKE" };
            let escape = escape.map_or(String::new(), |escape| format!(" ESCAPE '{escape}'"));
            format!(
                "{} {}{word} {}{escape}",
                show(operand),
                not(*negated),
                show(pattern)
            )
        }
        Expr::Case {
            branches,
            otherwise,
        } => {
            let branches: String = branches
                .iter()
                .map(|(condition, result)| {
                    format!(
                        " WHEN {} THEN {}",
                        expr_text(condition, columns),
                        expr_text(result, columns)
                    )
                })
                .collect();
            format!("CASE{branches} ELSE {} END", expr_text(otherwise, columns))
        }
        Expr::Cast {
            operand,
            target,
            lenient,
        } => cast_text(operand, *target, *lenient, columns),
        Expr::Call { function, args } => {
            let args: Vec<String> = args.iter().map(|arg| expr_text(arg, columns)).collect();
            format!("{}({})", function.signature().name, args.join(", "))
        }
    }
}

fn cast_text(operand: &Expr, target: DataType, lenient: bool, columns: &Columns) -> String {
    let word = if lenient { "TRY_CAST" } else { "CAST" };
    format!("{word}({} AS {target})", expr_text(operand, columns))
}

fn operand_text(expr: &Expr, columns: &Columns) -> String {
    let text = expr_text(expr, columns);
    match expr {
        Expr::Column(_)
        | Expr::Literal(_)
        | Expr::Case { .. }
        | Expr::Cast { .. }
        | Expr::Call { .. } => text,
        _ => format!("({text})"),
    }
}
