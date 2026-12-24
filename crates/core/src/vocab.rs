//! Namespaces and the customer-owned IRI scheme.
//!
//! Every resource Invariant mints lives under the organisation's own HTTPS base IRI
//! (`INVARIANT_BASE_IRI`), so identifiers stay resolvable and owned by the customer.
//! The product vocabulary (`inv:`) is the only IRI space Invariant itself owns.

use oxigraph::model::{NamedNode, NamedNodeRef};

pub const INV: &str = "https://w3id.org/invariant/ns#";
pub const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
pub const OWL: &str = "http://www.w3.org/2002/07/owl#";
pub const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
pub const SKOS: &str = "http://www.w3.org/2004/02/skos/core#";
pub const PROV: &str = "http://www.w3.org/ns/prov#";
pub const DCAT: &str = "http://www.w3.org/ns/dcat#";
pub const DCT: &str = "http://purl.org/dc/terms/";
pub const SH: &str = "http://www.w3.org/ns/shacl#";
pub const WD: &str = "http://www.wikidata.org/entity/";
pub const DBR: &str = "http://dbpedia.org/resource/";
pub const GN: &str = "https://sws.geonames.org/";

/// Prefixes used by every serializer and the SPARQL console.
pub const PREFIXES: &[(&str, &str)] = &[
    ("inv", INV),
    ("org", "http://www.w3.org/ns/org#"),
    ("rdf", RDF),
    ("rdfs", RDFS),
    ("owl", OWL),
    ("xsd", XSD),
    ("skos", SKOS),
    ("prov", PROV),
    ("dcat", DCAT),
    ("dct", DCT),
    ("sh", SH),
    ("rr", "http://www.w3.org/ns/r2rml#"),
    ("csvw", "http://www.w3.org/ns/csvw#"),
    ("pav", "http://purl.org/pav/"),
    ("schema", "http://schema.org/"),
    ("sd", "http://www.w3.org/ns/sparql-service-description#"),
    ("wd", WD),
    ("dbr", DBR),
    ("gn", GN),
];

pub fn sparql_prologue(base: &Iris) -> String {
    let mut s = String::new();
    for (p, ns) in PREFIXES {
        s.push_str(&format!("PREFIX {p}: <{ns}>\n"));
    }
    s.push_str(&format!("PREFIX ent: <{}entity/>\n", base.base));
    s.push_str(&format!("PREFIX graph: <{}graph/>\n", base.base));
    s.push_str(&format!("PREFIX concept: <{}concept/>\n", base.base));
    s
}

pub fn nn(iri: &str) -> NamedNode {
    NamedNode::new_unchecked(iri)
}

