//! `LABEL(column)`, `ENTITY(column)` and `PROPERTY(column, 'name')`: what the values of a column
//! mean, and what is known about that.
//!
//! A column with a value dictionary holds codes and spellings; the published graph says which
//! entry each of them denotes. `LABEL(ship_to_country)` is that entry's name and
//! `ENTITY(ship_to_country)` its IRI, so `GROUP BY LABEL(ship_to_country)` counts "DE",
//! "Germany" and "Deutschland" as one. Both read the same mappings as SPARQL does. A value
//! nobody mapped has no label.
//!
//! `PROPERTY(ags, 'Population')` is a property of the entry that the value denotes, by its name
//! or its address. A number of Wikidata such as `'P1082'` reads what was accepted from there.
//!
//! A condition such as `LABEL(ship_to_country) = 'Germany'` is sent to the source as a list of
//! the raw values.

use crate::hybrid::origin;
use anyhow::{Result, anyhow, bail};
use datafusion::arrow::array::{Array, ArrayRef, StringArray, StringBuilder};
use datafusion::arrow::compute::cast;
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::{DataFusionError, ScalarValue};
use datafusion::logical_expr::expr::{InList, ScalarFunction};
use datafusion::logical_expr::{BinaryExpr, ColumnarValue, Expr, LogicalPlan, Operator, ReturnFieldArgs, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility, lit};
use invariant_core::graph::{Lookup, iri_of, subject_of, text_of};
use invariant_core::vocab::{ColumnRef, TableRef, XSD, dcat, inv, owl, rdf, rdfs, skos};
use invariant_semantic::mapping;
use invariant_semantic::model::TableMeta;
use invariant_semantic::oxigraph::model::{NamedNode, NamedNodeRef, Term};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::resolve::normalize;
use invariant_semantic::rules::label_of;
use invariant_semantic::store::KnowledgeStore;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// What each raw value of one column reads as.
type Meanings = Arc<HashMap<String, String>>;

/// The meanings that queries have read so far. They change only when something is published, and
/// reading all of a large column for every query took longer than the query.
#[derive(Default)]
pub struct Kept {
    revision: u64,
    values: usize,
    of: HashMap<(&'static str, Option<String>, String), Meanings>,
}
/// How many values are kept at most, of all columns together.
const KEPT: usize = 2_000_000;

impl Kept {
    fn keep(&mut self, key: (&'static str, Option<String>, String), known: Meanings) {
        if self.values + known.len() > KEPT {
            self.of.clear();
            self.values = 0;
        }
        self.values += known.len();
        self.of.insert(key, known);
    }
}

#[derive(Debug, Clone)]
struct Meaning {
    name: &'static str,
    signature: Signature,
    /// The column it reads and its values; unknown until the plan says which column it is.
    of: Option<(String, Meanings)>,
    /// The property that is asked for.
    property: Option<String>,
    graph: Graph,
}

/// The published graph, which says of what type the values of a property are.
#[derive(Clone)]
struct Graph(Arc<KnowledgeStore>);

impl std::fmt::Debug for Graph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("graph")
    }
}

impl PartialEq for Meaning {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.property == other.property && self.of.as_ref().map(|o| &o.0) == other.of.as_ref().map(|o| &o.0)
    }
}
impl Eq for Meaning {}
impl Hash for Meaning {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.name.hash(h);
        self.property.hash(h);
        self.of.as_ref().map(|o| &o.0).hash(h);
    }
}

pub fn functions(ks: &Arc<KnowledgeStore>) -> [ScalarUDF; 3] {
    [("label", 1), ("entity", 1), (PROPERTY, 2)]
        .map(|(name, n)| ScalarUDF::from(Meaning { name, signature: Signature::any(n, Volatility::Stable), of: None, property: None, graph: Graph(ks.clone()) }))
}

const PROPERTY: &str = "property";

