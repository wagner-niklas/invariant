//! Metric views of a source, such as Unity Catalog's, in a query.
//!
//! A metric view has columns to group and filter by, and measures. A measure is a calculation:
//! only the source can work it out, for the groups and conditions of the query. So
//! `SELECT region, MEASURE(revenue) FROM view WHERE ... GROUP BY region` is sent as a whole and
//! its result is used like a table. Everything around it (HAVING, ORDER BY, joins of the
//! result, other sources) works as usual.

use crate::sources::databricks::{DatabricksTable, Measured};
use anyhow::{Result, anyhow, bail};
use datafusion::arrow::datatypes::DataType;
use datafusion::common::tree_node::Transformed;
use datafusion::common::{Column, DataFusionError};
use datafusion::datasource::{TableProvider, provider_as_source, source_as_provider};
use datafusion::logical_expr::expr::AggregateFunction;
use datafusion::logical_expr::function::AccumulatorArgs;
use datafusion::logical_expr::simplify::SimplifyContext;
use datafusion::logical_expr::{Accumulator, Aggregate, AggregateUDF, AggregateUDFImpl, Expr, LogicalPlan, LogicalPlanBuilder, Signature, TableScan, Volatility};
use datafusion::optimizer::simplify_expressions::ExprSimplifier;
use datafusion::sql::sqlparser::ast::{Expr as SqlExpr, GroupByExpr, Query, SelectItem, SetExpr, Statement, Value, VisitMut, VisitorMut, visit_expressions};
use invariant_semantic::model::MEASURE;
use std::ops::ControlFlow;
use std::sync::Arc;

/// `MEASURE(column)`. It is never calculated here: [`resolve`] hands it to the source.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Measure(Signature);

pub fn function() -> AggregateUDF {
    AggregateUDF::from(Measure(Signature::any(1, Volatility::Stable)))
}

const USAGE: &str = "MEASURE reads a metric view directly: SELECT column, MEASURE(measure) FROM metric_view WHERE ... GROUP BY column. To join its result, put that query into a subquery or a view";

impl AggregateUDFImpl for Measure {
    fn name(&self) -> &str {
        "measure"
    }
    fn signature(&self) -> &Signature {
        &self.0
    }
    fn return_type(&self, args: &[DataType]) -> datafusion::error::Result<DataType> {
        Ok(args[0].clone())
    }
    fn accumulator(&self, _: AccumulatorArgs) -> datafusion::error::Result<Box<dyn Accumulator>> {
        Err(DataFusionError::Plan(USAGE.into()))
    }
}

/// `GROUP BY ALL`, as the documentation of metric views writes it: every selected column that
/// is not calculated over the group. `aggregate` says which functions are.
pub fn group_all(statement: &mut Statement, aggregate: &dyn Fn(&str) -> bool) -> Result<()> {
    struct All<'f>(&'f dyn Fn(&str) -> bool);
    impl VisitorMut for All<'_> {
        type Break = anyhow::Error;
        fn pre_visit_query(&mut self, q: &mut Query) -> ControlFlow<anyhow::Error> {
            let SetExpr::Select(s) = q.body.as_mut() else { return ControlFlow::Continue(()) };
            if !matches!(&s.group_by, GroupByExpr::All(m) if m.is_empty()) {
                return ControlFlow::Continue(());
            }
            let mut by = vec![];
            for (i, item) in s.projection.iter().enumerate() {
                let (SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }) = item else {
                    return ControlFlow::Break(anyhow!("GROUP BY ALL needs the columns written out instead of *"));
                };
                let calculated = visit_expressions(e, |x| match x {
                    SqlExpr::Function(f) if f.over.is_none() && (self.0)(&f.name.to_string().to_lowercase()) => ControlFlow::Break(()),
                    _ => ControlFlow::Continue(()),
                });
                if calculated.is_continue() {
                    by.push(SqlExpr::value(Value::Number((i + 1).to_string(), false)));
                }
            }
            s.group_by = GroupByExpr::Expressions(by, vec![]);
            ControlFlow::Continue(())
        }
    }
    match statement.visit(&mut All(aggregate)) {
        ControlFlow::Break(e) => Err(e),
        ControlFlow::Continue(()) => Ok(()),
    }
}

fn metric_view(scan: &TableScan) -> Option<DatabricksTable> {
    let provider = source_as_provider(&scan.source).ok()?;
    let provider = provider.downcast_ref::<crate::hybrid::SelectedColumns>().map(|s| s.inner.clone()).unwrap_or(provider);
    let provider = crate::sources::federated::alone(&provider).clone();
    provider.downcast_ref::<DatabricksTable>().filter(|t| t.metric_view).cloned()
}

/// The table a plan reads row by row, with the conditions on the way.
fn base(plan: &LogicalPlan) -> Option<(&TableScan, Vec<Expr>)> {
    match plan {
        LogicalPlan::TableScan(t) => Some((t, vec![])),
        LogicalPlan::SubqueryAlias(a) => base(&a.input),
        LogicalPlan::Filter(f) => base(&f.input).map(|(t, mut all)| {
            all.push(f.predicate.clone());
            (t, all)
        }),
        _ => None,
    }
}

fn bare(e: &Expr) -> &Expr {
    match e {
        Expr::Alias(a) => bare(&a.expr),
        e => e,
    }
}

fn function_of(e: &Expr) -> Option<&AggregateFunction> {
    match bare(e) {
        Expr::AggregateFunction(f) => Some(f),
        _ => None,
    }
}