macro_rules! terms {
    ($ns:ident, $($name:ident = $local:literal),* $(,)?) => {
        $(pub const $name: NamedNodeRef<'static> = NamedNodeRef::new_unchecked(concat!($local));)*
    };
}

pub mod rdf {
    use super::*;
    terms!(
        RDF,
        TYPE = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
        STATEMENT = "http://www.w3.org/1999/02/22-rdf-syntax-ns#Statement",
        SUBJECT = "http://www.w3.org/1999/02/22-rdf-syntax-ns#subject",
        PREDICATE = "http://www.w3.org/1999/02/22-rdf-syntax-ns#predicate",
        OBJECT = "http://www.w3.org/1999/02/22-rdf-syntax-ns#object",
        FIRST = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first",
        REST = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest",
        NIL = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil",
    );
}
pub mod rdfs {
    use super::*;
    terms!(
        RDFS,
        LABEL = "http://www.w3.org/2000/01/rdf-schema#label",
        CLASS = "http://www.w3.org/2000/01/rdf-schema#Class",
        LITERAL = "http://www.w3.org/2000/01/rdf-schema#Literal",
        DATATYPE = "http://www.w3.org/2000/01/rdf-schema#Datatype",
        COMMENT = "http://www.w3.org/2000/01/rdf-schema#comment",
        SUBCLASSOF = "http://www.w3.org/2000/01/rdf-schema#subClassOf",
        SUBPROPERTYOF = "http://www.w3.org/2000/01/rdf-schema#subPropertyOf",
        DOMAIN = "http://www.w3.org/2000/01/rdf-schema#domain",
        RANGE = "http://www.w3.org/2000/01/rdf-schema#range",
        SEEALSO = "http://www.w3.org/2000/01/rdf-schema#seeAlso",
    );
}
pub mod owl {
    use super::*;
    terms!(
        OWL,
        CLASS = "http://www.w3.org/2002/07/owl#Class",
        NAMED_INDIVIDUAL = "http://www.w3.org/2002/07/owl#NamedIndividual",
        ANNOTATION_PROPERTY = "http://www.w3.org/2002/07/owl#AnnotationProperty",
        OBJECT_PROPERTY = "http://www.w3.org/2002/07/owl#ObjectProperty",
        DATATYPE_PROPERTY = "http://www.w3.org/2002/07/owl#DatatypeProperty",
        SAME_AS = "http://www.w3.org/2002/07/owl#sameAs",
        ONTOLOGY = "http://www.w3.org/2002/07/owl#Ontology",
        VERSION_IRI = "http://www.w3.org/2002/07/owl#versionIRI",
        IMPORTS = "http://www.w3.org/2002/07/owl#imports",
        EQUIVALENT_CLASS = "http://www.w3.org/2002/07/owl#equivalentClass",
        EQUIVALENT_PROPERTY = "http://www.w3.org/2002/07/owl#equivalentProperty",
        DEPRECATED = "http://www.w3.org/2002/07/owl#deprecated",
    );
}
pub mod skos {
    use super::*;
    terms!(
        SKOS,
        CONCEPT = "http://www.w3.org/2004/02/skos/core#Concept",
        CONCEPT_SCHEME = "http://www.w3.org/2004/02/skos/core#ConceptScheme",
        PREF_LABEL = "http://www.w3.org/2004/02/skos/core#prefLabel",
        ALT_LABEL = "http://www.w3.org/2004/02/skos/core#altLabel",
        HIDDEN_LABEL = "http://www.w3.org/2004/02/skos/core#hiddenLabel",
        NOTATION = "http://www.w3.org/2004/02/skos/core#notation",
        DEFINITION = "http://www.w3.org/2004/02/skos/core#definition",
        IN_SCHEME = "http://www.w3.org/2004/02/skos/core#inScheme",
        EXACT_MATCH = "http://www.w3.org/2004/02/skos/core#exactMatch",
        CLOSE_MATCH = "http://www.w3.org/2004/02/skos/core#closeMatch",
        BROADER = "http://www.w3.org/2004/02/skos/core#broader",
        RELATED = "http://www.w3.org/2004/02/skos/core#related",
        SCOPE_NOTE = "http://www.w3.org/2004/02/skos/core#scopeNote",
    );
}
/// The W3C Organization Ontology.
pub mod org {
    use super::*;
    terms!(
        ORG,
        FORMAL_ORGANIZATION = "http://www.w3.org/ns/org#FormalOrganization",
        SUB_ORGANIZATION_OF = "http://www.w3.org/ns/org#subOrganizationOf",
        IDENTIFIER = "http://www.w3.org/ns/org#identifier",
    );
}
pub mod xsd {
    use super::*;
    terms!(XSD, DECIMAL = "http://www.w3.org/2001/XMLSchema#decimal");
}
pub mod prov {
    use super::*;
    terms!(
        PROV,
        ACTIVITY = "http://www.w3.org/ns/prov#Activity",
        ENTITY = "http://www.w3.org/ns/prov#Entity",
        WAS_GENERATED_BY = "http://www.w3.org/ns/prov#wasGeneratedBy",
        WAS_DERIVED_FROM = "http://www.w3.org/ns/prov#wasDerivedFrom",
        WAS_ATTRIBUTED_TO = "http://www.w3.org/ns/prov#wasAttributedTo",
        WAS_ASSOCIATED_WITH = "http://www.w3.org/ns/prov#wasAssociatedWith",
        STARTED_AT = "http://www.w3.org/ns/prov#startedAtTime",
        ENDED_AT = "http://www.w3.org/ns/prov#endedAtTime",
        GENERATED_AT = "http://www.w3.org/ns/prov#generatedAtTime",
        USED = "http://www.w3.org/ns/prov#used",
        WAS_REVISION_OF = "http://www.w3.org/ns/prov#wasRevisionOf",
        AGENT = "http://www.w3.org/ns/prov#Agent",
        INVALIDATED_AT = "http://www.w3.org/ns/prov#invalidatedAtTime",
    );
}
pub mod dcat {
    use super::*;
    terms!(
        DCAT,
        CATALOG = "http://www.w3.org/ns/dcat#Catalog",
        DATASET = "http://www.w3.org/ns/dcat#Dataset",
        DATA_SERVICE = "http://www.w3.org/ns/dcat#DataService",
        HAS_DATASET = "http://www.w3.org/ns/dcat#dataset",
        KEYWORD = "http://www.w3.org/ns/dcat#keyword",
        ENDPOINT_URL = "http://www.w3.org/ns/dcat#endpointURL",
        SERVES_DATASET = "http://www.w3.org/ns/dcat#servesDataset",
        BYTE_SIZE = "http://www.w3.org/ns/dcat#byteSize",
    );
}
pub mod dct {
    use super::*;
    terms!(
        DCT,
        TITLE = "http://purl.org/dc/terms/title",
        DESCRIPTION = "http://purl.org/dc/terms/description",
        LICENSE = "http://purl.org/dc/terms/license",
        SOURCE = "http://purl.org/dc/terms/source",
        SUBJECT = "http://purl.org/dc/terms/subject",
        TYPE = "http://purl.org/dc/terms/type",
        MODIFIED = "http://purl.org/dc/terms/modified",
        CREATED = "http://purl.org/dc/terms/created",
        RELATION = "http://purl.org/dc/terms/relation",
        FORMAT = "http://purl.org/dc/terms/format",
        IS_PART_OF = "http://purl.org/dc/terms/isPartOf",
        IDENTIFIER = "http://purl.org/dc/terms/identifier",
        VALID = "http://purl.org/dc/terms/valid",
        SPATIAL = "http://purl.org/dc/terms/spatial",
        CONFORMS_TO = "http://purl.org/dc/terms/conformsTo",
        REQUIRES = "http://purl.org/dc/terms/requires",
        IS_REPLACED_BY = "http://purl.org/dc/terms/isReplacedBy",
        HAS_PART = "http://purl.org/dc/terms/hasPart",
    );
}
pub mod rr {
    use super::*;
    terms!(
        RR,
        TRIPLES_MAP = "http://www.w3.org/ns/r2rml#TriplesMap",
        R2RML_VIEW = "http://www.w3.org/ns/r2rml#R2RMLView",
        LOGICAL_TABLE = "http://www.w3.org/ns/r2rml#logicalTable",
        TABLE_NAME = "http://www.w3.org/ns/r2rml#tableName",
        SQL_QUERY = "http://www.w3.org/ns/r2rml#sqlQuery",
        CLASS = "http://www.w3.org/ns/r2rml#class",
        TEMPLATE = "http://www.w3.org/ns/r2rml#template",
        TERM_TYPE = "http://www.w3.org/ns/r2rml#termType",
        BLANK_NODE = "http://www.w3.org/ns/r2rml#BlankNode",
        SUBJECT_MAP = "http://www.w3.org/ns/r2rml#subjectMap",
        PREDICATE_OBJECT_MAP = "http://www.w3.org/ns/r2rml#predicateObjectMap",
        PREDICATE_OBJECT_MAP_CLASS = "http://www.w3.org/ns/r2rml#PredicateObjectMap",
        PREDICATE = "http://www.w3.org/ns/r2rml#predicate",
        OBJECT_MAP = "http://www.w3.org/ns/r2rml#objectMap",
        COLUMN = "http://www.w3.org/ns/r2rml#column",
        PARENT_TRIPLES_MAP = "http://www.w3.org/ns/r2rml#parentTriplesMap",
        JOIN_CONDITION = "http://www.w3.org/ns/r2rml#joinCondition",
        CHILD = "http://www.w3.org/ns/r2rml#child",
        PARENT = "http://www.w3.org/ns/r2rml#parent",
    );
}
pub mod csvw {
    use super::*;
    terms!(
        CSVW,
        TABLE = "http://www.w3.org/ns/csvw#Table",
        COLUMN = "http://www.w3.org/ns/csvw#Column",
        TABLE_GROUP = "http://www.w3.org/ns/csvw#TableGroup",
        REQUIRED = "http://www.w3.org/ns/csvw#required",
    );
}
pub mod pav {
    use super::*;
    terms!(PAV, RETRIEVED_ON = "http://purl.org/pav/retrievedOn",);
}
pub mod schema {
    use super::*;
    terms!(SCHEMA, VALID_FROM = "http://schema.org/validFrom", VALID_THROUGH = "http://schema.org/validThrough",);
}
pub mod sd {
    use super::*;
    terms!(SD, NAMED_GRAPH = "http://www.w3.org/ns/sparql-service-description#NamedGraph",);
}
pub mod sh {
    use super::*;
    terms!(
        SH,
        SEVERITY = "http://www.w3.org/ns/shacl#severity",
        VIOLATION = "http://www.w3.org/ns/shacl#Violation",
        WARNING = "http://www.w3.org/ns/shacl#Warning",
        INFO = "http://www.w3.org/ns/shacl#Info",
    );
}
pub mod inv {
    use super::*;
    terms!(
        INV,
        FIELD_VALUE = "https://w3id.org/invariant/ns#FieldValue",
        MAPPING_ASSERTION = "https://w3id.org/invariant/ns#MappingAssertion",
        LINK_ASSERTION = "https://w3id.org/invariant/ns#LinkAssertion",
        REVISION = "https://w3id.org/invariant/ns#Revision",
        LAYER = "https://w3id.org/invariant/ns#layer",
        DOMAIN = "https://w3id.org/invariant/ns#domain",
        DOMAIN_CLASS = "https://w3id.org/invariant/ns#Domain",
        IN_DOMAIN = "https://w3id.org/invariant/ns#inDomain",
        DATA_TYPE = "https://w3id.org/invariant/ns#dataType",
        ORDINAL = "https://w3id.org/invariant/ns#ordinal",
        PRIMARY_KEY = "https://w3id.org/invariant/ns#primaryKey",
        CONSTRAINT = "https://w3id.org/invariant/ns#constraint",
        ROW_ESTIMATE = "https://w3id.org/invariant/ns#rowEstimate",
        DISTINCT_ESTIMATE = "https://w3id.org/invariant/ns#distinctEstimate",
        SENSITIVITY = "https://w3id.org/invariant/ns#sensitivity",
        EXTRACTION = "https://w3id.org/invariant/ns#extraction",
        FINGERPRINT = "https://w3id.org/invariant/ns#fingerprint",
        FIELD = "https://w3id.org/invariant/ns#field",
        VALUE = "https://w3id.org/invariant/ns#value",
        OCCURRENCES = "https://w3id.org/invariant/ns#occurrences",
        DENOTES = "https://w3id.org/invariant/ns#denotes",
        MATCHED_IN = "https://w3id.org/invariant/ns#matchedIn",
        EXCLUDED_FROM = "https://w3id.org/invariant/ns#excludedFrom",
        CONFIDENCE = "https://w3id.org/invariant/ns#confidence",
        METHOD = "https://w3id.org/invariant/ns#method",
        STATUS = "https://w3id.org/invariant/ns#status",
        USES_CODE_LIST = "https://w3id.org/invariant/ns#usesCodeList",
        IDENTIFIED_BY = "https://w3id.org/invariant/ns#identifiedBy",
        ABOUT_COLUMN = "https://w3id.org/invariant/ns#aboutColumn",
        COMPARED_WITHOUT = "https://w3id.org/invariant/ns#comparedWithout",
        PREFERRED_COLUMN = "https://w3id.org/invariant/ns#preferredColumn",
        FORMALIZED_BY = "https://w3id.org/invariant/ns#formalizedBy",
        REVISION_NUMBER = "https://w3id.org/invariant/ns#revisionNumber",
        HEAD = "https://w3id.org/invariant/ns#head",
        RETRIEVED_IN = "https://w3id.org/invariant/ns#retrievedIn",
        RETRIEVED_PROPERTY = "https://w3id.org/invariant/ns#retrievedProperty",
        EVIDENCE = "https://w3id.org/invariant/ns#evidence",
        VIEW_COLUMN = "https://w3id.org/invariant/ns#ViewColumn",
        METRIC = "https://w3id.org/invariant/ns#Metric",
        MEASURE = "https://w3id.org/invariant/ns#Measure",
        CALCULATES = "https://w3id.org/invariant/ns#calculates",
        READS_COLUMN = "https://w3id.org/invariant/ns#readsColumn",
        UNIT = "https://w3id.org/invariant/ns#unit",
        RULE = "https://w3id.org/invariant/ns#Rule",
        DOCUMENT = "https://w3id.org/invariant/ns#Document",
        MARKDOWN = "https://w3id.org/invariant/ns#markdown",
        VALUES_FROM = "https://w3id.org/invariant/ns#valuesFrom",
        APPLIES_TO = "https://w3id.org/invariant/ns#appliesTo",
        CHECK = "https://w3id.org/invariant/ns#check",
        CHECK_LANGUAGE = "https://w3id.org/invariant/ns#checkLanguage",
        OWNER = "https://w3id.org/invariant/ns#owner",
        ABBREVIATION = "https://w3id.org/invariant/ns#Abbreviation",
        ENTITY_CLASS = "https://w3id.org/invariant/ns#entityClass",
        RELATIONSHIP = "https://w3id.org/invariant/ns#Relationship",
    );
}

/// Where a named graph belongs. Four planes, bottom to top: Sources (connected systems), Data
/// (tables, views and documents), Entities (code values and their
/// external links) and Concepts (business concepts with the classes behind them). Two more
/// kinds hold graphs that are not planes: Mappings are the reviewed links between planes, and
/// Rules are documented definitions and checks that can apply to anything on any plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Sources,
    Data,
    Entities,
    Concepts,
    Mappings,
    Rules,
}