/// The properties that a query means: by address, by a number of Wikidata, or by their name.
fn properties(store: &Store, asked: &str) -> Vec<String> {
    let asked = asked.trim();
    if let Ok(Some(iri)) = external_iri(asked) {
        return vec![iri];
    }
    let name = normalize(asked);
    let mut all: Vec<String> = [owl::DATATYPE_PROPERTY, owl::OBJECT_PROPERTY]
        .into_iter()
        .flat_map(|k| store.subjects(rdf::TYPE, k.as_str()))
        .filter(|p| store.objects(p, rdfs::LABEL).filter_map(text_of).any(|l| normalize(&l) == name))
        .collect();
    all.sort();
    all.dedup();
    all
}

/// Numbers can be added up and days compared. Several properties of one name that are not of one
/// type are text.
fn type_of(store: &Store, asked: &str) -> DataType {
    let mut types: Vec<DataType> = properties(store, asked)
        .iter()
        .map(|p| match store.iri(p, rdfs::RANGE).as_deref().and_then(|r| r.strip_prefix(XSD)) {
            Some("integer") => DataType::Int64,
            Some("decimal" | "double" | "float") => DataType::Float64,
            Some("boolean") => DataType::Boolean,
            Some("date") => DataType::Date32,
            // What another vocabulary says has no range here. Its values tell.
            None if store
                .quads_for_pattern(None, Some(NamedNodeRef::new_unchecked(p)), None, None)
                .flatten()
                .take(50)
                .all(|q| matches!(&q.object, Term::Literal(l) if l.datatype().as_str().ends_with("#decimal"))) =>
            {
                DataType::Float64
            }
            _ => DataType::Utf8,
        })
        .collect();
    types.dedup();
    if let [t] = &types[..] { t.clone() } else { DataType::Utf8 }
}

impl ScalarUDFImpl for Meaning {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _: &[DataType]) -> datafusion::error::Result<DataType> {
        Ok(DataType::Utf8)
    }
    fn return_field_from_args(&self, args: ReturnFieldArgs) -> datafusion::error::Result<FieldRef> {
        let asked = args.scalar_arguments.get(1).copied().flatten().and_then(|v| v.try_as_str().flatten());
        let kind = match asked {
            Some(p) if self.name == PROPERTY => type_of(self.graph.0.read().store, p),
            _ => DataType::Utf8,
        };
        Ok(Arc::new(Field::new(self.name, kind, true)))
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> datafusion::error::Result<ColumnarValue> {
        let (_, known) = self.of.as_ref().ok_or_else(|| DataFusionError::Plan(usage(self.name)))?;
        let raw = args.args[0].to_array(args.number_rows)?;
        let raw = cast(&raw, &DataType::Utf8)?;
        let raw = raw.as_any().downcast_ref::<StringArray>().ok_or_else(|| DataFusionError::Internal("not text".into()))?;
        let mut out = StringBuilder::new();
        for i in 0..raw.len() {
            out.append_option(if raw.is_null(i) { None } else { known.get(raw.value(i)) });
        }
        let out = Arc::new(out.finish()) as ArrayRef;
        let kind = args.return_field.data_type();
        Ok(ColumnarValue::Array(if *kind == DataType::Utf8 { out } else { cast(&out, kind)? }))
    }
}

fn usage(name: &str) -> String {
    if name == PROPERTY {
        return "PROPERTY reads one column of a table as it is, and the name of a property: write PROPERTY(column, 'Name')".into();
    }
    let name = name.to_uppercase();
    format!("{name} reads one column of a table as it is: write {name}(column)")
}

/// The function's own column, when an expression is `LABEL(column)` or `ENTITY(column)`.
fn called(e: &Expr) -> Option<(&Meaning, &Expr)> {
    let Expr::ScalarFunction(f) = e else { return None };
    let m = f.func.inner().downcast_ref::<Meaning>()?;
    Some((m, f.args.first()?))
}

/// The column that an expression reads the meanings of.
pub(crate) fn column_read(e: &Expr) -> Option<String> {
    called(e)?.0.of.as_ref().map(|o| o.0.clone())
}

