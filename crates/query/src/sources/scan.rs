//! What DataFusion asks of every scan of a remote source, in one place. An adapter only says how
//! a statement is sent and how its answer is read ([`Remote`]).

use super::SourceCall;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use async_trait::async_trait;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::config::ConfigOptions;
use datafusion::common::stats::Precision;
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::common::{Result, Statistics};
use datafusion::datasource::TableType;
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::Expr;
use datafusion::physical_expr::expressions::Column;
use datafusion::physical_expr::expressions::DynamicFilterPhysicalExpr;
use datafusion::physical_expr::utils::collect_columns;
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::filter_pushdown::{ChildPushdownResult, FilterPushdownPhase, FilterPushdownPropagation, PushedDown};
use datafusion::physical_plan::projection::{ProjectionExec, ProjectionExpr};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties};
use futures::Stream;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Where a scan reads, and how its columns are read.
pub trait Remote: Clone + Send + Sync + 'static {
    const NAME: &'static str;
    fn dialect(&self) -> Dialect;
    /// About how many rows there are, if the planner should know.
    fn estimate(&self) -> Option<usize> {
        None
    }
    /// The same with only these columns.
    fn pick(&self, columns: &[usize]) -> Self;
    fn read(scan: Scan<Self>) -> impl Stream<Item = Result<RecordBatch>> + Send + 'static;
}

/// The conditions of a statement.
#[derive(Clone, Debug, Default)]
pub struct Conditions {
    pub wheres: Vec<String>,
    pub params: Vec<SqlParam>,
    /// As the query said them.
    pub pushed: Vec<String>,
}

#[derive(Clone)]
pub struct Scan<R> {
    pub source: R,
    pub schema: SchemaRef,
    /// As they are written after SELECT; none when only the number of rows matters.
    columns: Vec<String>,
    from: String,
    pub given: Conditions,
    pub groups: Vec<String>,
    /// Each row is a group and no row of the table: a condition on it cannot move into WHERE.
    pub calculated: bool,
    /// The columns of a group that are columns of the table, by the names they have here.
    pub keys: Vec<(String, String)>,
    pub limit: Option<usize>,
    pub dynamic: Vec<Arc<dyn PhysicalExpr>>,
    props: Arc<PlanProperties>,
}

impl<R: Remote> Scan<R> {
    pub fn new(source: R, schema: SchemaRef, columns: Vec<String>, from: String, given: Conditions, limit: Option<usize>) -> Self {
        let props = Arc::new(PlanProperties::new(EquivalenceProperties::new(schema.clone()), Partitioning::UnknownPartitioning(1), EmissionType::Incremental, Boundedness::Bounded));
        Scan { source, schema, columns, from, given, groups: vec![], calculated: false, keys: vec![], limit, dynamic: vec![], props }
    }

    pub fn grouped(self, groups: Vec<String>, calculated: bool) -> Self {
        Scan { groups, calculated, ..self }
    }

    fn base(&self) -> String {
        format!("SELECT {} FROM {}", if self.columns.is_empty() { "1 AS one".into() } else { self.columns.join(", ") }, self.from)
    }

    /// Without columns only the number of rows matters: a source can count them itself.
    pub fn counted(&self) -> bool {
        self.columns.is_empty() && self.groups.is_empty() && self.dynamic.is_empty()
    }

    /// The build side of a join completes before the probe side is polled.
    pub async fn wait(&self) {
        for d in self.dynamic.iter().filter_map(|d| d.downcast_ref::<DynamicFilterPhysicalExpr>()) {
            let _ = tokio::time::timeout(Duration::from_secs(30), d.wait_complete()).await;
        }
    }

    /// The conditions with the join keys known by now, and the last of these.
    pub fn joined(&self, write: impl FnMut(&Arc<dyn PhysicalExpr>) -> Option<String>) -> (Vec<String>, Option<String>) {
        let keys: Vec<String> = self.dynamic.iter().filter_map(write).filter(|s| s != "TRUE" && s != "1 = 1").collect();
        let last = keys.last().cloned();
        (self.given.wheres.iter().cloned().chain(keys).collect(), last)
    }

