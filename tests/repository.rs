//! Promises about the repository as a whole.

/// Every entrance asks through the rights of whoever is there: none reads the tables with the
/// server's own engine, which may see everything.
#[test]
fn no_entrance_has_its_own_way_to_the_tables() {
    fn look(dir: &std::path::Path) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                look(&p);
            } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("testing.rs") {
                for (n, line) in std::fs::read_to_string(&p).unwrap().lines().enumerate() {
                    for (at, _) in line.match_indices("app.engine.") {
                        let used = &line[at + "app.engine.".len()..];
                        assert!(["sources()", "audit()"].iter().any(|u| used.starts_with(u)), "{}:{} reads with the server's own rights: {line}", p.display(), n + 1);
                    }
                }
            }
        }
    }
    for part in ["apps/server", "crates/api", "crates/mcp", "crates/pgwire"] {
        look(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(part).join("src"));
    }
}

/// The Conformance page names the tests behind each claim. They must exist.
#[test]
fn the_conformance_matrix_names_real_tests() {
    fn sources(dir: &std::path::Path, out: &mut String) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                sources(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push_str(&std::fs::read_to_string(p).unwrap());
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut code = String::new();
    for dir in ["crates", "apps/server/src", "tests"] {
        sources(&root.join(dir), &mut code);
    }
    // A function whose attributes just above it make it a test.
    let is_test = |name: &str| code.match_indices(&format!("fn {name}(")).any(|(i, _)| code[..i].rsplit('\n').skip(1).take_while(|l| l.trim_start().starts_with("#[")).any(|l| l.contains("test")));
    let matrix: serde_json::Value = serde_json::from_str(include_str!("../docs/conformance.json")).unwrap();
    for spec in matrix["specs"].as_array().unwrap() {
        let (title, tests) = (&spec["title"], spec["tests"].as_array().unwrap());
        assert!(spec["status"] == "not_supported" || !tests.is_empty(), "{title} is claimed without a test");
        assert!(spec["status"] == "supported" || !spec["gaps"].as_array().unwrap().is_empty(), "{title} does not say what is missing");
        for t in tests {
            assert!(is_test(t.as_str().unwrap()), "{title} names the test {t}, which does not exist");
        }
    }
}
