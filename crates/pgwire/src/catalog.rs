//! The tables in which PostgreSQL describes itself: `pg_catalog` and `information_schema`, filled
//! with what somebody may read here. Programs ask them for the tables, columns, keys and types.

use super::values::{pg_type, width};
use anyhow::{Result, anyhow};
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::*;
use datafusion::catalog::{CatalogProvider, MemoryCatalogProvider, MemorySchemaProvider, SchemaProvider};
use datafusion::common::ScalarValue;
use datafusion::datasource::MemTable;
use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, TypeSignature, Volatility};
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::sql::sqlparser::ast::{self, Expr, Ident, ObjectNamePart, SetExpr, visit_expressions_mut, visit_relations_mut};
use invariant_engine::outline::Outlined;
use pgwire::api::Type;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

/// The database that holds the tables of all sources.
pub const EVERYTHING: &str = "invariant";
pub const VERSION: &str = "16.0";

const PG_CATALOG: u32 = 11;
const INFORMATION_SCHEMA: u32 = 13_000;
const ARRAY_RECV: u32 = 2400;
const OWNER: u32 = 10;

/// Number, name, kind and number of the array of each type that is told.
const TYPES: [(u32, &str, char, u32); 25] = [
    (16, "bool", 'B', 1000),
    (17, "bytea", 'U', 1001),
    (18, "char", 'Z', 1002),
    (19, "name", 'S', 1003),
    (20, "int8", 'N', 1016),
    (21, "int2", 'N', 1005),
    (22, "int2vector", 'A', 1006),
    (23, "int4", 'N', 1007),
    (25, "text", 'S', 1009),
    (26, "oid", 'N', 1028),
    (30, "oidvector", 'A', 1013),
    (114, "json", 'U', 199),
    (700, "float4", 'N', 1021),
    (701, "float8", 'N', 1022),
    (1042, "bpchar", 'S', 1014),
    (1043, "varchar", 'S', 1015),
    (1082, "date", 'D', 1182),
    (1083, "time", 'D', 1183),
    (1114, "timestamp", 'D', 1115),
    (1184, "timestamptz", 'D', 1185),
    (1186, "interval", 'T', 1187),
    (1700, "numeric", 'N', 1231),
    (2205, "regclass", 'N', 2210),
    (2950, "uuid", 'U', 2951),
    (3802, "jsonb", 'U', 3807),
];

pub struct Catalog {
    pub tables: Vec<Table>,
    ctx: SessionContext,
}

pub struct Table {
    pub schema: String,
    pub name: String,
    /// Its full name in a query here.
    pub sql: String,
}

/// A value of the few types these tables have.
#[derive(Clone)]
enum V {
    No,
    O(u32),
    I(i64),
    F(f32),
    T(String),
    B(bool),
    L(Vec<i16>),
}

fn t(s: impl Into<String>) -> V {
    V::T(s.into())
}

/// `columns` names each column with its type: o(id), i(nteger), s(mall), f(loat), t(ext), b(oolean),
/// l(ist of small integers). A row gives its values by name; what it does not say is missing.
fn table(columns: &str, rows: Vec<Vec<(&str, V)>>) -> Result<Arc<MemTable>> {
    let columns: Vec<(&str, &str)> = columns.split_whitespace().map(|c| c.split_once(':').unwrap_or((c, "t"))).collect();
    let rows: Vec<HashMap<&str, V>> = rows.into_iter().map(|r| r.into_iter().collect()).collect();
    debug_assert!(rows.iter().all(|r| r.keys().all(|k| columns.iter().any(|c| c.0 == *k))));
    let number = |r: &HashMap<&str, V>, n: &str| match r.get(n) {
        Some(V::I(i)) => Some(*i),
        Some(V::O(o)) => Some(*o as i64),
        _ => None,
    };
    let (mut fields, mut arrays) = (vec![], vec![]);
    for (name, kind) in &columns {
        let a: ArrayRef = match *kind {
            "o" => Arc::new(rows.iter().map(|r| number(r, name).map(|n| n as u32)).collect::<UInt32Array>()),
            "i" => Arc::new(rows.iter().map(|r| number(r, name).map(|n| n as i32)).collect::<Int32Array>()),
            "s" => Arc::new(rows.iter().map(|r| number(r, name).map(|n| n as i16)).collect::<Int16Array>()),
            "f" => Arc::new(rows.iter().map(|r| if let Some(V::F(f)) = r.get(name) { Some(*f) } else { None }).collect::<Float32Array>()),
            "b" => Arc::new(rows.iter().map(|r| if let Some(V::B(b)) = r.get(name) { Some(*b) } else { None }).collect::<BooleanArray>()),
            "l" => Arc::new(ListArray::from_iter_primitive::<Int16Type, _, _>(
                rows.iter().map(|r| if let Some(V::L(l)) = r.get(name) { Some(l.iter().map(|x| Some(*x)).collect::<Vec<_>>()) } else { None }),
            )),
            _ => Arc::new(rows.iter().map(|r| if let Some(V::T(s)) = r.get(name) { Some(s.as_str()) } else { None }).collect::<StringArray>()),
        };
        fields.push(Field::new(*name, a.data_type().clone(), true));
        arrays.push(a);
    }
    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(schema.clone(), arrays)?;
    Ok(Arc::new(MemTable::try_new(schema, vec![vec![batch]])?))
}

/// A number for a name that stays the same as long as the name does.
fn oid(name: &str, taken: &mut HashSet<u32>) -> u32 {
    let hash = name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    let mut n = 100_000 + hash % 2_000_000_000;
    while !taken.insert(n) {
        n += 1
    }
    n
}