/// Gives every `LABEL` and `ENTITY` of a plan the meanings of its column.
pub(crate) fn resolve(plan: LogicalPlan, ks: &KnowledgeStore, kept: &Mutex<Kept>) -> Result<LogicalPlan> {
    let plan = plan.transform_up_with_subqueries(|node| {
        if !node.expressions().iter().any(|e| e.exists(|x| Ok(called(x).is_some_and(|(m, _)| m.of.is_none()))).unwrap_or(false)) {
            return Ok(Transformed::no(node));
        }
        let inputs: Vec<LogicalPlan> = node.inputs().into_iter().cloned().collect();
        let filter = matches!(node, LogicalPlan::Filter(_));
        node.map_expressions(|e| {
            let found = e.transform_up(|x| {
                let Some((m, arg)) = called(&x).filter(|(m, _)| m.of.is_none()) else { return Ok(Transformed::no(x)) };
                let Expr::ScalarFunction(f) = &x else { unreachable!("it was called") };
                let property = match f.args.get(1) {
                    Some(Expr::Literal(v, _)) => v.try_as_str().flatten().map(str::to_string),
                    _ => None,
                };
                if m.name == PROPERTY && property.is_none() {
                    return Err(DataFusionError::Plan(usage(PROPERTY)));
                }
                let (column, known) = meanings(ks, &inputs, m.name, &property, arg, kept).map_err(|e| DataFusionError::Plan(format!("{e:#}")))?;
                let func = Arc::new(ScalarUDF::from(Meaning { of: Some((column, known)), property, ..m.clone() }));
                Ok(Transformed::yes(Expr::ScalarFunction(ScalarFunction { func, args: f.args.clone() })))
            })?;
            Ok(if filter { Transformed::yes(raw_values(found.data, &inputs)) } else { found })
        })
    });
    Ok(plan
        .map_err(|e| match e {
            DataFusionError::Plan(m) => anyhow!("{m}"),
            e => anyhow!(e),
        })?
        .data)
}

/// The raw values of a column with the entry each of them denotes.
pub fn dictionary(store: &Store, column: &str) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> =
        store.pointing(inv::FIELD, column).filter_map(subject_of).filter_map(|v| Some((store.objects(&v, inv::VALUE).find_map(text_of)?, store.objects(&v, inv::DENOTES).find_map(iri_of)?))).collect();
    all.sort();
    all.dedup();
    all
}

/// Whether the values of a column, or of the key it points at, stand for entries of the graph.
pub(crate) fn means_something(store: &Store, column: &str) -> bool {
    let own = |c: &str| store.iri(c, inv::USES_CODE_LIST).is_some() || store.pointing(inv::FIELD, c).next().is_some();
    own(column) || mapping::targets(store, column).iter().any(|key| own(key))
}

/// The dictionary of a column that may only point at the one with the meanings: the customer of an
/// order means what the number of the customer means.
pub fn read_as(store: &Store, column: &str) -> Vec<(String, String)> {
    let own = dictionary(store, column);
    if !own.is_empty() || store.iri(column, inv::USES_CODE_LIST).is_some() {
        return own;
    }
    let mut to = mapping::targets(store, column);
    to.sort();
    to.dedup();
    for key in to {
        let mut all = dictionary(store, &key);
        if all.is_empty() {
            continue;
        }
        if mapping::padded_targets(store, column).contains(&key) {
            let short: Vec<(String, String)> = all.iter().map(|(raw, e)| (raw.trim_start_matches('0').to_string(), e.clone())).filter(|(raw, _)| !raw.is_empty()).collect();
            all.extend(short);
            all.sort();
            all.dedup();
        }
        return all;
    }
    own
}