    pub fn statement(&self, wheres: &[String], count: bool) -> String {
        let server = self.source.dialect() == Dialect::SqlServer;
        // Its COUNT stops at two billion.
        let mut sql = if count { format!("SELECT {}(*) AS n FROM {}", if server { "COUNT_BIG" } else { "COUNT" }, self.from) } else { self.base() };
        if !wheres.is_empty() {
            sql.push_str(&format!(" WHERE {}", wheres.join(" AND ")));
        }
        if !self.groups.is_empty() {
            sql.push_str(&format!(" GROUP BY {}", self.groups.join(", ")));
        }
        if let Some(l) = self.limit.filter(|_| !count) {
            // SQL Server has no LIMIT.
            if server {
                sql = sql.replacen("SELECT ", &format!("SELECT TOP ({l}) "), 1);
            } else {
                sql.push_str(&format!(" LIMIT {l}"));
            }
        }
        sql
    }

    /// The same, asking for one row more than may come at most: that one says that it is too much.
    pub fn bounded(mut self, log: &super::QueryLog, source: &str) -> Self {
        if let Some(most) = log.most.get(source).filter(|_| !self.counted()) {
            self.limit = Some(self.limit.map_or(most + 1, |l| l.min(most + 1)));
        }
        self
    }

    pub fn call(&self, source: &str, statement: &str, params: &[SqlParam], join_filter: Option<String>) -> SourceCall {
        SourceCall {
            data_version: None,
            account: None,
            read_at: None,
            source: source.into(),
            statement: statement.into(),
            params: params.iter().map(|p| p.display()).collect(),
            rows: 0,
            millis: 0.0,
            pushed_filters: self.given.pushed.clone(),
            join_filter,
        }
    }

    /// The answer when the source counted `n` rows.
    pub fn number(&self, n: usize) -> Result<RecordBatch> {
        only_rows(&self.schema, self.limit.map_or(n, |l| n.min(l)))
    }
}

/// Rows without columns.
pub fn only_rows(schema: &SchemaRef, n: usize) -> Result<RecordBatch> {
    Ok(RecordBatch::try_new_with_options(schema.clone(), vec![], &RecordBatchOptions::new().with_row_count(Some(n)))?)
}

pub fn about(schema: &SchemaRef, rows: Option<usize>) -> Statistics {
    let mut s = Statistics::new_unknown(schema);
    s.num_rows = rows.map_or(s.num_rows, Precision::Inexact);
    s
}

impl<R: Remote> fmt::Debug for Scan<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", R::NAME, self.base())
    }
}

impl<R: Remote> DisplayAs for Scan<R> {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}: {} WHERE [{}] dynamic_filters={}", R::NAME, self.base(), self.given.wheres.join(" AND "), self.dynamic.len())
    }
}

