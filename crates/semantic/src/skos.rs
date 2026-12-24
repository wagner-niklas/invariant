//! SKOS Reference integrity conditions on the union of published data graphs.

use crate::shacl::{After, is_validation_data};
use crate::store::Changeset;
use anyhow::{Result, bail};
use invariant_core::vocab::{self, Iris, rdf, rdfs};
use oxigraph::model::{GraphName, NamedNode, NamedOrBlankNode, Term};
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::{StorageError, Store, Transaction};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

const PREFIXES: &str = "PREFIX skos: <http://www.w3.org/2004/02/skos/core#>
    PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>";
// Both are distinct subqueries: joined as they are, every entry of a list would be compared with
// every statement that places an entry in one.
// `@in` limits a check to what a change can affect, where that is known.
const CONCEPT: &str = "{ SELECT DISTINCT ?focus WHERE {
    { @in ?focus a/rdfs:subClassOf* skos:Concept }
    UNION { @in ?focus (skos:topConceptOf|^skos:hasTopConcept) ?scheme }
    UNION { @in
        VALUES ?relation { skos:semanticRelation skos:broader skos:narrower skos:broaderTransitive
            skos:narrowerTransitive skos:related skos:mappingRelation skos:closeMatch skos:exactMatch
            skos:broadMatch skos:narrowMatch skos:relatedMatch }
        { ?focus ?relation ?neighbour } UNION { ?neighbour ?relation ?focus }
    }
} }";
const SCHEME: &str = "{ SELECT DISTINCT ?focus WHERE {
    { @in ?focus a/rdfs:subClassOf* skos:ConceptScheme }
    UNION { @in ?focus (skos:hasTopConcept|^skos:topConceptOf|^skos:inScheme) ?member }
} }";

const CHECKS: [(&str, &str, &str); 6] = [
    ("S9", "A concept scheme and a concept are disjoint classes.", "@scheme @concept"),
    (
        "S13",
        "A resource uses the same RDF value for two different SKOS label properties.",
        "@in VALUES (?p ?q) {
            (skos:prefLabel skos:altLabel) (skos:prefLabel skos:hiddenLabel)
            (skos:altLabel skos:hiddenLabel)
         } ?focus ?p ?a ; ?q ?a . BIND(?p AS ?b) BIND(?q AS ?c)",
    ),
    (
        "S14",
        "A resource has more than one preferred label in the same language.",
        "@in ?focus skos:prefLabel ?a, ?b .
         FILTER(isLiteral(?a) && isLiteral(?b) && LANG(?a) != '' &&
            LANG(?a) = LANG(?b) && STR(?a) < STR(?b))",
    ),
    (
        "S27",
        "A related link conflicts with the direct or transitive hierarchy.",
        "?focus (skos:related|^skos:related|skos:relatedMatch|^skos:relatedMatch) ?a .
         ?focus (skos:broader|^skos:narrower|skos:broaderTransitive|^skos:narrowerTransitive|skos:broadMatch|^skos:narrowMatch)+ ?a .",
    ),
    (
        "S37",
        "A collection is disjoint with concepts and concept schemes.",
        "{ { @in ?focus a/rdfs:subClassOf* ?collection . VALUES ?collection { skos:Collection skos:OrderedCollection } }
           UNION { @in ?focus (skos:member|skos:memberList) ?item } }
         { { @concept BIND(skos:Concept AS ?a) } UNION { @scheme BIND(skos:ConceptScheme AS ?a) } }",
    ),
    (
        "S46",
        "An exact match conflicts with a hierarchical or associative mapping.",
        "?focus (skos:exactMatch|^skos:exactMatch)+ ?a .
         ?focus (skos:broadMatch|^skos:broadMatch|skos:narrowMatch|^skos:narrowMatch|skos:relatedMatch|^skos:relatedMatch) ?a .",
    ),
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct SkosViolation {
    pub condition: &'static str,
    pub focus: String,
    pub related: Vec<String>,
    pub message: &'static str,
}

#[derive(Debug)]
pub struct SkosFailure(pub Vec<SkosViolation>);