/// The name of a type in `information_schema`.
fn long_name(t: &Type) -> &'static str {
    match *t {
        Type::BOOL => "boolean",
        Type::INT2 => "smallint",
        Type::INT4 => "integer",
        Type::INT8 => "bigint",
        Type::FLOAT4 => "real",
        Type::FLOAT8 => "double precision",
        Type::NUMERIC => "numeric",
        Type::DATE => "date",
        Type::TIME => "time without time zone",
        Type::TIMESTAMP => "timestamp without time zone",
        Type::TIMESTAMPTZ => "timestamp with time zone",
        Type::BYTEA => "bytea",
        _ => "text",
    }
}

fn format_type(oid: i64, modifier: Option<i64>) -> String {
    let Some(t) = u32::try_from(oid).ok().and_then(Type::from_oid) else { return "???".into() };
    match modifier {
        Some(m) if t == Type::NUMERIC && m >= 4 => format!("numeric({},{})", (m - 4) >> 16, (m - 4) & 0xffff),
        _ => match TYPES.iter().find(|x| x.0 == t.oid()) {
            Some(x) if ["name", "oid", "json", "jsonb", "uuid", "char", "interval", "regclass"].contains(&x.1) => x.1.into(),
            Some((_, "varchar", ..)) => "character varying".into(),
            Some((_, "bpchar", ..)) => "character".into(),
            Some(_) => long_name(&t).into(),
            None => t.name().into(),
        },
    }
}

impl Catalog {
    /// `database` is a source or [`EVERYTHING`]; `databases` are all there are.
    pub fn new(outline: Vec<Outlined>, database: &str, databases: &[String]) -> Result<Catalog> {
        let mut seen = HashSet::new();
        let all: Vec<(String, Outlined)> = outline
            .into_iter()
            .map(|o| {
                let schema = if o.view || database != EVERYTHING {
                    if o.schema.is_empty() { "public".to_string() } else { o.schema.clone() }
                } else {
                    [o.source.as_str(), &o.schema].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".")
                };
                (schema, o)
            })
            .filter(|(s, o)| seen.insert((s.clone(), o.name.clone())))
            .collect();

        let mut taken = HashSet::new();
        let mut schemas: Vec<(String, u32)> = vec![("pg_catalog".into(), PG_CATALOG), ("information_schema".into(), INFORMATION_SCHEMA), ("public".into(), 2200)];
        for (s, _) in &all {
            if !schemas.iter().any(|x| x.0 == *s) {
                schemas.push((s.clone(), oid(&format!("schema {s}"), &mut taken)));
            }
        }
        let schema_oid = |s: &str| schemas.iter().find(|x| x.0 == s).map_or(0, |x| x.1);
        let oids: Vec<u32> = all.iter().map(|(s, o)| oid(&format!("{s}.{}", o.name), &mut taken)).collect();
        let by_sql: HashMap<&str, usize> = all.iter().enumerate().map(|(i, (_, o))| (o.sql.as_str(), i)).collect();
        let place = |i: usize, c: &str| all[i].1.columns.iter().position(|x| x.field.name() == c).map(|p| p as i16 + 1);