/// What is said about an entry: here, or of the thing elsewhere that it was linked to. Several
/// values are one text.
fn value_of(store: &Store, entity: &str, properties: &[String]) -> Option<String> {
    let say = |of: &str| -> Vec<String> {
        let mut all: Vec<String> = properties
            .iter()
            .flat_map(|p| store.objects(of, NamedNodeRef::new_unchecked(p)))
            .filter_map(|t| match &t {
                Term::NamedNode(n) => Some(label_of(store, n.as_str())),
                t => text_of(t.clone()),
            })
            .collect();
        all.sort();
        all.dedup();
        all
    };
    let mut all = say(entity);
    if all.is_empty() {
        all = store.iris(entity, skos::EXACT_MATCH).iter().flat_map(|i| say(i)).collect();
    }
    (!all.is_empty()).then(|| all.join(", "))
}

/// A metric view: its columns cannot be selected as they are.
pub fn is_measured(t: &TableMeta) -> bool {
    t.is_metric_view()
}

fn meanings(ks: &KnowledgeStore, inputs: &[LogicalPlan], name: &'static str, property: &Option<String>, arg: &Expr, kept: &Mutex<Kept>) -> Result<(String, Meanings)> {
    let Expr::Column(c) = arg else { bail!("{}", usage(name)) };
    let from = inputs.iter().find_map(|i| origin(i, i.schema().index_of_column(c).ok()?));
    let (table, column) = from.ok_or_else(|| anyhow!("{} is calculated, so it has no dictionary. {}", c.name, usage(name)))?;
    let (Some(source), Some(schema)) = (table.catalog(), table.schema()) else { bail!("{}", usage(name)) };
    let v = ks.read();
    // SQL folds the catalog of a table into its source; the graph knows it.
    let columns = v.store.iris(ks.iris.source(source).as_str(), dcat::HAS_DATASET);
    let iri = columns
        .iter()
        .filter_map(|t| invariant_semantic::semantics::table_ref_from_iri(&ks.iris, t))
        .find(|t| t.schema == schema && (t.table == table.table() || t.table == invariant_core::when::split(table.table()).0))
        .map(|t: TableRef| ks.iris.column(&ColumnRef::new(t, &column)).into_string())
        .ok_or_else(|| anyhow!("{column} is not published yet, so nothing is known about its values"))?;
    let mut kept = kept.lock();
    if kept.revision != v.head {
        *kept = Kept { revision: v.head, ..Default::default() };
    }
    if let Some(known) = kept.of.get(&(name, property.clone(), iri.clone())) {
        return Ok((iri, known.clone()));
    }
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut known = HashMap::new();
    if let Some(asked) = property {
        let all = read_as(v.store, &iri);
        if all.is_empty() {
            bail!("the values of {column} name nothing yet, so nothing is known about them. Assign {column} to an identifier on the page of its table")
        }
        let wanted = properties(v.store, asked);
        let mut said: HashMap<String, Option<String>> = HashMap::new();
        for (raw, entity) in &all {
            let value = said.entry(entity.clone()).or_insert_with(|| value_of(v.store, entity, &wanted)).clone();
            if let Some(value) = value {
                known.insert(raw.clone(), value);
            }
        }
        if known.is_empty() {
            let mut names: Vec<String> = all
                .iter()
                .take(200)
                .flat_map(|(_, e)| v.store.about(e))
                .map(|q| q.predicate.into_string())
                .filter(|p| v.store.is_a(p, owl::DATATYPE_PROPERTY) || v.store.is_a(p, owl::OBJECT_PROPERTY))
                .map(|p| label_of(v.store, &p))
                .collect();
            names.sort();
            names.dedup();
            bail!("nothing is known about what {column} names under \"{asked}\".{}", if names.is_empty() { String::new() } else { format!(" There is: {}", names.join(", ")) });
        }
        let known: Meanings = Arc::new(known);
        kept.keep((name, Some(asked.clone()), iri.clone()), known.clone());
        return Ok((iri, known));
    }
    for (raw, entity) in read_as(v.store, &iri) {
        let shown = if name == "entity" { entity } else { labels.entry(entity.clone()).or_insert_with(|| label_of(v.store, &entity)).clone() };
        known.insert(raw, shown);
    }
    if known.is_empty() && v.store.iri(&iri, inv::USES_CODE_LIST).is_none() {
        bail!(
            "{column} has no value dictionary, so its values have no {}. Use {column} as it is, or switch on matching for it on the page of its table",
            if name == "entity" { "entity" } else { "label" }
        );
    }
    let known: Meanings = Arc::new(known);
    kept.keep((name, property.clone(), iri.clone()), known.clone());
    Ok((iri, known))
}

