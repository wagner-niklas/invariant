//! Queries that end when nobody waits for them. DataFusion gives way between the batches it reads,
//! but a join can turn one batch into millions of rows and is asked for nothing in between. So
//! the joins look whether somebody still waits, and queries have threads of their own: a long one
//! never keeps the server from answering others.

use datafusion::arrow::datatypes::{DataType, FieldRef, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::tree_node::{Transformed, TransformedResult, TreeNode, TreeNodeRecursion};
use datafusion::error::{DataFusionError, Result};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::ColumnarValue;
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_plan::joins::utils::JoinFilter;
use datafusion::physical_plan::joins::{CrossJoinExec, HashJoinExec, NestedLoopJoinExec, SortMergeJoinExec};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{DisplayAs, DisplayFormatType, ExecutionPlan, PlanProperties};
use futures::StreamExt;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::runtime::Runtime;

/// Whether somebody still waits for a query.
#[derive(Clone, Debug, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    fn check(&self) -> Result<()> {
        if self.0.load(Ordering::Relaxed) { Err(DataFusionError::Execution("the query was stopped".into())) } else { Ok(()) }
    }
}

/// Stops the query when it is dropped. One that has ended does not mind.
pub struct Waits(Stop);

impl Drop for Waits {
    fn drop(&mut self) {
        self.0.0.store(true, Ordering::Relaxed);
    }
}

fn threads() -> &'static Runtime {
    static THREADS: OnceLock<Runtime> = OnceLock::new();
    THREADS.get_or_init(|| tokio::runtime::Builder::new_multi_thread().enable_all().thread_name("query").build().expect("threads for the queries"))
}

/// Runs a plan on those threads. The rows arrive a few batches at a time; when the stream is
/// dropped, the plan ends.
pub fn run(plan: Arc<dyn ExecutionPlan>, context: Arc<TaskContext>) -> Result<SendableRecordBatchStream> {
    let stop = Stop::default();
    let (schema, waits) = (plan.schema(), Waits(stop.clone()));
    let plan = watched(plan, &stop)?;
    let (send, receive) = tokio::sync::mpsc::channel(2);
    threads().spawn(async move {
        // It has to be started here too: some plans begin with work of their own.
        let mut rows = match datafusion::physical_plan::execute_stream(plan, context) {
            Ok(rows) => rows,
            Err(e) => {
                let _ = send.send(Err(e)).await;
                return;
            }
        };
        loop {
            let next = tokio::select! {
                next = rows.next() => next,
                () = send.closed() => return,
            };
            let Some(next) = next else { return };
            if send.send(next).await.is_err() {
                return;
            }
        }
    });
    let rows = futures::stream::unfold((receive, waits), |(mut receive, waits)| async move { receive.recv().await.map(|r| (r, (receive, waits))) });
    Ok(Box::pin(RecordBatchStreamAdapter::new(schema, rows)))
}

/// The same plan, whose joins look whether to go on.
fn watched(plan: Arc<dyn ExecutionPlan>, stop: &Stop) -> Result<Arc<dyn ExecutionPlan>> {
    let filter = |f: &JoinFilter| JoinFilter::new(Arc::new(While { inner: f.expression().clone(), stop: stop.clone() }), f.column_indices().to_vec(), f.schema().clone());
    plan.transform_up(|node| {
        let join: Arc<dyn ExecutionPlan> = if let Some(j) = node.downcast_ref::<NestedLoopJoinExec>() {
            match j.filter() {
                Some(f) => Arc::new(NestedLoopJoinExec::try_new(j.left().clone(), j.right().clone(), Some(filter(f)), j.join_type(), j.projection().as_ref().map(|p| p.to_vec()))?),
                None => node.clone(),
            }
        } else if let Some(j) = node.downcast_ref::<HashJoinExec>() {
            match j.filter() {
                Some(f) => j.builder().with_filter(Some(filter(f))).build_exec()?,
                None => node.clone(),
            }
        } else if node.is::<CrossJoinExec>() || node.is::<SortMergeJoinExec>() {
            node.clone()
        } else {
            return Ok(Transformed::no(node));
        };
        Ok(Transformed::yes(Arc::new(Watched { input: join, stop: stop.clone() }) as Arc<dyn ExecutionPlan>))
    })
    .data()
}

/// Passes the rows of a join on, as long as somebody waits.
#[derive(Debug)]
struct Watched {
    input: Arc<dyn ExecutionPlan>,
    stop: Stop,
}

impl DisplayAs for Watched {
    fn fmt_as(&self, _: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Watched")
    }
}

impl ExecutionPlan for Watched {
    fn name(&self) -> &str {
        "Watched"
    }
    fn properties(&self) -> &Arc<PlanProperties> {
        self.input.properties()
    }
    fn maintains_input_order(&self) -> Vec<bool> {
        vec![true]
    }
    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        vec![&self.input]
    }
    fn apply_expressions(&self, _: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> Result<TreeNodeRecursion>) -> Result<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }
    fn with_new_children(self: Arc<Self>, mut children: Vec<Arc<dyn ExecutionPlan>>) -> Result<Arc<dyn ExecutionPlan>> {
        Ok(Arc::new(Watched { input: children.swap_remove(0), stop: self.stop.clone() }))
    }
    fn execute(&self, partition: usize, context: Arc<TaskContext>) -> Result<SendableRecordBatchStream> {
        let (stop, rows) = (self.stop.clone(), self.input.execute(partition, context)?);
        Ok(Box::pin(RecordBatchStreamAdapter::new(rows.schema(), rows.map(move |r| stop.check().and(r)))))
    }
}

/// The condition of a join, as long as somebody waits.
#[derive(Clone, Debug)]
struct While {
    inner: Arc<dyn PhysicalExpr>,
    stop: Stop,
}

impl PartialEq for While {
    fn eq(&self, other: &Self) -> bool {
        self.inner.eq(&other.inner)
    }
}

impl Eq for While {}

impl Hash for While {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.inner.hash(state);
    }
}

impl fmt::Display for While {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl PhysicalExpr for While {
    fn data_type(&self, schema: &Schema) -> Result<DataType> {
        self.inner.data_type(schema)
    }
    fn nullable(&self, schema: &Schema) -> Result<bool> {
        self.inner.nullable(schema)
    }
    fn return_field(&self, schema: &Schema) -> Result<FieldRef> {
        self.inner.return_field(schema)
    }
    fn evaluate(&self, batch: &RecordBatch) -> Result<ColumnarValue> {
        self.stop.check()?;
        self.inner.evaluate(batch)
    }
    fn children(&self) -> Vec<&Arc<dyn PhysicalExpr>> {
        vec![&self.inner]
    }
    fn with_new_children(self: Arc<Self>, mut children: Vec<Arc<dyn PhysicalExpr>>) -> Result<Arc<dyn PhysicalExpr>> {
        Ok(Arc::new(While { inner: children.swap_remove(0), stop: self.stop.clone() }))
    }
    fn fmt_sql(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt_sql(f)
    }
}
