//! What the plan of a query reads: tables, columns, compared values and joins. No row is read.

use crate::hybrid::{HybridEngine, Params, Read, Run, origin};
use anyhow::Result;
use datafusion::common::tree_node::{TreeNode, TreeNodeRecursion};
use datafusion::logical_expr::expr::InList;
use datafusion::logical_expr::{BinaryExpr, Expr, LogicalPlan, Operator};
use invariant_core::vocab::{ColumnRef, TableRef};
use std::collections::{BTreeMap, BTreeSet};

/// What the plan of a query says.
#[derive(Default)]
pub struct Seen {
    pub tables: BTreeSet<TableRef>,
    pub views: BTreeSet<String>,
    pub values: BTreeMap<ColumnRef, BTreeSet<String>>,
    pub read: BTreeSet<String>,
    pub joins: BTreeSet<(ColumnRef, ColumnRef)>,
    pub graph: bool,
}

fn literal(e: &Expr) -> Option<String> {
    match e {
        Expr::Literal(v, _) => (!v.is_null()).then(|| v.try_as_str().flatten().map_or_else(|| v.to_string(), str::to_string)),
        Expr::Cast(c) => literal(&c.expr),
        _ => None,
    }
}

impl HybridEngine {
    pub async fn seen(&self, sql: &str, params: &Params, out: &mut Seen) -> Result<()> {
        let Read { frame, nested, .. } = Box::pin(self.read(sql, params, Run::Plan)).await?;
        for sql in &nested {
            Box::pin(self.seen(sql, params, out)).await?;
        }
        let low = sql.to_ascii_lowercase();
        out.graph |= low.contains("sparql_table");
        frame.logical_plan().apply_with_subqueries(|node| {
            if let LogicalPlan::TableScan(t) = node {
                match (t.table_name.catalog(), t.table_name.schema()) {
                    (_, Some("views")) => {
                        out.views.insert(t.table_name.table().into());
                    }
                    _ => out.tables.extend(self.source_table(&t.table_name)),
                }
            }
            if let LogicalPlan::SubqueryAlias(a) = node
                && a.alias.schema() == Some("views")
            {
                out.views.insert(a.alias.table().into());
            }
            let inputs: Vec<LogicalPlan> = node.inputs().into_iter().cloned().collect();
            let column = |e: &Expr| -> Option<ColumnRef> {
                let mut e = e;
                while let Expr::Cast(c) = e {
                    e = &c.expr
                }
                let Expr::Column(c) = e else { return None };
                let (t, name) = inputs.iter().find_map(|i| origin(i, i.schema().index_of_column(c).ok()?))?;
                Some(ColumnRef::new(self.source_table(&t)?, &name))
            };
            if let LogicalPlan::Join(j) = node {
                out.joins.extend(j.on.iter().filter_map(|(a, b)| Some((column(a)?, column(b)?))));
            }
            // What a join compares stays a condition of it until the plan is improved.
            let (filter, join) = (matches!(node, LogicalPlan::Filter(_)), matches!(node, LogicalPlan::Join(_)));
            for e in node.expressions() {
                e.apply(|x| {
                    out.read.extend(crate::labels::column_read(x));
                    match x {
                        Expr::InList(InList { expr, list, negated: false }) if filter => {
                            if let Some(c) = column(expr) {
                                out.values.entry(c).or_default().extend(list.iter().filter_map(literal));
                            }
                        }
                        Expr::BinaryExpr(BinaryExpr { left, op: Operator::Eq, right }) if filter || join => {
                            for (a, b) in [(left, right), (right, left)] {
                                if let (true, Some(c), Some(v)) = (filter, column(a), literal(b)) {
                                    out.values.entry(c).or_default().insert(v);
                                } else if let (Some(a), Some(b)) = (column(a), column(b)) {
                                    out.joins.insert((a, b));
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                    Ok(TreeNodeRecursion::Continue)
                })?;
            }
            Ok(TreeNodeRecursion::Continue)
        })?;
        Ok(())
    }
}
