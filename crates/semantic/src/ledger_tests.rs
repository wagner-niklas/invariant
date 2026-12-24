//! The ledger, driven through the store that writes to it.

use crate::store::{Changeset, KnowledgeStore, RevisionKind};
use invariant_core::vocab::{self, Layer};
use oxigraph::model::*;

const BASE: &str = "https://example.test/";

fn definition(ks: &KnowledgeStore, about: &str, text: &str) -> Quad {
    Quad::new(ks.iris.node(about), vocab::skos::DEFINITION.into_owned(), Literal::new_simple_literal(text), ks.iris.graph(Layer::Concepts, "sales"))
}

fn publish(ks: &KnowledgeStore, added: Vec<Quad>, removed: Vec<Quad>) -> u64 {
    ks.publish(Changeset { added, removed }, RevisionKind::Publish, "human:test", "change", vec![]).unwrap().number
}

fn says(ks: &KnowledgeStore, graph: &str) -> Vec<String> {
    let mut all: Vec<String> = ks.ledger.graph(graph).unwrap().iter().filter_map(|q| if let Term::Literal(l) = &q.object { Some(l.value().to_string()) } else { None }).collect();
    all.sort();
    all
}

#[test]
fn a_change_is_a_new_version_and_the_old_one_stays() {
    let ks = KnowledgeStore::in_memory(BASE).unwrap();
    let term = ks.iris.node("term/turnover").into_string();
    let first = publish(&ks, vec![definition(&ks, "term/turnover", "All that was sold.")], vec![]);
    let second = publish(&ks, vec![definition(&ks, "term/turnover", "What was paid.")], vec![definition(&ks, "term/turnover", "All that was sold.")]);
    let removed = publish(&ks, vec![], vec![definition(&ks, "term/turnover", "What was paid.")]);
    ks.rollback(first, "human:test").unwrap();

    let versions = ks.ledger.versions(&ks.iris, &term);
    assert_eq!(versions.iter().map(|v| (v.revision, v.removed)).collect::<Vec<_>>(), [(first, false), (second, false), (removed, true), (removed + 1, false)]);
    assert_eq!(says(&ks, &versions[0].iri), ["All that was sold."]);
    assert_eq!(says(&ks, &versions[1].iri), ["What was paid."]);
    assert!(says(&ks, &versions[2].iri).is_empty());
    assert_eq!(versions[3].digest, versions[0].digest);
    assert_eq!(versions[1].previous.as_deref(), Some(versions[0].iri.as_str()));
    assert_eq!(ks.ledger.version_at(&ks.iris, &term, second).unwrap().iri, versions[1].iri);
    assert!(ks.ledger.version_at(&ks.iris, &term, removed).is_none());
    assert!(ks.ledger.verify(&ks.iris).unwrap().is_empty());
}

#[test]
fn versions_come_back_from_the_log_and_a_copy_keeps_them() {
    let dir = tempfile::tempdir().unwrap();
    let record = |ks: &KnowledgeStore, term: &str| ks.ledger.versions(&ks.iris, term).iter().map(|v| (v.iri.clone(), v.digest.clone())).collect::<Vec<_>>();
    let (term, before) = {
        let ks = KnowledgeStore::open(dir.path(), BASE).unwrap();
        publish(&ks, vec![definition(&ks, "term/a", "one")], vec![]);
        publish(&ks, vec![definition(&ks, "term/a", "two")], vec![definition(&ks, "term/a", "one")]);
        let term = ks.iris.node("term/a").into_string();
        let before = record(&ks, &term);
        (term, before)
    };
    // As for knowledge that was published before versions were kept.
    std::fs::remove_dir_all(dir.path().join("ledger")).unwrap();
    let ks = KnowledgeStore::open(dir.path(), BASE).unwrap();
    assert_eq!(record(&ks, &term), before);

    let mut copy = vec![];
    ks.ledger.write_to(&mut copy).unwrap();
    let there = invariant_ledger::Ledger::in_memory().unwrap();
    there.read_from(&ks.iris, copy.as_slice()).unwrap();
    assert!(there.verify(&ks.iris).unwrap().is_empty());
    assert_eq!(there.versions(&ks.iris, &term).len(), 2);
    // A version that was edited in the copy does not pass.
    let edited = String::from_utf8(copy).unwrap().replace("\"one\"", "\"uno\"");
    assert!(invariant_ledger::Ledger::in_memory().unwrap().read_from(&ks.iris, edited.as_bytes()).is_err());
}

#[test]
fn the_latest_word_about_two_records_counts() {
    use invariant_ledger::Match;
    let ks = KnowledgeStore::in_memory(BASE).unwrap();
    let rec = |t: &str, k: &str| (t.to_string(), k.to_string());
    let said = |a, b, same, by: &str| Match { a, b, same, by: by.into() };
    ks.ledger.decide_matches(&ks.iris, &[said(rec("t", "1"), rec("t", "2"), true, "human:ana")]).unwrap();
    ks.ledger.decide_matches(&ks.iris, &[said(rec("t", "2"), rec("t", "1"), false, "human:ben")]).unwrap();
    assert_eq!(ks.ledger.matches(&ks.iris), [said(rec("t", "2"), rec("t", "1"), false, "human:ben")]);
    // Both words stay on record, each as a statement about the two records.
    let statements: Vec<String> = ks.ledger.store().iter().map(|q| q.unwrap().predicate.into_string()).filter(|p| p.starts_with("http://www.w3.org/2002/07/owl#")).collect();
    assert_eq!(statements.len(), 2, "{statements:?}");
}