impl<R: Remote> ExecutionPlan for Scan<R> {
    fn name(&self) -> &str {
        R::NAME
    }
    fn properties(&self) -> &Arc<PlanProperties> {
        &self.props
    }
    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        vec![]
    }
    // A hash join builds its dynamic filter only if it finds that filter in the probe side.
    // Hiding it here would leave `execute` waiting for a filter nobody completes.
    fn apply_expressions(&self, f: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> Result<TreeNodeRecursion>) -> Result<TreeNodeRecursion> {
        for d in &self.dynamic {
            if f(d)? == TreeNodeRecursion::Stop {
                return Ok(TreeNodeRecursion::Stop);
            }
        }
        Ok(TreeNodeRecursion::Continue)
    }
    fn with_new_children(self: Arc<Self>, _c: Vec<Arc<dyn ExecutionPlan>>) -> Result<Arc<dyn ExecutionPlan>> {
        Ok(self)
    }
    fn partition_statistics(&self, _p: Option<usize>) -> Result<Arc<Statistics>> {
        Ok(Arc::new(about(&self.schema, self.source.estimate())))
    }
    fn handle_child_pushdown_result(&self, phase: FilterPushdownPhase, child: ChildPushdownResult, _config: &ConfigOptions) -> Result<FilterPushdownPropagation<Arc<dyn ExecutionPlan>>> {
        let filters: Vec<Arc<dyn PhysicalExpr>> = child.parent_filters.iter().map(|f| f.filter.clone()).collect();
        // Kept to read fewer rows; the join still checks every one (PushedDown::No).
        let answer = vec![PushedDown::No; filters.len()];
        // A sum is no column of the table. The key of a group is one, and says the same of its rows.
        let of_rows = |f: &Arc<dyn PhysicalExpr>| !self.calculated || collect_columns(f).iter().all(|c| self.keys.iter().any(|k| k.0 == c.name()));
        let filters: Vec<_> = filters.into_iter().filter(of_rows).collect();
        if phase != FilterPushdownPhase::Post || filters.is_empty() {
            return Ok(FilterPushdownPropagation { filters: answer, updated_node: None });
        }
        let mut me = self.clone();
        me.dynamic.extend(filters);
        Ok(FilterPushdownPropagation { filters: answer, updated_node: Some(Arc::new(me)) })
    }
    fn execute(&self, _partition: usize, _ctx: Arc<TaskContext>) -> Result<SendableRecordBatchStream> {
        Ok(Box::pin(RecordBatchStreamAdapter::new(self.schema.clone(), R::read(self.clone()))))
    }
}

/// The answer of a source to a grouping; see [`super::grouped`].
pub struct Grouped<R> {
    pub source: R,
    pub schema: SchemaRef,
    /// How each column is worked out.
    pub columns: Vec<String>,
    pub from: String,
    pub keys: Vec<String>,
    /// The groups that are columns of the table, and what these are called there.
    pub plain: Vec<(String, String)>,
    /// Whether values are bound inside of the columns.
    pub bound: bool,
    pub given: Conditions,
}

impl<R: Remote> fmt::Debug for Grouped<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Grouped({} BY {})", self.from, self.keys.join(", "))
    }
}

#[async_trait]
impl<R: Remote> TableProvider for Grouped<R> {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
    fn table_type(&self) -> TableType {
        TableType::View
    }
    async fn scan(&self, _s: &dyn Session, projection: Option<&Vec<usize>>, _f: &[Expr], limit: Option<usize>) -> Result<Arc<dyn ExecutionPlan>> {
        let every: Vec<usize> = (0..self.columns.len()).collect();
        let idx: Vec<usize> = projection.cloned().unwrap_or_else(|| every.clone());
        if self.bound && idx != every {
            // A column that is left out would leave its values behind.
            let all = self.scan(_s, None, _f, limit).await?;
            let some = idx
                .iter()
                .map(|&i| {
                    let name = self.schema.field(i).name();
                    ProjectionExpr { expr: Arc::new(Column::new(name, i)), alias: name.clone() }
                })
                .collect::<Vec<_>>();
            return Ok(Arc::new(ProjectionExec::try_new(some, all)?));
        }
        let b = SqlBuilder::new(self.source.dialect());
        let mut columns: Vec<String> = idx.iter().map(|&i| format!("{} AS {}", self.columns[i], b.ident(self.schema.field(i).name()))).collect();
        if columns.is_empty() {
            // Without groups there is one row, also when nobody looks at its sums.
            columns.push(if self.keys.is_empty() { "COUNT(*) AS one" } else { "1 AS one" }.into());
        }
        let scan = Scan::new(self.source.pick(&idx), Arc::new(self.schema.project(&idx)?), columns, self.from.clone(), self.given.clone(), limit);
        Ok(Arc::new(Scan { keys: self.plain.clone(), ..scan.grouped(self.keys.clone(), true) }))
    }
}
