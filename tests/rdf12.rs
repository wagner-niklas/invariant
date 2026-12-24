//! RDF 1.2 and YAML-LD: triple terms and base direction from import to query, export and
//! rollback, and files that say something JSON-LD cannot.

use invariant_engine::app::App;
use invariant_semantic::export::{self, ExportRequest, Format};
use serde_json::json;

const TEXT: &str = r#"VERSION "1.2"
PREFIX ex: <https://data.test/>
ex:r rdf:reifies <<( _:b ex:p "x" )>> ; ex:said "hello"@en--ltr .
_:b ex:p "x" ; ex:q ex:c .
ex:a ex:p "y" ~ ex:s {| ex:by ex:me |} .
"#;

#[test]
fn triple_terms_and_direction_are_kept() {
    let app = App::open(None, "https://example.test/").unwrap();
    let text = TEXT.replacen("PREFIX", "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\nPREFIX", 1);
    let quads = export::read_any(text.as_bytes(), "a.ttl").unwrap();
    // All statements but the record of revisions.
    let knowledge = || app.ks.raw().iter().flatten().filter(|q| q.graph_name != app.ks.iris.system_graph("revisions").into()).count();
    let before = knowledge();
    let n = app.import_rdf(quads, "human:ana", "RDF 1.2").unwrap().number;
    let ask = |q: &str| app.ks.sparql(&format!("PREFIX ex: <https://data.test/> {q}"), &[]).unwrap().to_json();

    // The blank node inside the triple term is still the one outside it.
    let r = ask("SELECT ?o (LANGDIR(?w) AS ?d) { ex:r rdf:reifies <<( ?b ex:p ?o )>> ; ex:said ?w . ?b ex:q ex:c }");
    assert_eq!(r["results"]["bindings"], json!([{"o": {"type": "literal", "value": "x"}, "d": {"type": "literal", "value": "ltr"}}]));
    let r = ask("SELECT ?t ?w { ex:s rdf:reifies ?t . ex:r ex:said ?w }");
    assert_eq!(
        r["results"]["bindings"][0]["t"],
        json!({"type": "triple", "value": {"subject": {"type": "uri", "value": "https://data.test/a"}, "predicate": {"type": "uri", "value": "https://data.test/p"}, "object": {"type": "literal", "value": "y"}}})
    );
    assert_eq!(r["results"]["bindings"][0]["w"], json!({"type": "literal", "value": "hello", "xml:lang": "en", "its:dir": "ltr"}));

    for format in [Format::NQuads, Format::Trig, Format::TurtlePerGraph, Format::JsonLd, Format::YamlLd] {
        let out = app.export(&ExportRequest { format: Some(format), ..Default::default() }).unwrap();
        assert!(out.validation.ok, "{format:?}: {:?}", out.validation);
        let back = export::read_any(&out.files[0].bytes, &out.files[0].name).unwrap();
        assert!(back.iter().any(|q| q.object.to_string() == "\"hello\"@en--ltr"), "{format:?} lost the default graph or a direction");
        // JSON-LD 1.1 has no triple terms, and the export says so.
        let kept = back.iter().filter(|q| q.object.is_triple()).count();
        let told = out.losses.iter().find(|l| l.what == "Triple terms").map_or(0, |l| l.count);
        assert_eq!((kept, told), if matches!(format, Format::JsonLd | Format::YamlLd) { (0, 2) } else { (2, 0) }, "{format:?}");
    }
    app.rollback(n - 1, "human:ana").unwrap();
    assert_eq!(ask("ASK { ?r ?p ?t FILTER(isTRIPLE(?t)) }")["boolean"], json!(false));
    assert_eq!(knowledge(), before);
}

#[test]
fn yaml_ld_is_read_as_the_specification_says() {
    let read = |s: &str| export::read_any(s.as_bytes(), "a.yamlld").map(|q| q.iter().map(ToString::to_string).collect::<Vec<_>>());
    // A date is a string, an alias is a copy, and "no" is not false.
    let quads = read("'@id': https://data.test/a\nhttps://data.test/on: 2018-04-01\nhttps://data.test/says: &x no\nhttps://data.test/again: *x\n").unwrap();
    assert_eq!(quads.len(), 3);
    assert!(quads.iter().any(|q| q.contains("\"2018-04-01\"")) && quads.iter().filter(|q| q.contains("\"no\"")).count() == 2, "{quads:?}");
    for (what, text) in [
        ("two documents", "a: 1\n---\nb: 2\n"),
        ("a key that is a number", "1: a\n"),
        ("a number JSON does not have", "https://data.test/x: .inf\n"),
        ("a tag of its own", "https://data.test/x: !geo 1\n"),
        ("a circle", "https://data.test/x: &a [*a]\n"),
        ("a broken file", "a: [\n"),
    ] {
        assert!(read(text).is_err(), "{what} is accepted");
    }
}

/// Whatever program somebody wrote an ontology with, its file is read, and says the same.
#[test]
fn an_ontology_is_read_in_each_form() {
    let class = "<http://o.test/Airport> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n";
    let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:owl="http://www.w3.org/2002/07/owl#"><owl:Class rdf:about="http://o.test/Airport"/></rdf:RDF>"#;
    let marked = format!("\u{feff}<?xml version=\"1.0\"?>\n<!-- made by an editor -->\n{xml}");
    let json = r#"{"@id": "http://o.test/Airport", "@type": "http://www.w3.org/2002/07/owl#Class"}"#;
    let want = export::read_any(class.as_bytes(), "a.ttl").unwrap();
    assert_eq!(want.len(), 1);
    // Protégé calls RDF/XML, Turtle and others all `.owl`.
    for (name, text) in
        [("a.nt", class), ("a.nq", class), ("a.owl", class), ("a.owl", xml), ("A.RDF", &marked), ("application/rdf+xml", xml), ("a.json", json), ("a.owl", json), ("application/octet-stream", class)]
    {
        assert_eq!(export::read_any(text.as_bytes(), name).unwrap_or_else(|e| panic!("{name}: {e}")), want, "{name}");
    }
    assert!(export::read_any(b"Dear all, here is our ontology", "a.owl").is_err());

    // Several files at once. `_:x` of one is not that of the other.
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    for (name, text) in [("ours/a.owl", xml), ("ours/b.ttl", "_:x <http://o.test/p> 1 ."), ("ours/c.ttl", "_:x <http://o.test/p> 2 ."), ("__MACOSX/ours/._a.owl", "?"), ("readme.md", "# Ours")] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zip, text.as_bytes()).unwrap();
    }
    let all = export::read_any(&zip.finish().unwrap().into_inner(), "ours.zip").unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all.iter().map(|q| q.subject.to_string()).collect::<std::collections::BTreeSet<_>>().len(), 3);
}