/// Hands every `MEASURE(...)` to its metric view and refuses what a metric view cannot answer.
pub fn resolve(plan: LogicalPlan) -> Result<LogicalPlan> {
    let plan = plan.transform_up_with_subqueries(|p| {
        let p = p.recompute_schema()?;
        step(p).map_err(|e| DataFusionError::Plan(format!("{e:#}")))
    });
    Ok(plan
        .map_err(|e| match e {
            DataFusionError::Plan(m) => anyhow!("{m}"),
            e => anyhow!(e),
        })?
        .data)
}

fn step(plan: LogicalPlan) -> Result<Transformed<LogicalPlan>> {
    if let LogicalPlan::Aggregate(a) = &plan {
        if a.aggr_expr.iter().any(|e| function_of(e).is_some_and(|f| f.func.name() == "measure")) {
            return Ok(Transformed::yes(measured(a)?));
        }
        let view = base(&a.input).and_then(|(t, _)| metric_view(t).map(|_| t.table_name.to_string()));
        if let (Some(view), Some(f)) = (view, a.aggr_expr.iter().filter_map(function_of).find(|f| !f.params.distinct && !["min", "max"].contains(&f.func.name()))) {
            bail!("{view} is a metric view and has no rows for {}: use one of its measures, such as MEASURE(name)", f.func.name().to_uppercase());
        }
    }
    let inputs = plan.inputs();
    for e in plan.expressions() {
        for c in e.column_refs() {
            let measure = inputs.iter().any(|i| i.schema().index_of_column(c).is_ok_and(|n| i.schema().field(n).metadata().contains_key(MEASURE)));
            if measure {
                if matches!(plan, LogicalPlan::Filter(_)) {
                    return Err(in_where(c));
                }
                let all = matches!(&plan, LogicalPlan::Projection(p) if p.expr.len() > 1);
                bail!(
                    "{} is a measure: it has a value for a group of rows, not for one row. Write MEASURE({}) and name the columns to group by{}",
                    c.name,
                    quoted(&c.name),
                    if all { " instead of *" } else { "" }
                );
            }
        }
    }
    Ok(Transformed::no(plan))
}

fn in_where(c: &Column) -> anyhow::Error {
    anyhow!("{} is a measure: filter it with HAVING MEASURE({}) instead of WHERE", c.name, quoted(&c.name))
}

fn quoted(name: &str) -> String {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain { name.to_string() } else { format!("\"{}\"", name.replace('"', "\"\"")) }
}

/// Replaces one aggregation over a metric view by the source's own answer to it.
fn measured(a: &Aggregate) -> Result<LogicalPlan> {
    let (scan, wheres) = base(&a.input).ok_or_else(|| anyhow!("{USAGE}"))?;
    let table = metric_view(scan).ok_or_else(|| anyhow!("{} is not a metric view, so it has no measures: use SUM, COUNT, AVG and so on", scan.table_name))?;
    let schema = a.input.schema();
    let is_measure = |c: &Column| schema.index_of_column(c).is_ok_and(|i| schema.field(i).metadata().contains_key(MEASURE));
    // Without a description of the view, only the source can tell.
    let described = table.schema().fields().iter().any(|f| f.metadata().contains_key(MEASURE));

    // Literals get the type of the column they are compared with, as in any other query.
    let simplifier = ExprSimplifier::new(SimplifyContext::builder().with_schema(schema.clone()).build());
    let condition = |e: &Expr| -> Result<Expr> {
        if let Some(c) = e.column_refs().into_iter().find(|c| is_measure(c)) {
            return Err(in_where(c));
        }
        Ok(simplifier.simplify(simplifier.coerce(e.clone(), schema)?)?)
    };
    let wheres = wheres.iter().map(condition).collect::<Result<Vec<_>>>()?;

    let mut groups: Vec<Column> = vec![];
    for g in &a.group_expr {
        match bare(g) {
            Expr::Column(c) if is_measure(c) => bail!("{} is a measure: it cannot be in GROUP BY", c.name),
            Expr::Column(c) => groups.push(c.clone()),
            e => bail!("a measure is calculated for the metric view's own columns, so {e} cannot be in GROUP BY: use one of its columns"),
        }
    }
    let mut measures = vec![];
    for e in &a.aggr_expr {
        let f = function_of(e).ok_or_else(|| anyhow!("{USAGE}"))?;
        if f.func.name() != "measure" {
            bail!("{} cannot stand next to MEASURE: a metric view has no rows of its own", f.func.name().to_uppercase());
        }
        let Some(Expr::Column(c)) = f.params.args.first().map(bare) else { bail!("write MEASURE(name) with the name of one measure") };
        if described && !is_measure(c) {
            bail!("{} is not a measure of {}: use it in GROUP BY or WHERE", c.name, scan.table_name);
        }
        measures.push((c.name.clone(), f.params.filter.as_deref().map(condition).transpose()?));
    }
    let answer = Measured::new(table, groups.iter().map(|c| c.name.clone()).collect(), measures, wheres)?;
    // The result keeps the names the rest of the query knows.
    let mut columns: Vec<Expr> = groups.iter().map(|c| Expr::Column(Column::new(Some(scan.table_name.clone()), &c.name)).alias_qualified(c.relation.clone(), &c.name)).collect();
    for i in 0..a.aggr_expr.len() {
        let name = a.schema.field(groups.len() + i).name().clone();
        columns.push(Expr::Column(Column::new(Some(scan.table_name.clone()), format!("measure_{i}"))).alias(name));
    }
    let provider: Arc<dyn TableProvider> = Arc::new(answer);
    Ok(LogicalPlanBuilder::scan(scan.table_name.clone(), provider_as_source(provider), None)?.project(columns)?.build()?)
}