        let (mut classes, mut attributes, mut constraints, mut descriptions, mut indexes, mut listed, mut views) = (vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
        let (mut i_tables, mut i_columns, mut i_constraints, mut i_keys, mut i_referential, mut i_uses) = (vec![], vec![], vec![], vec![], vec![], vec![]);
        for (i, (schema, o)) in all.iter().enumerate() {
            let id = oids[i];
            let here = |r: &mut Vec<(&'static str, V)>, prefix: [&'static str; 3]| r.extend([(prefix[0], t(database)), (prefix[1], t(schema)), (prefix[2], t(&o.name))]);
            classes.push(vec![
                ("oid", V::O(id)),
                ("relname", t(&o.name)),
                ("relnamespace", V::O(schema_oid(schema))),
                ("reltype", V::O(0)),
                ("reloftype", V::O(0)),
                ("relowner", V::O(OWNER)),
                ("relam", V::O(0)),
                ("relfilenode", V::O(0)),
                ("reltablespace", V::O(0)),
                ("relpages", V::I(0)),
                ("reltuples", V::F(-1.0)),
                ("reltoastrelid", V::O(0)),
                ("relhasindex", V::B(!o.key.is_empty())),
                ("relisshared", V::B(false)),
                ("relpersistence", t("p")),
                ("relkind", t(if o.view { "v" } else { "r" })),
                ("relnatts", V::I(o.columns.len() as i64)),
                ("relchecks", V::I(0)),
                ("relhasrules", V::B(false)),
                ("relhastriggers", V::B(false)),
                ("relhassubclass", V::B(false)),
                ("relrowsecurity", V::B(false)),
                ("relforcerowsecurity", V::B(false)),
                ("relispopulated", V::B(true)),
                ("relreplident", t("n")),
                ("relispartition", V::B(false)),
            ]);
            if o.view {
                views.push(vec![("schemaname", t(schema)), ("viewname", t(&o.name)), ("viewowner", t("invariant"))]);
            } else {
                listed.push(vec![
                    ("schemaname", t(schema)),
                    ("tablename", t(&o.name)),
                    ("tableowner", t("invariant")),
                    ("hasindexes", V::B(!o.key.is_empty())),
                    ("hasrules", V::B(false)),
                    ("hastriggers", V::B(false)),
                    ("rowsecurity", V::B(false)),
                ]);
            }
            let mut row = vec![("table_type", t(if o.view { "VIEW" } else { "BASE TABLE" })), ("is_insertable_into", t("NO")), ("is_typed", t("NO"))];
            here(&mut row, ["table_catalog", "table_schema", "table_name"]);
            i_tables.push(row);
            let mut describe = |number: i64, about: &Option<String>| {
                if let Some(a) = about {
                    descriptions.push(vec![("objoid", V::O(id)), ("classoid", V::O(1259)), ("objsubid", V::I(number)), ("description", t(a))]);
                }
            };
            describe(0, &o.about);
            for (n, c) in o.columns.iter().enumerate() {
                let n = n as i64 + 1;
                let (ty, modifier) = pg_type(c.field.data_type(), false);
                let needed = o.key.contains(c.field.name());
                describe(n, &c.about);
                attributes.push(vec![
                    ("attrelid", V::O(id)),
                    ("attname", t(c.field.name())),
                    ("atttypid", V::O(ty.oid())),
                    ("attlen", V::I(width(&ty) as i64)),
                    ("attnum", V::I(n)),
                    ("attndims", V::I(0)),
                    ("atttypmod", V::I(modifier as i64)),
                    ("attbyval", V::B(width(&ty) > 0)),
                    ("attnotnull", V::B(needed)),
                    ("atthasdef", V::B(false)),
                    ("atthasmissing", V::B(false)),
                    ("attidentity", t("")),
                    ("attgenerated", t("")),
                    ("attisdropped", V::B(false)),
                    ("attislocal", V::B(true)),
                    ("attinhcount", V::I(0)),
                    ("attcollation", V::O(0)),
                    ("attstorage", t("p")),
                    ("attalign", t("i")),
                ]);
                let mut row = vec![
                    ("column_name", t(c.field.name())),
                    ("ordinal_position", V::I(n)),
                    ("is_nullable", t(if needed { "NO" } else { "YES" })),
                    ("data_type", t(long_name(&ty))),
                    ("udt_catalog", t(database)),
                    ("udt_schema", t("pg_catalog")),
                    ("udt_name", t(ty.name())),
                    ("dtd_identifier", t(n.to_string())),
                    ("is_identity", t("NO")),
                    ("is_generated", t("NEVER")),
                    ("is_updatable", t("NO")),
                    ("is_self_referencing", t("NO")),
                ];
                match ty {
                    Type::NUMERIC if modifier >= 4 => {
                        row.extend([("numeric_precision", V::I(((modifier - 4) >> 16) as i64)), ("numeric_precision_radix", V::I(10)), ("numeric_scale", V::I(((modifier - 4) & 0xffff) as i64))])
                    }
                    Type::INT2 | Type::INT4 | Type::INT8 => row.extend([("numeric_precision", V::I(width(&ty) as i64 * 8)), ("numeric_precision_radix", V::I(2)), ("numeric_scale", V::I(0))]),
                    Type::FLOAT4 => row.extend([("numeric_precision", V::I(24)), ("numeric_precision_radix", V::I(2))]),
                    Type::FLOAT8 => row.extend([("numeric_precision", V::I(53)), ("numeric_precision_radix", V::I(2))]),
                    Type::TIME | Type::TIMESTAMP | Type::TIMESTAMPTZ => row.push(("datetime_precision", V::I(6))),
                    _ => {}
                }
                here(&mut row, ["table_catalog", "table_schema", "table_name"]);
                i_columns.push(row);
            }

            let key_name = format!("{}_pkey", o.name);
            let mut constrain = |name: &str, kind: &str, columns: &[String], to: Option<(usize, Vec<i16>, String)>| {
                let Some(places) = columns.iter().map(|c| place(i, c)).collect::<Option<Vec<_>>>() else { return };
                let cid = oid(&format!("constraint {schema}.{}.{name}", o.name), &mut taken);
                let (target, theirs) = to.as_ref().map_or((0, V::No), |(k, p, _)| (oids[*k], V::L(p.clone())));
                constraints.push(vec![
                    ("oid", V::O(cid)),
                    ("conname", t(name)),
                    ("connamespace", V::O(schema_oid(schema))),
                    ("contype", t(kind)),
                    ("condeferrable", V::B(false)),
                    ("condeferred", V::B(false)),
                    ("convalidated", V::B(true)),
                    ("conrelid", V::O(id)),
                    ("contypid", V::O(0)),
                    ("conindid", V::O(0)),
                    ("conparentid", V::O(0)),
                    ("confrelid", V::O(target)),
                    ("confupdtype", t("a")),
                    ("confdeltype", t("a")),
                    ("confmatchtype", t("s")),
                    ("conkey", V::L(places.clone())),
                    ("confkey", theirs),
                ]);
                if kind == "p" {
                    indexes.push(vec![
                        ("indexrelid", V::O(cid)),
                        ("indrelid", V::O(id)),
                        ("indnatts", V::I(places.len() as i64)),
                        ("indnkeyatts", V::I(places.len() as i64)),
                        ("indisunique", V::B(true)),
                        ("indisprimary", V::B(true)),
                        ("indisexclusion", V::B(false)),
                        ("indimmediate", V::B(true)),
                        ("indisclustered", V::B(false)),
                        ("indisvalid", V::B(true)),
                        ("indisready", V::B(true)),
                        ("indislive", V::B(true)),
                        ("indkey", V::L(places)),
                    ]);
                }
                let mut row = vec![
                    ("constraint_catalog", t(database)),
                    ("constraint_schema", t(schema)),
                    ("constraint_name", t(name)),
                    ("constraint_type", t(if kind == "p" { "PRIMARY KEY" } else { "FOREIGN KEY" })),
                    ("is_deferrable", t("NO")),
                    ("initially_deferred", t("NO")),
                    ("enforced", t("YES")),
                ];
                here(&mut row, ["table_catalog", "table_schema", "table_name"]);
                i_constraints.push(row);
                for (n, c) in columns.iter().enumerate() {
                    let mut row =
                        vec![("constraint_catalog", t(database)), ("constraint_schema", t(schema)), ("constraint_name", t(name)), ("column_name", t(c)), ("ordinal_position", V::I(n as i64 + 1))];
                    if let Some((_, p, _)) = &to {
                        row.push(("position_in_unique_constraint", V::I(p[n] as i64)))
                    }
                    here(&mut row, ["table_catalog", "table_schema", "table_name"]);
                    i_keys.push(row);
                    let mut row = vec![("constraint_catalog", t(database)), ("constraint_schema", t(schema)), ("constraint_name", t(name)), ("column_name", t(c))];
                    here(&mut row, ["table_catalog", "table_schema", "table_name"]);
                    i_uses.push(row);
                }
                if let Some((k, _, unique)) = &to {
                    i_referential.push(vec![
                        ("constraint_catalog", t(database)),
                        ("constraint_schema", t(schema)),
                        ("constraint_name", t(name)),
                        ("unique_constraint_catalog", t(database)),
                        ("unique_constraint_schema", t(&all[*k].0)),
                        ("unique_constraint_name", t(unique)),
                        ("match_option", t("NONE")),
                        ("update_rule", t("NO ACTION")),
                        ("delete_rule", t("NO ACTION")),
                    ]);
                }
            };
            if !o.key.is_empty() {
                constrain(&key_name, "p", &o.key, None);
            }
            for r in &o.refers {
                let Some(&k) = by_sql.get(r.to.as_str()) else { continue };
                // A foreign key leads to the whole key of the other table, in its order.
                let (target, mut pairs) = (&all[k].1, r.pairs.clone());
                pairs.sort_by_key(|p| target.key.iter().position(|c| *c == p.1));
                if !pairs.iter().map(|p| &p.1).eq(&target.key) {
                    continue;
                }
                let Some(theirs) = pairs.iter().map(|p| place(k, &p.1)).collect::<Option<Vec<_>>>() else { continue };
                let columns: Vec<String> = pairs.into_iter().map(|p| p.0).collect();
                constrain(&format!("{}_{}_{}_fkey", o.name, columns.join("_"), target.name), "f", &columns, Some((k, theirs, format!("{}_pkey", target.name))));
            }
        }

        let mut types = vec![];
        for (o, name, kind, array) in TYPES {
            let ty = Type::from_oid(o).unwrap_or(Type::TEXT);
            for (o, name, length, category, of, array, receive) in
                [(o, name.to_string(), width(&ty) as i64, kind.to_string(), 0, array, 0), (array, format!("_{name}"), -1, "A".into(), o, 0, ARRAY_RECV)]
            {
                types.push(vec![
                    ("oid", V::O(o)),
                    ("typname", t(name)),
                    ("typnamespace", V::O(PG_CATALOG)),
                    ("typowner", V::O(OWNER)),
                    ("typlen", V::I(length)),
                    ("typbyval", V::B(length > 0)),
                    ("typtype", t("b")),
                    ("typcategory", t(category)),
                    ("typispreferred", V::B(false)),
                    ("typisdefined", V::B(true)),
                    ("typdelim", t(",")),
                    ("typrelid", V::O(0)),
                    ("typelem", V::O(of)),
                    ("typarray", V::O(array)),
                    ("typinput", V::O(0)),
                    ("typoutput", V::O(0)),
                    ("typreceive", V::O(receive)),
                    ("typsend", V::O(0)),
                    ("typnotnull", V::B(false)),
                    ("typbasetype", V::O(0)),
                    ("typtypmod", V::I(-1)),
                    ("typndims", V::I(0)),
                    ("typcollation", V::O(0)),
                ]);
            }
        }
        let settings = super::SETTINGS.iter().map(|(n, v)| vec![("name", t(*n)), ("setting", t(*v))]).collect();
        let role = || {
            vec![
                ("oid", V::O(OWNER)),
                ("rolname", t("invariant")),
                ("rolsuper", V::B(false)),
                ("rolinherit", V::B(true)),
                ("rolcreaterole", V::B(false)),
                ("rolcreatedb", V::B(false)),
                ("rolcanlogin", V::B(true)),
                ("rolreplication", V::B(false)),
                ("rolconnlimit", V::I(-1)),
                ("rolbypassrls", V::B(false)),
            ]
        };

        let catalog = MemorySchemaProvider::new();
        for (name, columns, rows) in [
            ("pg_namespace", "oid:o nspname nspowner:o nspacl", schemas.iter().map(|(s, o)| vec![("oid", V::O(*o)), ("nspname", t(s)), ("nspowner", V::O(OWNER))]).collect()),
            (
                "pg_class",
                "oid:o relname relnamespace:o reltype:o reloftype:o relowner:o relam:o relfilenode:o reltablespace:o relpages:i reltuples:f reltoastrelid:o relhasindex:b relisshared:b relpersistence relkind relnatts:s relchecks:s relhasrules:b relhastriggers:b relhassubclass:b relrowsecurity:b relforcerowsecurity:b relispopulated:b relreplident relispartition:b relacl reloptions relpartbound",
                classes,
            ),
            (
                "pg_attribute",
                "attrelid:o attname atttypid:o attlen:s attnum:s attndims:s atttypmod:i attbyval:b attnotnull:b atthasdef:b atthasmissing:b attidentity attgenerated attisdropped:b attislocal:b attinhcount:s attcollation:o attstorage attalign attacl attoptions attfdwoptions",
                attributes,
            ),
            (
                "pg_type",
                "oid:o typname typnamespace:o typowner:o typlen:s typbyval:b typtype typcategory typispreferred:b typisdefined:b typdelim typrelid:o typelem:o typarray:o typinput:o typoutput:o typreceive:o typsend:o typnotnull:b typbasetype:o typtypmod:i typndims:i typcollation:o typdefault typacl",
                types,
            ),
            (
                "pg_constraint",
                "oid:o conname connamespace:o contype condeferrable:b condeferred:b convalidated:b conrelid:o contypid:o conindid:o conparentid:o confrelid:o confupdtype confdeltype confmatchtype conkey:l confkey:l conbin",
                constraints,
            ),
            (
                "pg_index",
                "indexrelid:o indrelid:o indnatts:s indnkeyatts:s indisunique:b indisprimary:b indisexclusion:b indimmediate:b indisclustered:b indisvalid:b indisready:b indislive:b indkey:l indoption:l indpred indexprs",
                indexes,
            ),
            ("pg_description", "objoid:o classoid:o objsubid:i description", descriptions),
            ("pg_tables", "schemaname tablename tableowner tablespace hasindexes:b hasrules:b hastriggers:b rowsecurity:b", listed),
            ("pg_views", "schemaname viewname viewowner definition", views),
            (
                "pg_database",
                "oid:o datname datdba:o encoding:i datcollate datctype datistemplate:b datallowconn:b datconnlimit:i dattablespace:o datacl",
                databases
                    .iter()
                    .map(|d| {
                        vec![
                            ("oid", V::O(oid(&format!("database {d}"), &mut HashSet::new()))),
                            ("datname", t(d)),
                            ("datdba", V::O(OWNER)),
                            ("encoding", V::I(6)),
                            ("datcollate", t("C")),
                            ("datctype", t("C")),
                            ("datistemplate", V::B(false)),
                            ("datallowconn", V::B(true)),
                            ("datconnlimit", V::I(-1)),
                            ("dattablespace", V::O(1663)),
                        ]
                    })
                    .collect(),
            ),
            ("pg_roles", "oid:o rolname rolsuper:b rolinherit:b rolcreaterole:b rolcreatedb:b rolcanlogin:b rolreplication:b rolconnlimit:i rolbypassrls:b rolvaliduntil rolconfig", vec![role()]),
            ("pg_user", "usename usesysid:o usesuper:b", vec![vec![("usename", t("invariant")), ("usesysid", V::O(OWNER)), ("usesuper", V::B(false))]]),
            ("pg_settings", "name setting unit category short_desc", settings),
            (
                "pg_proc",
                "oid:o proname pronamespace:o proowner:o prolang:o prokind prorettype:o pronargs:s proargtypes proargnames proargmodes proretset:b prosrc",
                vec![vec![("oid", V::O(ARRAY_RECV)), ("proname", t("array_recv")), ("pronamespace", V::O(PG_CATALOG)), ("prokind", t("f")), ("proretset", V::B(false))]],
            ),
            ("pg_am", "oid:o amname amtype", vec![vec![("oid", V::O(403)), ("amname", t("btree")), ("amtype", t("i"))]]),
            ("pg_tablespace", "oid:o spcname spcowner:o", vec![vec![("oid", V::O(1663)), ("spcname", t("pg_default")), ("spcowner", V::O(OWNER))]]),
            ("pg_language", "oid:o lanname", vec![]),
            ("pg_range", "rngtypid:o rngsubtype:o rngmultitypid:o rngcollation:o", vec![]),
            ("pg_enum", "oid:o enumtypid:o enumsortorder:f enumlabel", vec![]),
            ("pg_attrdef", "oid:o adrelid:o adnum:s adbin", vec![]),
            ("pg_inherits", "inhrelid:o inhparent:o inhseqno:i", vec![]),
            ("pg_depend", "classid:o objid:o objsubid:i refclassid:o refobjid:o refobjsubid:i deptype", vec![]),
            ("pg_shdescription", "objoid:o classoid:o description", vec![]),
            ("pg_collation", "oid:o collname collnamespace:o", vec![]),
            ("pg_extension", "oid:o extname extnamespace:o extversion", vec![]),
            ("pg_trigger", "oid:o tgrelid:o tgname tgisinternal:b", vec![]),
            ("pg_rewrite", "oid:o rulename ev_class:o", vec![]),
            ("pg_policy", "oid:o polname polrelid:o", vec![]),
            ("pg_sequence", "seqrelid:o seqtypid:o", vec![]),
            ("pg_matviews", "schemaname matviewname matviewowner definition ispopulated:b", vec![]),
            ("pg_partitioned_table", "partrelid:o partstrat partnatts:s", vec![]),
            ("pg_foreign_table", "ftrelid:o ftserver:o ftoptions", vec![]),
            ("pg_foreign_server", "oid:o srvname srvowner:o srvfdw:o", vec![]),
            ("pg_stat_user_tables", "relid:o schemaname relname n_live_tup:i", vec![]),
            ("pg_stat_activity", "pid:i datname usename state query", vec![]),
        ] {
            catalog.register_table(name.into(), table(columns, rows)?)?;
        }

        let information = MemorySchemaProvider::new();
        let i_views = all
            .iter()
            .filter(|x| x.1.view)
            .map(|(s, o)| vec![("table_catalog", t(database)), ("table_schema", t(s)), ("table_name", t(&o.name)), ("check_option", t("NONE")), ("is_updatable", t("NO"))])
            .collect();
        for (name, columns, rows) in [
            ("tables", "table_catalog table_schema table_name table_type is_insertable_into is_typed self_referencing_column_name reference_generation commit_action", i_tables),
            (
                "columns",
                "table_catalog table_schema table_name column_name ordinal_position:i column_default is_nullable data_type character_maximum_length:i character_octet_length:i numeric_precision:i numeric_precision_radix:i numeric_scale:i datetime_precision:i interval_type character_set_catalog character_set_schema character_set_name collation_catalog collation_schema collation_name domain_catalog domain_schema domain_name udt_catalog udt_schema udt_name dtd_identifier is_self_referencing is_identity identity_generation is_generated generation_expression is_updatable",
                i_columns,
            ),
            ("schemata", "catalog_name schema_name schema_owner", schemas.iter().map(|(s, _)| vec![("catalog_name", t(database)), ("schema_name", t(s)), ("schema_owner", t("invariant"))]).collect()),
            ("views", "table_catalog table_schema table_name view_definition check_option is_updatable", i_views),
            (
                "table_constraints",
                "constraint_catalog constraint_schema constraint_name table_catalog table_schema table_name constraint_type is_deferrable initially_deferred enforced",
                i_constraints,
            ),
            ("key_column_usage", "constraint_catalog constraint_schema constraint_name table_catalog table_schema table_name column_name ordinal_position:i position_in_unique_constraint:i", i_keys),
            ("constraint_column_usage", "table_catalog table_schema table_name column_name constraint_catalog constraint_schema constraint_name", i_uses),
            (
                "referential_constraints",
                "constraint_catalog constraint_schema constraint_name unique_constraint_catalog unique_constraint_schema unique_constraint_name match_option update_rule delete_rule",
                i_referential,
            ),
            ("character_sets", "character_set_catalog character_set_schema character_set_name default_collate_name", vec![vec![("character_set_name", t("UTF8"))]]),
            ("routines", "specific_catalog specific_schema specific_name routine_catalog routine_schema routine_name routine_type data_type", vec![]),
            ("parameters", "specific_catalog specific_schema specific_name ordinal_position:i parameter_mode parameter_name data_type", vec![]),
        ] {
            information.register_table(name.into(), table(columns, rows)?)?;
        }

        let ctx = SessionContext::new_with_config(SessionConfig::new().with_information_schema(false).with_default_catalog_and_schema(database, "pg_catalog").with_target_partitions(1));
        let provider = MemoryCatalogProvider::new();
        provider.register_schema("pg_catalog", Arc::new(catalog))?;
        provider.register_schema("information_schema", Arc::new(information))?;
        ctx.register_catalog(database, Arc::new(provider));
        let tables: Vec<Table> = all.iter().map(|(s, o)| Table { schema: s.clone(), name: o.name.clone(), sql: o.sql.clone() }).collect();
        let names: Vec<(u32, String, String)> = all.iter().zip(&oids).map(|((s, o), id)| (*id, s.clone(), o.name.clone())).collect();
        functions(&ctx, database, names, schemas);
        Ok(Catalog { tables, ctx })
    }

