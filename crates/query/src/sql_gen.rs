//! Translates DataFusion predicates into parameterised source SQL. Values are always bound
//! as parameters, never spliced into the statement text.

use datafusion::common::ScalarValue;
use datafusion::logical_expr::{BinaryExpr, Expr, Operator};
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_expr::expressions as pe;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dialect {
    Postgres,
    Databricks,
    MySql,
    Sqlite,
    Snowflake,
    SqlServer,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SqlParam {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    TextArray(Vec<String>),
    IntArray(Vec<i64>),
}

impl SqlParam {
    pub fn display(&self) -> String {
        match self {
            SqlParam::Text(s) => format!("'{s}'"),
            SqlParam::Int(i) => i.to_string(),
            SqlParam::Float(f) => f.to_string(),
            SqlParam::Bool(b) => b.to_string(),
            SqlParam::TextArray(v) => format!("[{} values]", v.len()),
            SqlParam::IntArray(v) => format!("[{} values]", v.len()),
        }
    }
}

pub struct SqlBuilder {
    pub dialect: Dialect,
    pub params: Vec<SqlParam>,
    /// The columns of a join key that are called otherwise in the table.
    pub names: Vec<(String, String)>,
}

impl SqlBuilder {
    pub fn new(dialect: Dialect) -> Self {
        SqlBuilder { dialect, params: vec![], names: vec![] }
    }
    pub fn ident(&self, s: &str) -> String {
        match self.dialect {
            Dialect::Postgres | Dialect::Sqlite | Dialect::Snowflake => format!("\"{}\"", s.replace('"', "\"\"")),
            Dialect::Databricks | Dialect::MySql => format!("`{}`", s.replace('`', "``")),
            Dialect::SqlServer => format!("[{}]", s.replace(']', "]]")),
        }
    }
    pub fn param(&mut self, p: SqlParam) -> String {
        self.params.push(p);
        match self.dialect {
            Dialect::Postgres => format!("${}", self.params.len()),
            Dialect::Databricks => format!(":p{}", self.params.len()),
            Dialect::MySql | Dialect::Sqlite | Dialect::Snowflake => "?".into(),
            Dialect::SqlServer => format!("@P{}", self.params.len()),
        }
    }

    fn scalar(&mut self, v: &ScalarValue) -> Option<String> {
        // Databricks takes a date or time as text and an explicit type.
        if self.dialect == Dialect::Databricks {
            let typed = match v {
                ScalarValue::Date32(Some(d)) => chrono::NaiveDate::from_epoch_days(*d).map(|d| (d.to_string(), "DATE")),
                ScalarValue::TimestampMicrosecond(Some(us), Some(_)) => chrono::DateTime::from_timestamp_micros(*us).map(|t| (t.to_rfc3339(), "TIMESTAMP")),
                ScalarValue::TimestampNanosecond(Some(ns), Some(_)) => Some((chrono::DateTime::from_timestamp_nanos(*ns).to_rfc3339(), "TIMESTAMP")),
                _ => None,
            };
            if let Some((text, kind)) = typed {
                return Some(format!("CAST({} AS {kind})", self.param(SqlParam::Text(text))));
            }
        }
        let p = match v {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) | ScalarValue::Utf8View(Some(s)) => SqlParam::Text(s.clone()),
            ScalarValue::Int8(Some(i)) => SqlParam::Int(*i as i64),
            ScalarValue::Int16(Some(i)) => SqlParam::Int(*i as i64),
            ScalarValue::Int32(Some(i)) => SqlParam::Int(*i as i64),
            ScalarValue::Int64(Some(i)) => SqlParam::Int(*i),
            ScalarValue::UInt32(Some(i)) => SqlParam::Int(*i as i64),
            ScalarValue::Float64(Some(f)) => SqlParam::Float(*f),
            ScalarValue::Float32(Some(f)) => SqlParam::Float(*f as f64),
            ScalarValue::Boolean(Some(b)) => SqlParam::Bool(*b),
            _ => return None,
        };
        Some(self.param(p))
    }

    fn op(o: &Operator) -> Option<&'static str> {
        Some(match o {
            Operator::Eq => "=",
            Operator::NotEq => "<>",
            Operator::Lt => "<",
            Operator::LtEq => "<=",
            Operator::Gt => ">",
            Operator::GtEq => ">=",
            Operator::And => "AND",
            Operator::Or => "OR",
            _ => return None,
        })
    }

    /// Logical predicate → SQL. Returns `None` when the predicate cannot be expressed
    /// exactly; the caller then lets DataFusion evaluate it.
    pub fn expr(&mut self, e: &Expr) -> Option<String> {
        let mark = self.params.len();
        let out = self.expr_inner(e);
        if out.is_none() {
            self.params.truncate(mark);
        }
        out
    }

    fn expr_inner(&mut self, e: &Expr) -> Option<String> {
        match e {
            Expr::Column(c) => Some(self.ident(&c.name)),
            Expr::Literal(v, _) => self.scalar(v),
            Expr::BinaryExpr(BinaryExpr { left, op, right }) => {
                let o = Self::op(op)?;
                let l = self.expr_inner(left)?;
                let r = self.expr_inner(right)?;
                Some(format!("({l} {o} {r})"))
            }
            Expr::Not(inner) => Some(format!("(NOT {})", self.expr_inner(inner)?)),
            Expr::IsNull(inner) => Some(format!("({} IS NULL)", self.expr_inner(inner)?)),
            Expr::IsNotNull(inner) => Some(format!("({} IS NOT NULL)", self.expr_inner(inner)?)),
            Expr::InList(il) => {
                let col = self.expr_inner(&il.expr)?;
                let vals: Option<Vec<ScalarValue>> = il.list.iter().map(|x| if let Expr::Literal(v, _) = x { Some(v.clone()) } else { None }).collect();
                self.in_list(&col, &vals?, il.negated)
            }
            Expr::Like(l) if !l.case_insensitive && l.escape_char.is_none() => {
                let a = self.expr_inner(&l.expr)?;
                let b = self.expr_inner(&l.pattern)?;
                Some(format!("({a} {}LIKE {b})", if l.negated { "NOT " } else { "" }))
            }
            Expr::Cast(c) => self.expr_inner(&c.expr).filter(|_| false),
            _ => None,
        }
    }

    fn in_list(&mut self, col: &str, vals: &[ScalarValue], negated: bool) -> Option<String> {
        if vals.is_empty() {
            return Some(if negated { "TRUE".into() } else { "FALSE".into() });
        }
        let texts: Option<Vec<String>> = vals
            .iter()
            .map(|v| match v {
                ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) | ScalarValue::Utf8View(Some(s)) => Some(s.clone()),
                _ => None,
            })
            .collect();
        let ints: Option<Vec<i64>> = vals
            .iter()
            .map(|v| match v {
                ScalarValue::Int64(Some(i)) => Some(*i),
                ScalarValue::Int32(Some(i)) => Some(*i as i64),
                ScalarValue::Int16(Some(i)) => Some(*i as i64),
                _ => None,
            })
            .collect();
        match self.dialect {
            Dialect::Postgres => {
                let p = if let Some(t) = texts { self.param(SqlParam::TextArray(t)) } else { self.param(SqlParam::IntArray(ints?)) };
                Some(if negated { format!("(NOT ({col} = ANY({p})))") } else { format!("({col} = ANY({p}))") })
            }
            _ => {
                let items: Option<Vec<String>> = vals.iter().map(|v| self.scalar(v)).collect();
                Some(format!("({col} {}IN ({}))", if negated { "NOT " } else { "" }, items?.join(", ")))
            }
        }
    }

    /// Physical predicate (for example a hash join's dynamic filter) → SQL.
    pub fn physical(&mut self, e: &Arc<dyn PhysicalExpr>) -> Option<String> {
        let mark = self.params.len();
        let out = self.physical_inner(e);
        if out.is_none() {
            self.params.truncate(mark);
        }
        out
    }

    fn physical_inner(&mut self, e: &Arc<dyn PhysicalExpr>) -> Option<String> {
        if let Some(c) = e.downcast_ref::<pe::Column>() {
            return Some(self.ident(self.names.iter().find(|n| n.0 == c.name()).map_or(c.name(), |n| &n.1)));
        }
        if let Some(l) = e.downcast_ref::<pe::Literal>() {
            if let ScalarValue::Boolean(Some(true)) = l.value() {
                return Some("TRUE".into());
            }
            return self.scalar(l.value());
        }
        if let Some(b) = e.downcast_ref::<pe::BinaryExpr>() {
            let o = Self::op(b.op())?;
            // AND may drop an untranslatable side (still a correct, weaker filter).
            if *b.op() == Operator::And {
                let l = self.physical(b.left());
                let r = self.physical(b.right());
                return match (l, r) {
                    (Some(l), Some(r)) => Some(format!("({l} AND {r})")),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    _ => None,
                };
            }
            let l = self.physical_inner(b.left())?;
            let r = self.physical_inner(b.right())?;
            return Some(format!("({l} {o} {r})"));
        }
        if let Some(il) = e.downcast_ref::<pe::InListExpr>() {
            let col = self.physical_inner(il.expr())?;
            let vals: Option<Vec<ScalarValue>> = il.list().iter().map(|x| x.downcast_ref::<pe::Literal>().map(|l| l.value().clone())).collect();
            return self.in_list(&col, &vals?, il.negated());
        }
        if let Some(n) = e.downcast_ref::<pe::NotExpr>() {
            return Some(format!("(NOT {})", self.physical_inner(n.arg())?));
        }
        // Dynamic filters wrap the current predicate.
        if let Ok(snap) = datafusion::physical_expr_common::physical_expr::snapshot_physical_expr(Arc::clone(e))
            && !Arc::ptr_eq(&snap, e)
        {
            return self.physical_inner(&snap);
        }
        None
    }
}