/// `LABEL(column) = 'Germany'` as a list of raw values, which a source can use. Only where a
/// row without a label and a row with another one are both left out, so not below NOT.
fn raw_values(e: Expr, inputs: &[LogicalPlan]) -> Expr {
    let list = |call: &Expr, wanted: Vec<&str>| -> Option<Expr> {
        let (m, arg) = called(call)?;
        let (_, known) = m.of.as_ref()?;
        let Expr::Column(c) = arg else { return None };
        let kind = inputs.iter().find_map(|i| Some(i.schema().field(i.schema().index_of_column(c).ok()?).data_type().clone()))?;
        let mut raw: Vec<&String> = known.iter().filter(|(_, shown)| wanted.contains(&shown.as_str())).map(|(raw, _)| raw).collect();
        raw.sort();
        let values: Vec<Expr> = raw.into_iter().map(|r| ScalarValue::try_from_string(r.clone(), &kind).map(lit)).collect::<datafusion::error::Result<_>>().ok()?;
        Some(if values.is_empty() { lit(false) } else { Expr::InList(InList { expr: Box::new(arg.clone()), list: values, negated: false }) })
    };
    let text = |e: &Expr| match e {
        Expr::Literal(v, _) => v.try_as_str().flatten().map(str::to_string),
        _ => None,
    };
    match e {
        Expr::BinaryExpr(BinaryExpr { left, op: op @ (Operator::And | Operator::Or), right }) => {
            Expr::BinaryExpr(BinaryExpr { left: Box::new(raw_values(*left, inputs)), op, right: Box::new(raw_values(*right, inputs)) })
        }
        Expr::BinaryExpr(BinaryExpr { ref left, op: Operator::Eq, ref right }) => {
            let found = text(right).and_then(|t| list(left, vec![&t])).or_else(|| text(left).and_then(|t| list(right, vec![&t])));
            found.unwrap_or(e)
        }
        Expr::InList(InList { ref expr, list: ref wanted, negated: false }) => {
            let all: Option<Vec<String>> = wanted.iter().map(text).collect();
            all.and_then(|all| list(expr, all.iter().map(String::as_str).collect())).unwrap_or(e)
        }
        e => e,
    }
}

const DIRECT: &str = "http://www.wikidata.org/prop/direct/";

/// The address of a property of another vocabulary, however it was pasted: `P439`, the page on
/// Wikidata, or the IRI itself.
pub fn external_iri(s: &str) -> Result<Option<String>> {
    let s = s.trim().trim_matches(['<', '>']);
    if s.is_empty() {
        return Ok(None);
    }
    let number = |id: &str| id.strip_prefix('P').is_some_and(|n| !n.is_empty() && n.len() < 12 && n.bytes().all(|b| b.is_ascii_digit()));
    if number(s) {
        return Ok(Some(format!("{DIRECT}{s}")));
    }
    let url = reqwest::Url::parse(s)
        .ok()
        .filter(|u| ["http", "https", "urn"].contains(&u.scheme()))
        .ok_or_else(|| anyhow!("paste the address of a property, such as http://schema.org/population, or its number on Wikidata, such as P1082"))?;
    if url.host_str().is_some_and(|h| h == "wikidata.org" || h.ends_with(".wikidata.org")) {
        let id = url.path().rsplit(['/', ':']).next().unwrap_or_default();
        if !number(id) {
            bail!("{id} is a thing on Wikidata and no property. The number of a property starts with P");
        }
        return Ok(Some(format!("{DIRECT}{id}")));
    }
    Ok(Some(NamedNode::new(s).map_err(|_| anyhow!("{s} is not a complete address"))?.into_string()))
}
