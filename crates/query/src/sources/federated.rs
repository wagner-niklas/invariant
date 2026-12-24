//! Joins within one source are done by that source (`datafusion-federation`), so that its rows do
//! not have to come here first. Everything about one table stays with the source's own adapter,
//! which knows what that source may be asked.
//!
//! A plan is only handed over whole, and only when the source is sure to answer it as this engine
//! would, and when nothing somebody wrote into the question can turn into part of the statement.
//! The statement carries its values in its text, and the writer of that text leaves a quote that
//! already looks escaped as it is. So a value or a name with a quote or a backslash in it stays
//! here.
//!
//! Handed over are: inner and left joins on equal columns, filters, grouping and plain aggregates. Text is
//! compared for equality only, because sources order it in their own ways.

use async_trait::async_trait;
use datafusion::arrow::datatypes::{DataType, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::tree_node::{Transformed, TreeNode, TreeNodeRecursion};
use datafusion::common::{DataFusionError, JoinType, Result, ScalarValue, TableReference};
use datafusion::datasource::TableProvider;
use datafusion::logical_expr::{Expr, ExprSchemable, LogicalPlan, Operator};
use datafusion::optimizer::{ApplyOrder, OptimizerConfig, OptimizerRule};
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_plan::SendableRecordBatchStream;
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::sql::unparser::dialect::Dialect;
use datafusion_federation::sql::{SQLExecutor, SQLFederationProvider, SQLTableSource};
use datafusion_federation::{FederatedTableProviderAdaptor, FederationOptimizerRule, FederationProvider, get_table_source};
use futures::stream::BoxStream;
use std::sync::Arc;

/// A source that can run a join.
pub(crate) trait Runs: Send + Sync + 'static {
    fn source(&self) -> &str;
    /// The same for tables that one statement may name together.
    fn context(&self) -> String;
    fn dialect(&self) -> Arc<dyn Dialect>;
    /// The rows of a statement, in this shape, noted in the log of the query.
    fn read(self: Arc<Self>, query: String, schema: SchemaRef) -> BoxStream<'static, Result<RecordBatch>>;
}

struct Executor(Arc<dyn Runs>);

#[async_trait]
impl SQLExecutor for Executor {
    fn name(&self) -> &str {
        self.0.source()
    }
    fn compute_context(&self) -> Option<String> {
        Some(self.0.context())
    }
    fn dialect(&self) -> Arc<dyn Dialect> {
        self.0.dialect()
    }
    fn execute(&self, query: &str, schema: SchemaRef, _filters: &[Arc<dyn PhysicalExpr>]) -> Result<SendableRecordBatchStream> {
        let rows = self.0.clone().read(query.to_string(), schema.clone());
        Ok(Box::pin(RecordBatchStreamAdapter::new(schema, rows)))
    }
    async fn table_names(&self) -> Result<Vec<String>> {
        Err(DataFusionError::NotImplemented("tables are known from discovery".into()))
    }
    async fn get_table_schema(&self, _table: &str) -> Result<SchemaRef> {
        Err(DataFusionError::NotImplemented("tables are known from discovery".into()))
    }
}

/// `alone` reads the table by itself; `name` is how the source calls it.
pub(crate) fn table(source: Arc<dyn Runs>, name: TableReference, alone: Arc<dyn TableProvider>) -> Arc<dyn TableProvider> {
    let provider = Arc::new(SQLFederationProvider::new(Arc::new(Executor(source))));
    let remote = Arc::new(SQLTableSource::new_with_schema(provider, name.into(), alone.schema()));
    Arc::new(FederatedTableProviderAdaptor::new_with_provider(remote, alone))
}

/// The adapter of a table, whether or not it may also be part of a join.
pub(crate) fn alone(table: &Arc<dyn TableProvider>) -> &Arc<dyn TableProvider> {
    table.downcast_ref::<FederatedTableProviderAdaptor>().and_then(|a| a.table_provider.as_ref()).unwrap_or(table)
}

/// The rules of the engine with the one that hands joins to their source: after the join keys are
/// found, and before filters and columns are moved into the scans.
pub(crate) fn rules(mut others: Vec<Arc<dyn OptimizerRule + Send + Sync>>) -> Vec<Arc<dyn OptimizerRule + Send + Sync>> {
    let at = others.iter().position(|r| r.name() == "push_down_limit").unwrap_or(0);
    others.insert(at, Arc::new(JoinsAtTheSource(FederationOptimizerRule::new())));
    others
}

#[derive(Debug)]
struct JoinsAtTheSource(FederationOptimizerRule);

impl OptimizerRule for JoinsAtTheSource {
    fn name(&self) -> &str {
        "joins_at_the_source"
    }
    fn apply_order(&self) -> Option<ApplyOrder> {
        None
    }
    fn supports_rewrite(&self) -> bool {
        true
    }
    fn rewrite(&self, plan: LogicalPlan, config: &dyn OptimizerConfig) -> Result<Transformed<LogicalPlan>> {
        // What cannot be looked into stays here.
        if whole_for_one_source(&plan).unwrap_or(false) { self.0.rewrite(plan, config) } else { Ok(Transformed::no(plan)) }
    }
}