    /// Whether this names a table of the catalog.
    pub fn describes(&self, parts: &[&str]) -> bool {
        match parts {
            [.., s, _] => ["pg_catalog", "information_schema"].iter().any(|x| s.eq_ignore_ascii_case(x)),
            [one] => {
                let one = one.to_ascii_lowercase();
                one.starts_with("pg_") && self.ctx.table_provider_exists(&one)
            }
            [] => false,
        }
    }

    /// The query as the tables here can answer it.
    pub async fn plan(&self, mut statement: ast::Statement, user: &str) -> Result<datafusion::dataframe::DataFrame> {
        understand(&mut statement, user);
        let plan = self.ctx.state().statement_to_plan(datafusion::sql::parser::Statement::Statement(Box::new(statement))).await?;
        datafusion::execution::context::SQLOptions::new().with_allow_ddl(false).with_allow_dml(false).with_allow_statements(false).verify_plan(&plan)?;
        Ok(datafusion::dataframe::DataFrame::new(self.ctx.state(), plan))
    }
}

trait Exists {
    fn table_provider_exists(&self, name: &str) -> bool;
}
impl Exists for SessionContext {
    fn table_provider_exists(&self, name: &str) -> bool {
        self.catalog_names().iter().filter_map(|c| self.catalog(c)?.schema("pg_catalog")).any(|s| s.table_exist(name))
    }
}