impl std::fmt::Display for SkosFailure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(first) = self.0.first() { write!(out, "SKOS {} at {}: {}", first.condition, first.focus, first.message) } else { write!(out, "SKOS validation failed") }
    }
}

impl std::error::Error for SkosFailure {}

fn validate<'a>(graphs: Vec<GraphName>, scope: &Scope, mut query: impl FnMut(&str, Vec<GraphName>) -> Result<QueryResults<'a>>) -> Result<BTreeSet<SkosViolation>> {
    let mut violations = BTreeSet::new();
    for (condition, message, pattern) in CHECKS {
        let Some(only) = scope.of(condition) else { continue };
        let pattern = pattern.replace("@concept", CONCEPT).replace("@scheme", SCHEME).replace("@in", &only);
        let select = format!("{PREFIXES} SELECT DISTINCT ?focus ?a ?b ?c WHERE {{ {pattern} }}");
        let QueryResults::Solutions(rows) = query(&select, graphs.clone())? else {
            bail!("SKOS validation query did not produce bindings");
        };
        for row in rows {
            let row = row?;
            let focus = row.get("focus").ok_or_else(|| anyhow::anyhow!("SKOS validation result has no focus"))?;
            violations.insert(SkosViolation { condition, focus: focus.to_string(), related: ["a", "b", "c"].iter().filter_map(|name| row.get(*name).map(ToString::to_string)).collect(), message });
        }
    }
    Ok(violations)
}

/// Which conditions a change can break, and for which resources.
///
/// All six say what must not be there together, so only added statements can break one, and only
/// where a statement it looks at is added.
enum Scope {
    Everything,
    /// Resources by group of conditions; a hierarchy is always followed from everywhere.
    Change {
        placed: Option<BTreeSet<String>>,
        labelled: Option<BTreeSet<String>>,
        related: bool,
        matched: bool,
    },
}

/// With more resources than this in a change, checking everything is as fast.
const MANY: usize = 2000;

impl Scope {
    fn of_change(store: &Store, iris: &Iris, changes: &Changeset) -> Scope {
        let after = After::new(store, changes);
        let ours = |c: &NamedNode| c.as_str().strip_prefix(vocab::SKOS).is_some_and(|l| ["Concept", "ConceptScheme", "Collection", "OrderedCollection"].contains(&l));
        let mut classes: HashMap<&NamedNode, bool> = HashMap::new();
        let mut is_ours = |c| *classes.entry(c).or_insert_with(|| after.below(c, &ours));
        let (mut placed, mut labelled) = (BTreeSet::new(), BTreeSet::new());
        let (mut related, mut matched) = (false, false);
        for q in changes.added.iter().filter(|q| is_validation_data(iris, &q.graph_name)) {
            let mut both = false;
            match (q.predicate.as_ref(), q.predicate.as_str().strip_prefix(vocab::SKOS)) {
                (rdf::TYPE, _) => {
                    if !matches!(&q.object, Term::NamedNode(c) if is_ours(c)) {
                        continue;
                    }
                }
                (rdfs::SUBCLASSOF, _) => {
                    if matches!(&q.object, Term::NamedNode(c) if is_ours(c)) {
                        return Scope::Everything;
                    }
                    continue;
                }
                (_, Some("prefLabel" | "altLabel" | "hiddenLabel")) => {
                    labelled.insert(q.subject.to_string());
                    continue;
                }
                (_, Some(link)) => {
                    let link_between = [
                        "semanticRelation",
                        "broader",
                        "narrower",
                        "broaderTransitive",
                        "narrowerTransitive",
                        "related",
                        "mappingRelation",
                        "closeMatch",
                        "exactMatch",
                        "broadMatch",
                        "narrowMatch",
                        "relatedMatch",
                    ]
                    .contains(&link);
                    if !link_between && !["topConceptOf", "hasTopConcept", "inScheme", "member", "memberList"].contains(&link) {
                        continue;
                    }
                    related |= link_between && !["closeMatch", "exactMatch", "semanticRelation", "mappingRelation"].contains(&link);
                    matched |= ["exactMatch", "broadMatch", "narrowMatch", "relatedMatch"].contains(&link);
                    both = true;
                }
                _ => continue,
            }
            placed.insert(q.subject.to_string());
            if both {
                placed.insert(q.object.to_string());
            }
        }
        // A blank node cannot be named in a query.
        let named = |set: BTreeSet<String>| if set.len() > MANY || set.iter().any(|s| !s.starts_with('<')) { None } else { Some(set) };
        Scope::Change { placed: named(placed), labelled: named(labelled), related, matched }
    }

