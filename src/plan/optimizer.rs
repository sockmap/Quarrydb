use super::{ColumnId, Plan, ScanColumn};
use crate::ast::{BinaryOp, JoinKind};
use crate::expr::Expr;
use crate::value::Value;
use std::collections::{HashMap, HashSet};

const MAX_INLINED_NODES: usize = 256;

pub fn optimize(plan: Plan) -> Plan {
    let plan = fold_plan(plan);
    let plan = push_filters(plan, Vec::new());
    let required = plan.output_set();
    let plan = prune(plan, &required);
    finish_joins(limit_sorts(plan))
}

fn map_children(plan: Plan, transform: &mut impl FnMut(Plan) -> Plan) -> Plan {
    let mut apply = |input: Box<Plan>| Box::new(transform(*input));
    match plan {
        Plan::OneRow | Plan::Scan { .. } => plan,
        Plan::Filter { input, predicates } => Plan::Filter {
            input: apply(input),
            predicates,
        },
        Plan::Project { input, exprs } => Plan::Project {
            input: apply(input),
            exprs,
        },
        Plan::Join {
            kind,
            left,
            right,
            keys,
            residual,
            build_left,
        } => Plan::Join {
            kind,
            left: apply(left),
            right: apply(right),
            keys,
            residual,
            build_left,
        },
        Plan::Aggregate {
            input,
            groups,
            calls,
        } => Plan::Aggregate {
            input: apply(input),
            groups,
            calls,
        },
        Plan::Distinct { input } => Plan::Distinct {
            input: apply(input),
        },
        Plan::Sort { input, keys, top } => Plan::Sort {
            input: apply(input),
            keys,
            top,
        },
        Plan::Limit {
            input,
            limit,
            offset,
        } => Plan::Limit {
            input: apply(input),
            limit,
            offset,
        },
    }
}

fn fold_plan(plan: Plan) -> Plan {
    let mut plan = map_children(plan, &mut fold_plan);
    match &mut plan {
        Plan::Filter { predicates, .. } => fold_predicates(predicates),
        Plan::Join { residual, .. } => fold_predicates(residual),
        Plan::Project { exprs, .. } | Plan::Aggregate { groups: exprs, .. } => {
            exprs.iter_mut().for_each(|(_, expr)| fold(expr));
        }
        _ => {}
    }
    if let Plan::Aggregate { calls, .. } = &mut plan {
        calls
            .iter_mut()
            .filter_map(|(_, call)| call.argument.as_mut())
            .for_each(fold);
    }
    plan
}

fn fold_predicates(predicates: &mut Vec<Expr>) {
    predicates.iter_mut().for_each(fold);
    predicates.retain(|predicate| *predicate != Expr::Literal(Value::Bool(true)));
}

fn fold(expr: &mut Expr) {
    if matches!(expr, Expr::Column(_) | Expr::Literal(_)) {
        return;
    }
    let mut constant = true;
    for child in expr.children_mut() {
        fold(child);
        constant &= matches!(child, Expr::Literal(_));
    }
    if constant && let Ok(value) = expr.eval(&[]) {
        *expr = Expr::Literal(value);
    }
}

fn filtered(input: Plan, predicates: Vec<Expr>) -> Plan {
    if predicates.is_empty() {
        return input;
    }
    Plan::Filter {
        input: Box::new(input),
        predicates,
    }
}

fn push_filters(plan: Plan, mut predicates: Vec<Expr>) -> Plan {
    match plan {
        Plan::Filter {
            input,
            predicates: mut inner,
        } => {
            inner.append(&mut predicates);
            push_filters(*input, inner)
        }
        Plan::Scan {
            table,
            alias,
            output,
            filter_only,
            mut filters,
        } => {
            filters.append(&mut predicates);
            Plan::Scan {
                table,
                alias,
                output,
                filter_only,
                filters,
            }
        }
        Plan::Project { input, exprs } => push_through_project(*input, exprs, predicates),
        Plan::Aggregate {
            input,
            groups,
            calls,
        } => {
            let (below, above) = push_below_groups(&groups, predicates);
            let aggregate = Plan::Aggregate {
                input: Box::new(push_filters(*input, below)),
                groups,
                calls,
            };
            filtered(aggregate, above)
        }
        Plan::Distinct { input } => Plan::Distinct {
            input: Box::new(push_filters(*input, predicates)),
        },
        Plan::Sort { input, keys, top } => Plan::Sort {
            input: Box::new(push_filters(*input, predicates)),
            keys,
            top,
        },
        Plan::Join {
            kind,
            left,
            right,
            residual,
            ..
        } => push_into_join(kind, *left, *right, residual, predicates),
        Plan::Limit { .. } | Plan::OneRow => {
            let plan = map_children(plan, &mut |input| push_filters(input, Vec::new()));
            filtered(plan, predicates)
        }
    }
}

fn definitions(exprs: &[(ColumnId, Expr)]) -> HashMap<ColumnId, Expr> {
    exprs.iter().cloned().collect()
}