impl Layer {
    pub const ALL: [Layer; 6] = [Layer::Sources, Layer::Data, Layer::Entities, Layer::Concepts, Layer::Mappings, Layer::Rules];
    pub const PLANES: [Layer; 4] = [Layer::Sources, Layer::Data, Layer::Entities, Layer::Concepts];
    pub fn slug(self) -> &'static str {
        match self {
            Layer::Sources => "sources",
            Layer::Data => "data",
            Layer::Entities => "entities",
            Layer::Concepts => "concepts",
            Layer::Mappings => "mappings",
            Layer::Rules => "rules",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Layer::Sources => "Sources",
            Layer::Data => "Data",
            Layer::Entities => "Entities",
            Layer::Concepts => "Concepts",
            Layer::Mappings => "Mappings",
            Layer::Rules => "Rules",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Layer::Sources => "Connected systems with their catalogues and schemas",
            Layer::Data => "Tables, governed views and documents; rows stay at the source",
            Layer::Entities => "Code values with aliases, and links to Wikidata, GeoNames and other references",
            Layer::Concepts => "Concept pages: definitions, classes and what holds them",
            Layer::Mappings => "Which value dictionary a column is read with, the column's exceptions, and what its values mean",
            Layer::Rules => "Documented definitions and checks, attached to anything on any plane",
        }
    }
    pub fn is_plane(self) -> bool {
        (self as usize) < 4
    }
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn from_slug(s: &str) -> Option<Layer> {
        Layer::ALL.into_iter().find(|l| l.slug() == s)
    }
}