    /// The part of the query that limits a condition, or `None` when it cannot be broken.
    fn of(&self, condition: &str) -> Option<String> {
        let Scope::Change { placed, labelled, related, matched } = self else { return Some(String::new()) };
        let only = match condition {
            "S13" | "S14" => labelled,
            "S27" => return related.then(String::new),
            "S46" => return matched.then(String::new),
            _ => placed,
        };
        let Some(only) = only else { return Some(String::new()) };
        (!only.is_empty()).then(|| format!("VALUES ?focus {{ {} }}", only.iter().cloned().collect::<Vec<_>>().join(" ")))
    }
}

fn data_graphs(iris: &Iris, names: impl Iterator<Item = Result<NamedOrBlankNode, StorageError>>) -> Result<Vec<GraphName>> {
    let mut graphs = vec![GraphName::DefaultGraph];
    for name in names {
        let graph: GraphName = name?.into();
        if is_validation_data(iris, &graph) {
            graphs.push(graph);
        }
    }
    Ok(graphs)
}

pub fn validate_published(store: &Store, iris: &Iris) -> Result<BTreeSet<SkosViolation>> {
    published(store, iris, &Scope::Everything)
}

fn published(store: &Store, iris: &Iris, scope: &Scope) -> Result<BTreeSet<SkosViolation>> {
    validate(data_graphs(iris, store.named_graphs())?, scope, |query, graphs| {
        let mut prepared = SparqlEvaluator::new().parse_query(query)?;
        prepared.dataset_mut().set_default_graph(graphs);
        Ok(prepared.on_store(store).execute()?)
    })
}