fn call(name: &str, argument: Option<Expr>) -> Expr {
    let args = argument.into_iter().map(|a| ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(a))).collect();
    Expr::Function(ast::Function {
        name: ast::ObjectName(vec![ObjectNamePart::Identifier(Ident::new(name))]),
        uses_odbc_syntax: false,
        parameters: ast::FunctionArguments::None,
        args: ast::FunctionArguments::List(ast::FunctionArgumentList { duplicate_treatment: None, args, clauses: vec![] }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: vec![],
    })
}

/// Tables that are always empty here. A subquery over them has no value.
const EMPTY: [&str; 6] = ["pg_attrdef", "pg_range", "pg_enum", "pg_inherits", "pg_collation", "pg_policy"];

fn reads_nothing(s: &ast::Select) -> bool {
    !s.from.is_empty()
        && s.from.iter().any(|f| f.joins.is_empty() && matches!(&f.relation, ast::TableFactor::Table { name, .. } if name.0.last().is_some_and(|n| EMPTY.contains(&n.to_string().as_str()))))
        && !s.projection.iter().any(|p| p.to_string().to_ascii_lowercase().contains("count("))
}

/// Says in plain SQL what PostgreSQL has its own words for.
fn understand(statement: &mut ast::Statement, user: &str) {
    let _: ControlFlow<()> = visit_relations_mut(statement, |r| {
        // Folded as an unquoted name would be: Power BI writes INFORMATION_SCHEMA.
        for p in &mut r.0 {
            if let ObjectNamePart::Identifier(i) = p {
                *i = Ident::new(i.value.to_ascii_lowercase())
            }
        }
        ControlFlow::Continue(())
    });
    let _: ControlFlow<()> = visit_expressions_mut(statement, |e| {
        let text = |s: &str| Expr::Value(ast::Value::SingleQuotedString(s.into()).into());
        let word = match e {
            Expr::Identifier(i) if i.quote_style.is_none() => Some(i.value.to_ascii_lowercase()),
            Expr::Function(f) => {
                if f.name.0.len() == 2 && f.name.0[0].to_string().eq_ignore_ascii_case("pg_catalog") {
                    f.name.0.remove(0);
                }
                (f.name.0.len() == 1).then(|| f.name.to_string().to_ascii_lowercase())
            }
            _ => None,
        };
        match word.as_deref() {
            Some("current_user" | "session_user" | "current_role" | "user") => {
                *e = text(user);
                return ControlFlow::Continue(());
            }
            Some(w @ ("current_catalog" | "current_schema")) if !matches!(e, Expr::Function(f) if !matches!(f.args, ast::FunctionArguments::None)) => {
                *e = call(if w == "current_catalog" { "current_database" } else { w }, None);
                return ControlFlow::Continue(());
            }
            _ => {}
        }
        let new = match e {
            Expr::Collate { expr, .. } => Some((**expr).clone()),
            Expr::BinaryOp { op, .. } => {
                if let ast::BinaryOperator::PGCustomBinaryOperator(names) = op {
                    use ast::BinaryOperator as B;
                    if let Some(o) = match names.last().map(String::as_str) {
                        Some("~") => Some(B::PGRegexMatch),
                        Some("~*") => Some(B::PGRegexIMatch),
                        Some("!~") => Some(B::PGRegexNotMatch),
                        Some("!~*") => Some(B::PGRegexNotIMatch),
                        Some("=") => Some(B::Eq),
                        Some("<>") => Some(B::NotEq),
                        _ => None,
                    } {
                        *op = o;
                    }
                }
                None
            }
            Expr::Cast { expr, data_type, .. } => {
                let name = data_type.to_string().to_ascii_lowercase().replace('"', "");
                let name = name.rsplit('.').next().unwrap_or_default().to_string();
                let written = matches!(&**expr, Expr::Value(_));
                match name.as_str() {
                    "regclass" | "regproc" | "regtype" | "regnamespace" if written => Some(call(&format!("to_{name}"), Some((**expr).clone()))),
                    "regclass" => Some(call("regclass_name", Some((**expr).clone()))),
                    "regproc" | "regtype" | "regnamespace" => Some((**expr).clone()),
                    "oid" | "xid" if written => {
                        *data_type = ast::DataType::BigInt(None);
                        None
                    }
                    "oid" | "xid" | "int2vector" | "oidvector" => Some((**expr).clone()),
                    "name" | "char" | "bpchar" | "citext" | "sql_identifier" | "character_data" | "yes_or_no" => {
                        *data_type = ast::DataType::Text;
                        None
                    }
                    "cardinal_number" => {
                        *data_type = ast::DataType::Integer(None);
                        None
                    }
                    _ => None,
                }
            }
            Expr::Subquery(q) if matches!(&*q.body, SetExpr::Select(s) if reads_nothing(s)) => Some(Expr::Value(ast::Value::Null.into())),
            // One value for each row outside is taken from at most one row inside.
            Expr::Subquery(q) => {
                if let SetExpr::Select(s) = &mut *q.body
                    && let [ast::SelectItem::UnnamedExpr(x) | ast::SelectItem::ExprWithAlias { expr: x, .. }] = s.projection.as_mut_slice()
                    && !matches!(x, Expr::Function(f) if ["max", "min", "sum", "count", "avg", "string_agg", "array_agg", "bool_or", "bool_and"].contains(&f.name.to_string().to_ascii_lowercase().as_str()))
                    && !s.from.is_empty()
                {
                    *x = call("max", Some(x.clone()));
                    q.limit_clause = None;
                    q.order_by = None;
                }
                None
            }
            _ => None,
        };
        if let Some(n) = new {
            *e = n
        }
        ControlFlow::Continue(())
    });
}