fn inline(predicate: &Expr, defined: &HashMap<ColumnId, Expr>) -> Option<Expr> {
    let mut size = predicate.size();
    predicate.visit_columns(&mut |id| {
        size = size.saturating_add(defined.get(&id).map_or(0, Expr::size));
    });
    if size > MAX_INLINED_NODES {
        return None;
    }
    let mut inlined = predicate.clone();
    inlined.replace_columns(&|id| defined.get(&id).cloned());
    Some(inlined)
}

fn push_through_project(input: Plan, exprs: Vec<(ColumnId, Expr)>, predicates: Vec<Expr>) -> Plan {
    let defined = definitions(&exprs);
    let mut below = Vec::new();
    let mut above = Vec::new();
    for predicate in predicates {
        match inline(&predicate, &defined) {
            Some(inlined) if above.is_empty() || !inlined.can_fail() => below.push(inlined),
            _ => above.push(predicate),
        }
    }
    let project = Plan::Project {
        input: Box::new(push_filters(input, below)),
        exprs,
    };
    filtered(project, above)
}

fn push_below_groups(groups: &[(ColumnId, Expr)], predicates: Vec<Expr>) -> (Vec<Expr>, Vec<Expr>) {
    if groups.is_empty() {
        return (Vec::new(), predicates);
    }
    let defined = definitions(groups);
    let mut below = Vec::new();
    let mut above = Vec::new();
    for predicate in predicates {
        let grouped = predicate.refers_only_to(|id| defined.contains_key(&id));
        match inline(&predicate, &defined) {
            Some(inlined) if grouped && !inlined.can_fail() => below.push(inlined),
            _ => above.push(predicate),
        }
    }
    (below, above)
}

fn push_into_join(
    kind: JoinKind,
    left: Plan,
    right: Plan,
    conditions: Vec<Expr>,
    predicates: Vec<Expr>,
) -> Plan {
    let (left_ids, right_ids) = (left.output_set(), right.output_set());
    let kind = strengthen(kind, &predicates, &left_ids, &right_ids);
    let mut into_left = Vec::new();
    let mut into_right = Vec::new();
    let mut residual = Vec::new();
    let mut above = Vec::new();

    let left_filters_rows = matches!(kind, JoinKind::Inner | JoinKind::Right);
    let right_filters_rows = matches!(kind, JoinKind::Inner | JoinKind::Left);
    for condition in conditions {
        match side(&condition, &left_ids, &right_ids) {
            Some(Side::Left) if left_filters_rows => into_left.push(condition),
            Some(Side::Right) if right_filters_rows => into_right.push(condition),
            _ => residual.push(condition),
        }
    }

    let left_preserved = matches!(kind, JoinKind::Inner | JoinKind::Left);
    let right_preserved = matches!(kind, JoinKind::Inner | JoinKind::Right);
    for predicate in predicates {
        match side(&predicate, &left_ids, &right_ids) {
            Some(Side::Left) if left_preserved => into_left.push(predicate),
            Some(Side::Right) if right_preserved => into_right.push(predicate),
            _ if kind == JoinKind::Inner && !predicate.can_fail() => residual.push(predicate),
            _ => above.push(predicate),
        }
    }

    let join = Plan::Join {
        kind,
        left: Box::new(push_filters(left, into_left)),
        right: Box::new(push_filters(right, into_right)),
        keys: Vec::new(),
        residual,
        build_left: false,
    };
    filtered(join, above)
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    Right,
}

fn side(predicate: &Expr, left: &HashSet<ColumnId>, right: &HashSet<ColumnId>) -> Option<Side> {
    let mut any = false;
    predicate.visit_columns(&mut |_| any = true);
    if !any || predicate.can_fail() {
        None
    } else if predicate.refers_only_to(|id| left.contains(&id)) {
        Some(Side::Left)
    } else if predicate.refers_only_to(|id| right.contains(&id)) {
        Some(Side::Right)
    } else {
        None
    }
}

fn strengthen(
    kind: JoinKind,
    predicates: &[Expr],
    left: &HashSet<ColumnId>,
    right: &HashSet<ColumnId>,
) -> JoinKind {
    let rejects_missing = |ids: &HashSet<ColumnId>, wanted: Side| {
        predicates.iter().any(|predicate| {
            side(predicate, left, right) == Some(wanted) && rejects_nulls(predicate, ids)
        })
    };
    let left_required = rejects_missing(left, Side::Left);
    let right_required = rejects_missing(right, Side::Right);
    match kind {
        JoinKind::Left if right_required => JoinKind::Inner,
        JoinKind::Right if left_required => JoinKind::Inner,
        JoinKind::Full => match (left_required, right_required) {
            (true, true) => JoinKind::Inner,
            (true, false) => JoinKind::Left,
            (false, true) => JoinKind::Right,
            (false, false) => JoinKind::Full,
        },
        other => other,
    }
}

fn rejects_nulls(predicate: &Expr, ids: &HashSet<ColumnId>) -> bool {
    let mut missing = predicate.clone();
    missing.replace_columns(&|id| ids.contains(&id).then_some(Expr::Literal(Value::Null)));
    matches!(missing.is_true(&[]), Ok(false))
}