/// Whether all of a plan is a join of tables of one source that means the same there.
fn whole_for_one_source(plan: &LogicalPlan) -> Result<bool> {
    let mut joins = 0;
    let mut one: Option<(String, Option<String>)> = None;
    let mut fits = true;
    plan.apply_with_subqueries(|node| {
        match node {
            LogicalPlan::TableScan(scan) => {
                let provider = get_table_source(&scan.source)?.map(|s| s.federation_provider()).map(|p: Arc<dyn FederationProvider>| (p.name().to_string(), p.compute_context()));
                fits &= provider.is_some() && scan.filters.is_empty() && one.as_ref().is_none_or(|o| Some(o) == provider.as_ref());
                one = one.take().or(provider);
            }
            LogicalPlan::Join(join) => {
                joins += 1;
                fits &= matches!(join.join_type, JoinType::Inner | JoinType::Left) && !join.on.is_empty() && join.on.iter().all(|(l, r)| matches!((l, r), (Expr::Column(_), Expr::Column(_))));
                for (l, r) in &join.on {
                    fits &= l.get_type(join.left.schema())? == r.get_type(join.right.schema())?;
                }
            }
            LogicalPlan::Projection(_) | LogicalPlan::Filter(_) | LogicalPlan::SubqueryAlias(_) | LogicalPlan::Aggregate(_) | LogicalPlan::Limit(_) => {}
            // Ordering numbers is the same everywhere; ordering text is not.
            LogicalPlan::Sort(sort) => {
                for s in &sort.expr {
                    fits &= !is_text(&s.expr.get_type(sort.input.schema())?) && !s.expr.get_type(sort.input.schema())?.is_floating();
                }
            }
            _ => fits = false,
        }
        fits &= node.schema().iter().all(|(table, field)| plain_name(field.name()) && table.is_none_or(|t| plain_name(t.table())));
        let schema = node.inputs().first().map_or_else(|| node.schema().clone(), |i| i.schema().clone());
        let both = match node {
            LogicalPlan::Join(j) => Arc::new(j.left.schema().join(j.right.schema())?),
            _ => schema,
        };
        for expr in node.expressions() {
            expr.apply(|e| {
                fits &= match e {
                    Expr::Literal(value, _) => plain_value(value),
                    Expr::Alias(a) => plain_name(&a.name),
                    Expr::Column(_) | Expr::Not(_) | Expr::IsNull(_) | Expr::IsNotNull(_) => true,
                    // Only to a wider number: rounding and reading text differ between sources.
                    Expr::Cast(c) => c.expr.get_type(&both)?.is_integer() && (c.field.data_type().is_floating() || *c.field.data_type() == DataType::Int64),
                    Expr::BinaryExpr(b) => match b.op {
                        Operator::And | Operator::Or => true,
                        Operator::Eq | Operator::NotEq => b.left.get_type(&both)? == b.right.get_type(&both)?,
                        Operator::Lt | Operator::LtEq | Operator::Gt | Operator::GtEq => !is_text(&b.left.get_type(&both)?) && b.left.get_type(&both)? == b.right.get_type(&both)?,
                        _ => false,
                    },
                    Expr::AggregateFunction(a) => {
                        let p = &a.params;
                        let plain = p.filter.is_none() && p.order_by.is_empty() && p.null_treatment.is_none();
                        let first = p.args.first().map(|x| x.get_type(&both)).transpose()?;
                        plain
                            && match a.func.name() {
                                "count" => true,
                                "sum" | "avg" => !p.distinct && first.is_some_and(|t| t.is_numeric()),
                                "min" | "max" => first.is_some_and(|t| !is_text(&t)),
                                _ => false,
                            }
                    }
                    _ => false,
                };
                Ok(TreeNodeRecursion::Continue)
            })?;
        }
        Ok(if fits { TreeNodeRecursion::Continue } else { TreeNodeRecursion::Stop })
    })?;
    Ok(fits && joins > 0)
}

fn plain_name(name: &str) -> bool {
    !name.contains(['"', '\\', '\0'])
}

/// Values whose written form cannot be anything else. Dates and times stay here as well, since
/// each source reads them in its own way.
fn plain_value(value: &ScalarValue) -> bool {
    use ScalarValue::*;
    match value {
        Null | Boolean(_) | Int8(_) | Int16(_) | Int32(_) | Int64(_) | UInt8(_) | UInt16(_) | UInt32(_) | UInt64(_) => true,
        Float64(x) => x.is_none_or(f64::is_finite),
        Utf8(s) | Utf8View(s) | LargeUtf8(s) => s.as_ref().is_none_or(|s| !s.contains(['\'', '\\', '\0'])),
        _ => false,
    }
}

fn is_text(t: &DataType) -> bool {
    matches!(t, DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8)
}
