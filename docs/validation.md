# Validation and publication

Invariant runs Rudof's native SHACL Core validator inside the server. It validates the union of published data graphs, including the default graph. The packaged and activated shapes graphs are kept separate from the data graph. System graphs are excluded.

The same publication gate runs for reviewed proposals, RDF imports, source discovery, value extraction, domain changes, document metadata, shape replacement and rollback. It validates the complete candidate dataset under the revision write lock, before writing the revision log. A constraint can therefore catch a violation on an existing subject even when only a referenced resource or subclass statement changed.

## Conformance and publication policy

SHACL `sh:conforms` reports the validation outcome. Warnings and informational results still appear in the report. Invariant's publication policy blocks newly introduced violations and allows warnings and informational results. Previously published violations remain visible and can be repaired incrementally. A change that restores a violation which has since been repaired is blocked.

SKOS checks cover S9, S13, S14, S27, S37 and S46. They include subclass membership, relevant SKOS domain and range implications, inverse and symmetric links, and transitive paths for hierarchy and exact matches. The checks use those patterns without a full OWL entailment regime. Invariant's requirement for a preferred label and a scheme on its concepts is a separate SHACL constraint.

Business rules still run as reviewed, local SPARQL SELECT checks over the candidate RDF dataset. The existing `$this` target convention and block, warn and info policies still apply. The general SHACL-SPARQL extension is outside the activated Core profile.

**Conformance** shows the SHACL and SKOS results for the current revision and offers the RDF Validation Report in Turtle. `GET /api/conformance` includes the same report in `shacl.rdf_turtle` and the SKOS findings in `skos`. Rejected publications include the SHACL report in `validation` or the new SKOS findings in `skos`, as applicable.

## Activate a SHACL Core profile

The built-in profile is defined in [core.ttl](../vocab/shapes.ttl) and retains the existing shape IRIs. An operator with the Publish scope can replace the additional active shapes with an explicit request. This is a validated revision, so a failed replacement leaves the current profile active.

```sh
curl --request PUT \
  --header "Authorization: Bearer $INVARIANT_TOKEN" \
  --header 'Content-Type: text/turtle' \
  --data-binary @shapes.ttl \
  http://127.0.0.1:8080/api/validation/shapes
```

`GET /api/validation/shapes` returns the additional active shapes as Turtle and requires Read access. PUT with an empty Turtle graph removes that profile. Regular RDF imports can store shape documents as data. Activation is explicit and disallows changes to the bundled shapes, remote `owl:imports`, recursive shapes and non-Core extensions. Resolve any shape imports into one local Turtle document before activation.

## Verification

The regression tests cover publication gates, graph union and cross-resource dependencies, nested shapes, property paths, and RDF reports. A separate test checks an official W3C fixture by comparing the result RDF graphs up to blank-node identifiers.

```sh
curl --fail --location \
  https://raw.githubusercontent.com/w3c/data-shapes/gh-pages/data-shapes-test-suite/tests/core/property/minCount-001.ttl \
  --output /tmp/invariant-minCount-001.ttl
INVARIANT_W3C_SHACL_FIXTURE=/tmp/invariant-minCount-001.ttl \
  cargo test --locked -p invariant-semantic w3c_min_count_report -- --ignored
```

See the [W3C SHACL specification](https://www.w3.org/TR/shacl/), [W3C SHACL test suite](https://w3c.github.io/data-shapes/data-shapes-test-suite/) and [SKOS Reference](https://www.w3.org/TR/skos-reference/).