fn require(expr: &Expr, required: &mut HashSet<ColumnId>) {
    expr.visit_columns(&mut |id| {
        required.insert(id);
    });
}

fn prune(plan: Plan, required: &HashSet<ColumnId>) -> Plan {
    let mut needed = required.clone();
    match plan {
        Plan::OneRow => Plan::OneRow,
        Plan::Scan {
            table,
            alias,
            output,
            filters,
            ..
        } => {
            let mut filtered = HashSet::new();
            filters
                .iter()
                .for_each(|filter| require(filter, &mut filtered));
            let (output, unused): (Vec<ScanColumn>, Vec<ScanColumn>) = output
                .into_iter()
                .partition(|column| required.contains(&column.id));
            let filter_only = unused
                .into_iter()
                .filter(|column| filtered.contains(&column.id))
                .collect();
            Plan::Scan {
                table,
                alias,
                output,
                filter_only,
                filters,
            }
        }
        Plan::Filter { input, predicates } => {
            predicates
                .iter()
                .for_each(|predicate| require(predicate, &mut needed));
            Plan::Filter {
                input: Box::new(prune(*input, &needed)),
                predicates,
            }
        }
        Plan::Project { input, exprs } => {
            let exprs: Vec<_> = exprs
                .into_iter()
                .filter(|(id, _)| required.contains(id))
                .collect();
            let mut needed = HashSet::new();
            exprs
                .iter()
                .for_each(|(_, expr)| require(expr, &mut needed));
            Plan::Project {
                input: Box::new(prune(*input, &needed)),
                exprs,
            }
        }
        Plan::Join {
            kind,
            left,
            right,
            residual,
            ..
        } => {
            residual
                .iter()
                .for_each(|condition| require(condition, &mut needed));
            Plan::Join {
                kind,
                left: Box::new(prune(*left, &needed)),
                right: Box::new(prune(*right, &needed)),
                keys: Vec::new(),
                residual,
                build_left: false,
            }
        }
        Plan::Aggregate {
            input,
            groups,
            calls,
        } => {
            let calls: Vec<_> = calls
                .into_iter()
                .filter(|(id, _)| required.contains(id))
                .collect();
            let mut needed = HashSet::new();
            groups
                .iter()
                .for_each(|(_, expr)| require(expr, &mut needed));
            calls
                .iter()
                .filter_map(|(_, call)| call.argument.as_ref())
                .for_each(|argument| require(argument, &mut needed));
            Plan::Aggregate {
                input: Box::new(prune(*input, &needed)),
                groups,
                calls,
            }
        }
        Plan::Distinct { input } => {
            let all = input.output_set();
            Plan::Distinct {
                input: Box::new(prune(*input, &all)),
            }
        }
        Plan::Sort { input, keys, top } => {
            needed.extend(keys.iter().map(|key| key.column));
            Plan::Sort {
                input: Box::new(prune(*input, &needed)),
                keys,
                top,
            }
        }
        Plan::Limit {
            input,
            limit,
            offset,
        } => Plan::Limit {
            input: Box::new(prune(*input, required)),
            limit,
            offset,
        },
    }
}

fn limit_sorts(plan: Plan) -> Plan {
    let mut plan = map_children(plan, &mut limit_sorts);
    if let Plan::Limit {
        input,
        limit: Some(limit),
        offset,
    } = &mut plan
        && let Plan::Sort { top, .. } = input.as_mut()
    {
        *top = Some(limit.saturating_add(*offset));
    }
    plan
}

fn finish_joins(plan: Plan) -> Plan {
    let mut plan = map_children(plan, &mut finish_joins);
    if let Plan::Join {
        left,
        right,
        keys,
        residual,
        build_left,
        ..
    } = &mut plan
    {
        let (left_ids, right_ids) = (left.output_set(), right.output_set());
        *build_left = left.estimated_rows() < right.estimated_rows();
        let mut remaining = Vec::new();
        for (index, condition) in std::mem::take(residual).into_iter().enumerate() {
            match equality(condition, &left_ids, &right_ids, index == 0) {
                Ok(key) => keys.push(key),
                Err(condition) => remaining.push(condition),
            }
        }
        *residual = remaining;
    }
    plan
}

fn equality(
    condition: Expr,
    left: &HashSet<ColumnId>,
    right: &HashSet<ColumnId>,
    leading: bool,
) -> Result<(Expr, Expr), Expr> {
    let Expr::Binary {
        op: BinaryOp::Equal,
        left: first,
        right: second,
    } = &condition
    else {
        return Err(condition);
    };
    if condition.can_fail() && !leading {
        return Err(condition);
    }
    let depends_on = |expr: &Expr, ids: &HashSet<ColumnId>| {
        let mut any = false;
        expr.visit_columns(&mut |_| any = true);
        any && expr.refers_only_to(|id| ids.contains(&id))
    };
    if depends_on(first, left) && depends_on(second, right) {
        Ok((first.as_ref().clone(), second.as_ref().clone()))
    } else if depends_on(first, right) && depends_on(second, left) {
        Ok((second.as_ref().clone(), first.as_ref().clone()))
    } else {
        Err(condition)
    }
}