pub(crate) fn check_changeset(store: &Store, candidate: &Transaction<'_>, iris: &Iris, changes: &Changeset) -> Result<()> {
    let scope = Scope::of_change(store, iris, changes);
    let results = validate(data_graphs(iris, candidate.named_graphs())?, &scope, |query, graphs| {
        let mut prepared = SparqlEvaluator::new().parse_query(query)?;
        prepared.dataset_mut().set_default_graph(graphs);
        Ok(prepared.on_transaction(candidate).execute()?)
    })?;
    if !results.is_empty() {
        let baseline = published(store, iris, &scope)?;
        let introduced: Vec<_> = results.difference(&baseline).cloned().collect();
        if !introduced.is_empty() {
            return Err(SkosFailure(introduced).into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::parse_nquads;

    #[test]
    fn all_six_integrity_conditions_are_checked() {
        let iris = Iris::new("https://example.test/");
        let store = Store::new().unwrap();
        let data = parse_nquads(
            r#"
            <https://example.test/invalid-scheme> <http://www.w3.org/2004/02/skos/core#hasTopConcept> <https://example.test/term> .
            <https://example.test/invalid-scheme> <http://www.w3.org/2004/02/skos/core#broader> <https://example.test/term> .
            <https://example.test/term> <http://www.w3.org/2004/02/skos/core#prefLabel> "One"@en .
            <https://example.test/term> <http://www.w3.org/2004/02/skos/core#hiddenLabel> "One"@en <https://example.test/names> .
            <https://example.test/term> <http://www.w3.org/2004/02/skos/core#prefLabel> "Two"@en <https://example.test/names> .
            <https://example.test/a> <http://www.w3.org/2004/02/skos/core#broader> <https://example.test/b> .
            <https://example.test/b> <http://www.w3.org/2004/02/skos/core#broadMatch> <https://example.test/c> .
            <https://example.test/c> <http://www.w3.org/2004/02/skos/core#relatedMatch> <https://example.test/a> .
            <https://example.test/collection> <http://www.w3.org/2004/02/skos/core#member> <https://example.test/term> .
            <https://example.test/collection> <http://www.w3.org/2004/02/skos/core#broader> <https://example.test/term> .
            <https://example.test/first> <http://www.w3.org/2004/02/skos/core#exactMatch> <https://example.test/second> .
            <https://example.test/third> <http://www.w3.org/2004/02/skos/core#exactMatch> <https://example.test/second> .
            <https://example.test/third> <http://www.w3.org/2004/02/skos/core#narrowMatch> <https://example.test/first> .
        "#,
        )
        .unwrap();
        for quad in data {
            store.insert(&quad).unwrap();
        }
        let results = validate_published(&store, &iris).unwrap();
        let conditions: BTreeSet<_> = results.iter().map(|issue| issue.condition).collect();
        assert_eq!(conditions, BTreeSet::from(["S9", "S13", "S14", "S27", "S37", "S46"]));
    }
    /// Whatever is added, checking the affected part finds what checking everything finds.
    #[test]
    fn a_part_gives_the_same_result_as_the_whole() {
        use oxigraph::model::{Literal, Quad};
        let iris = Iris::new("https://kg.test/");
        let mut seed = 11u64;
        let mut pick = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let nn = |s: String| NamedNode::new_unchecked(s);
        let skos = |l: &str| nn(format!("{}{l}", vocab::SKOS));
        let thing = |i: usize| nn(format!("https://kg.test/x/{i}"));
        let links = ["broader", "narrower", "related", "exactMatch", "broadMatch", "narrowMatch", "relatedMatch", "inScheme", "topConceptOf", "hasTopConcept", "member", "closeMatch"];
        let sub = nn("https://kg.test/Sub".into());
        let mut introduced = 0;
        for _ in 0..12 {
            let store = Store::new().unwrap();
            let mut random = || {
                let g: GraphName = nn(format!("https://kg.test/graph/concepts/{}", pick(2))).into();
                match pick(10) {
                    0..=1 => Quad::new(thing(pick(12)), rdf::TYPE.into_owned(), [skos("Concept"), skos("ConceptScheme"), skos("Collection"), sub.clone()][pick(4)].clone(), g),
                    2..=4 => Quad::new(thing(pick(12)), skos(["prefLabel", "altLabel", "hiddenLabel"][pick(3)]), Literal::new_language_tagged_literal_unchecked(["One", "Two"][pick(2)], "en"), g),
                    5 if pick(4) == 0 => Quad::new(sub.clone(), rdfs::SUBCLASSOF.into_owned(), [skos("Concept"), skos("ConceptScheme"), thing(1)][pick(3)].clone(), g),
                    _ => Quad::new(thing(pick(12)), skos(links[pick(links.len())]), thing(pick(12)), g),
                }
            };
            for _ in 0..8 {
                let mut cs = Changeset::default();
                for _ in 0..3 {
                    let q = random();
                    if !store.contains(&q).unwrap() && !cs.added.contains(&q) {
                        cs.added.push(q)
                    }
                }
                cs.removed = store.iter().flatten().step_by(9).take(1).collect();
                let scope = Scope::of_change(&store, &iris, &cs);
                let (all_before, part_before) = (validate_published(&store, &iris).unwrap(), published(&store, &iris, &scope).unwrap());
                for q in &cs.added {
                    store.insert(q).unwrap();
                }
                for q in &cs.removed {
                    store.remove(q).unwrap();
                }
                let (all, part) = (validate_published(&store, &iris).unwrap(), published(&store, &iris, &scope).unwrap());
                assert_eq!(all.difference(&all_before).collect::<Vec<_>>(), part.difference(&part_before).collect::<Vec<_>>(), "{cs:?}");
                introduced += all.difference(&all_before).count();
            }
        }
        assert!(introduced > 50, "{introduced}");
    }
}