/// Mints IRIs under the organisation's base IRI. All path segments are percent-encoded so
/// native identifiers (schema, table, column names, raw values) are preserved exactly.
#[derive(Clone, Debug)]
pub struct Iris {
    pub base: String,
}

pub fn enc(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn dec(seg: &str) -> String {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // `get` is None at the end and inside a character.
        if let Some(v) = (bytes[i] == b'%').then(|| seg.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok()) {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Iris {
    pub fn new(base: &str) -> Self {
        let mut base = base.trim().to_string();
        if !base.ends_with('/') {
            base.push('/');
        }
        Iris { base }
    }
    fn mk(&self, path: &str) -> NamedNode {
        NamedNode::new_unchecked(format!("{}{}", self.base, path))
    }
    pub fn graph(&self, layer: Layer, name: &str) -> NamedNode {
        self.mk(&format!("graph/{}/{}", layer.slug(), enc(name)))
    }
    /// An address under this base.
    pub fn node(&self, path: &str) -> NamedNode {
        self.mk(path)
    }
    pub fn base_node(&self) -> NamedNode {
        self.mk("")
    }
    pub fn system_graph(&self, name: &str) -> NamedNode {
        self.mk(&format!("graph/system/{}", enc(name)))
    }
    pub fn source(&self, sid: &str) -> NamedNode {
        self.mk(&format!("source/{}", enc(sid)))
    }
    pub fn catalog(&self, sid: &str, catalog: &str) -> NamedNode {
        self.mk(&format!("source/{}/{}", enc(sid), enc(catalog)))
    }
    pub fn schema(&self, sid: &str, catalog: &str, schema: &str) -> NamedNode {
        self.mk(&format!("source/{}/{}/{}", enc(sid), enc(catalog), enc(schema)))
    }
    pub fn table(&self, t: &TableRef) -> NamedNode {
        self.mk(&format!("source/{}/{}/{}/{}", enc(&t.source), enc(&t.catalog), enc(&t.schema), enc(&t.table)))
    }
    pub fn column(&self, c: &ColumnRef) -> NamedNode {
        self.mk(&format!("{}/{}", self.table_path(&c.table), enc(&c.column)))
    }
    fn table_path(&self, t: &TableRef) -> String {
        format!("source/{}/{}/{}/{}", enc(&t.source), enc(&t.catalog), enc(&t.schema), enc(&t.table))
    }
    /// A field-specific value: the same literal in two fields gets two identities.
    pub fn field_value(&self, c: &ColumnRef, value: &str) -> NamedNode {
        self.mk(&format!("{}/{}/value/{}", self.table_path(&c.table), enc(&c.column), enc(value)))
    }
    pub fn mapping(&self, field_value: &str, entity: &str) -> NamedNode {
        self.mk(&format!("mapping/{}", short_hash(&format!("{field_value}\u{1f}{entity}"))))
    }
    pub fn link(&self, entity: &str, target: &str) -> NamedNode {
        self.mk(&format!("link/{}", short_hash(&format!("{entity}\u{1f}{target}"))))
    }
    /// What one column says about one thing, whether it counts or not.
    pub fn statement(&self, entity: &str, property: &str, column: &str, value: &str) -> NamedNode {
        self.mk(&format!("statement/{}", short_hash(&[entity, property, column, value].join("\u{1f}"))))
    }
    pub fn entity(&self, kind: &str, key: &str) -> NamedNode {
        self.mk(&format!("entity/{}/{}", enc(kind), enc(key)))
    }
    pub fn domain(&self, slug: &str) -> NamedNode {
        self.mk(&format!("domain/{}", enc(slug)))
    }
    pub fn code_list(&self, slug: &str) -> NamedNode {
        self.mk(&format!("codelist/{}", enc(slug)))
    }
    pub fn concept(&self, slug: &str) -> NamedNode {
        self.mk(&format!("concept/{}", enc(slug)))
    }
    pub fn view(&self, name: &str) -> NamedNode {
        self.mk(&format!("view/{}", enc(name)))
    }
    pub fn view_column(&self, view: &str, column: &str) -> NamedNode {
        self.mk(&format!("view/{}/column/{}", enc(view), enc(column)))
    }
    pub fn metric(&self, name: &str) -> NamedNode {
        self.mk(&format!("metric/{}", enc(name)))
    }
    pub fn rule(&self, slug: &str) -> NamedNode {
        self.mk(&format!("rule/{}", enc(slug)))
    }
    pub fn rule_constraint(&self, slug: &str) -> NamedNode {
        self.mk(&format!("rule/{}/constraint", enc(slug)))
    }
    pub fn document(&self, id: &str) -> NamedNode {
        self.mk(&format!("document/{}", enc(id)))
    }
    pub fn concept_scheme(&self) -> NamedNode {
        self.mk("concept/")
    }
    pub fn ontology(&self, domain: &str) -> NamedNode {
        self.mk(&format!("ontology/{}", enc(domain)))
    }
    pub fn ontology_term(&self, domain: &str, local: &str) -> NamedNode {
        self.mk(&format!("ontology/{}#{}", enc(domain), local))
    }
    pub fn revision(&self, n: u64) -> NamedNode {
        self.mk(&format!("revision/{n}"))
    }
    /// The act of publishing a revision.
    pub fn publication(&self, n: u64) -> NamedNode {
        self.mk(&format!("revision/{n}/publication"))
    }
    pub fn agent(&self, who: &str) -> NamedNode {
        self.mk(&format!("agent/{}", enc(who)))
    }
    pub fn activity(&self, id: &str) -> NamedNode {
        self.mk(&format!("activity/{}", enc(id)))
    }
    pub fn dataset(&self, domain: &str) -> NamedNode {
        self.mk(&format!("dataset/{}", enc(domain)))
    }
    pub fn is_local(&self, iri: &str) -> bool {
        iri.starts_with(&self.base)
    }
}

pub fn short_hash(s: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(s.as_bytes());
    hex::encode(&d[..10])
}

#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct TableRef {
    pub source: String,
    pub catalog: String,
    pub schema: String,
    pub table: String,
}

impl TableRef {
    pub fn new(source: &str, catalog: &str, schema: &str, table: &str) -> Self {
        TableRef { source: source.into(), catalog: catalog.into(), schema: schema.into(), table: table.into() }
    }
    /// The name used in SQL: `source.schema.table` (catalogs are folded into the source).
    pub fn sql_name(&self) -> String {
        format!("{}.{}.{}", self.source, self.schema, self.table)
    }
}

#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ColumnRef {
    pub table: TableRef,
    pub column: String,
}

impl ColumnRef {
    pub fn new(table: TableRef, column: &str) -> Self {
        ColumnRef { table, column: column.into() }
    }
    pub fn display(&self) -> String {
        format!("{}.{}", self.table.sql_name(), self.column)
    }
}

/// The datatype of a point in time.
pub fn xsd_datetime() -> NamedNode {
    NamedNode::new_unchecked(format!("{XSD}dateTime"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encodes_native_identifiers() {
        let i = Iris::new("https://kg.acme.example");
        let c = ColumnRef::new(TableRef::new("erp", "erp", "public", "Ship To"), "country/code");
        assert_eq!(i.column(&c).as_str(), "https://kg.acme.example/source/erp/erp/public/Ship%20To/country%2Fcode");
        assert_eq!(dec("Ship%20To"), "Ship To");
        assert_eq!(dec(&enc("Deutschland ü/%")), "Deutschland ü/%");
    }
}