type Body = Arc<dyn Fn(&[ScalarValue]) -> ScalarValue + Send + Sync>;

/// A function of PostgreSQL that is calculated value by value.
struct Say {
    name: String,
    signature: Signature,
    gives: DataType,
    body: Body,
}

impl std::fmt::Debug for Say {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}
impl PartialEq for Say {
    fn eq(&self, o: &Say) -> bool {
        self.name == o.name
    }
}
impl Eq for Say {}
impl std::hash::Hash for Say {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.name.hash(h)
    }
}

impl ScalarUDFImpl for Say {
    fn name(&self) -> &str {
        &self.name
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _: &[DataType]) -> datafusion::error::Result<DataType> {
        Ok(self.gives.clone())
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> datafusion::error::Result<ColumnarValue> {
        if args.args.iter().all(|a| matches!(a, ColumnarValue::Scalar(_))) {
            let given: Vec<ScalarValue> = args.args.into_iter().filter_map(|a| if let ColumnarValue::Scalar(s) = a { Some(s) } else { None }).collect();
            return Ok(ColumnarValue::Scalar((self.body)(&given)));
        }
        let arrays = ColumnarValue::values_to_arrays(&args.args)?;
        let rows = (0..args.number_rows)
            .map(|i| Ok((self.body)(&arrays.iter().map(|a| ScalarValue::try_from_array(a, i)).collect::<datafusion::error::Result<Vec<_>>>()?)))
            .collect::<datafusion::error::Result<Vec<_>>>()?;
        Ok(ColumnarValue::Array(if rows.is_empty() { new_empty_array(&self.gives) } else { ScalarValue::iter_to_array(rows)? }))
    }
}

fn whole(v: Option<&ScalarValue>) -> Option<i64> {
    match v?.cast_to(&DataType::Int64).ok()? {
        ScalarValue::Int64(n) => n,
        _ => None,
    }
}

fn string(v: Option<&ScalarValue>) -> Option<String> {
    match v?.cast_to(&DataType::Utf8).ok()? {
        ScalarValue::Utf8(s) => s,
        _ => None,
    }
}

fn functions(ctx: &SessionContext, database: &str, names: Vec<(u32, String, String)>, schemas: Vec<(String, u32)>) {
    use DataType::{Boolean, Int32, Int64, UInt32, Utf8};
    let add = |name: &str, gives: DataType, body: Body| {
        let signature = Signature::one_of(vec![TypeSignature::Nullary, TypeSignature::VariadicAny], Volatility::Stable);
        ctx.register_udf(ScalarUDF::new_from_impl(Say { name: name.into(), signature, gives, body }));
    };
    let say = |s: String| -> Body { Arc::new(move |_| ScalarValue::Utf8(Some(s.clone()))) };
    add("version", Utf8, say(format!("PostgreSQL {VERSION} (Invariant {}, read-only)", env!("CARGO_PKG_VERSION"))));
    add("current_database", Utf8, say(database.into()));
    add("current_schema", Utf8, say("public".into()));
    add("pg_get_userbyid", Utf8, say("invariant".into()));
    add("pg_encoding_to_char", Utf8, say("UTF8".into()));
    let list = ScalarValue::List(ScalarValue::new_list_nullable(&[ScalarValue::from("pg_catalog"), ScalarValue::from("public")], &Utf8));
    add("current_schemas", list.data_type(), Arc::new(move |_| list.clone()));
    for name in ["pg_table_is_visible", "pg_type_is_visible", "pg_function_is_visible", "has_schema_privilege", "has_database_privilege"] {
        add(name, Boolean, Arc::new(|_| ScalarValue::Boolean(Some(true))));
    }
    for name in ["has_table_privilege", "has_any_column_privilege", "has_column_privilege"] {
        // Nothing but reading is possible.
        add(name, Boolean, Arc::new(|a| ScalarValue::Boolean(Some(string(a.last()).is_none_or(|p| p.to_ascii_uppercase().contains("SELECT"))))));
    }
    for name in ["pg_is_in_recovery", "pg_is_other_temp_schema"] {
        add(name, Boolean, Arc::new(|_| ScalarValue::Boolean(Some(false))));
    }
    for name in [
        "pg_get_expr",
        "pg_get_viewdef",
        "pg_get_constraintdef",
        "pg_get_indexdef",
        "pg_get_partkeydef",
        "pg_get_functiondef",
        "shobj_description",
        "obj_description",
        "col_description",
        "pg_get_serial_sequence",
    ] {
        add(name, Utf8, Arc::new(|_| ScalarValue::Utf8(None)));
    }
    for name in ["pg_relation_size", "pg_total_relation_size", "pg_table_size", "txid_current"] {
        add(name, Int64, Arc::new(|_| ScalarValue::Int64(Some(0))));
    }
    add("pg_backend_pid", Int32, Arc::new(|_| ScalarValue::Int32(Some(1))));
    add("pg_my_temp_schema", UInt32, Arc::new(|_| ScalarValue::UInt32(Some(0))));
    add("set_config", Utf8, Arc::new(|a| ScalarValue::Utf8(string(a.get(1)))));
    add("current_setting", Utf8, Arc::new(|a| ScalarValue::Utf8(string(a.first()).map(|n| super::setting(&n)))));
    add(
        "quote_ident",
        Utf8,
        Arc::new(|a| {
            ScalarValue::Utf8(string(a.first()).map(|n| {
                let plain = n.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
                if plain { n } else { format!("\"{}\"", n.replace('"', "\"\"")) }
            }))
        }),
    );
    add("format_type", Utf8, Arc::new(|a| ScalarValue::Utf8(whole(a.first()).map(|o| format_type(o, whole(a.get(1)))))));

    let names = Arc::new(names);
    let all = names.clone();
    add("regclass_name", Utf8, Arc::new(move |a| ScalarValue::Utf8(whole(a.first()).map(|o| all.iter().find(|n| n.0 as i64 == o).map_or(o.to_string(), |n| format!("{}.{}", n.1, n.2))))));
    add(
        "to_regclass",
        UInt32,
        Arc::new(move |a| {
            ScalarValue::UInt32(string(a.first()).and_then(|n| {
                let parts = parts(&n);
                let known = [("pg_class", 1259), ("pg_type", 1247), ("pg_proc", 1255), ("pg_namespace", 2615), ("pg_constraint", 2606), ("pg_attribute", 1249), ("pg_database", 1262)];
                let last = parts.last()?;
                known.iter().find(|k| k.0 == last).map(|k| k.1).or_else(|| names.iter().find(|x| x.2 == *last && (parts.len() < 2 || x.1 == parts[parts.len() - 2])).map(|x| x.0))
            }))
        }),
    );
    add(
        "to_regtype",
        UInt32,
        Arc::new(|a| ScalarValue::UInt32(string(a.first()).and_then(|n| TYPES.iter().find(|x| x.1 == n || Type::from_oid(x.0).is_some_and(|y| long_name(&y) == n)).map(|x| x.0)))),
    );
    add("to_regproc", UInt32, Arc::new(|_| ScalarValue::UInt32(None)));
    add("to_regnamespace", UInt32, Arc::new(move |a| ScalarValue::UInt32(string(a.first()).and_then(|n| schemas.iter().find(|s| Some(&s.0) == parts(&n).last()).map(|s| s.1)))));
}

/// The parts of a name such as `sales."Order Items"`.
fn parts(name: &str) -> Vec<String> {
    let (mut out, mut part, mut quoted, mut chars) = (vec![], String::new(), false, name.chars().peekable());
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                part.push('"')
            }
            '"' => quoted = !quoted,
            '.' if !quoted => out.push(std::mem::take(&mut part)),
            c if quoted => part.push(c),
            c => part.extend(c.to_lowercase()),
        }
    }
    out.push(part);
    out
}

pub fn explained(e: datafusion::error::DataFusionError) -> anyhow::Error {
    anyhow!("{}", e.to_string().trim_start_matches("Error during planning: "))
}
