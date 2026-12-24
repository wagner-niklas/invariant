//! Small operations on the SPARQL algebra.

use super::*;

pub(super) fn join(left: P, right: P) -> P {
    P::Join { left: Box::new(left), right: Box::new(right) }
}

pub(super) fn fingerprint(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

pub(super) fn ground(t: &GroundTerm) -> Term {
    match t {
        GroundTerm::NamedNode(n) => n.clone().into(),
        GroundTerm::Literal(l) => l.clone().into(),
        GroundTerm::Triple(t) => Triple::new(t.subject.clone(), t.predicate.clone(), ground(&t.object)).into(),
    }
}

pub(super) fn variable(t: &TermPattern) -> Option<Variable> {
    if let TermPattern::Variable(v) = t { Some(v.clone()) } else { None }
}

/// The term of a pattern that is named in the text.
pub(super) fn pattern_iri(t: &TriplePattern) -> String {
    match (&t.predicate, &t.object) {
        (NamedNodePattern::NamedNode(p), TermPattern::NamedNode(o)) if p.as_ref() == rdf::TYPE => o.as_str().into(),
        (NamedNodePattern::NamedNode(p), _) => p.as_str().into(),
        _ => String::new(),
    }
}

pub(super) fn path_iris(p: &Path) -> Vec<NamedNode> {
    match p {
        Path::NamedNode(n) => vec![n.clone()],
        Path::Reverse(a) | Path::ZeroOrMore(a) | Path::OneOrMore(a) | Path::ZeroOrOne(a) => path_iris(a),
        Path::Sequence(a, b) | Path::Alternative(a, b) => [path_iris(a), path_iris(b)].concat(),
        Path::NegatedPropertySet(n) => n.clone(),
    }
}

/// Variables that are compared with an IRI.
pub(super) fn iris_compared(e: &E, out: &mut Vec<Variable>) {
    match e {
        E::Equal(a, b) | E::SameTerm(a, b) => match (&**a, &**b) {
            (E::Variable(v), E::NamedNode(_)) | (E::NamedNode(_), E::Variable(v)) => out.push(v.clone()),
            _ => {}
        },
        E::In(a, all) => {
            if let (E::Variable(v), true) = (&**a, all.iter().any(|x| matches!(x, E::NamedNode(_)))) {
                out.push(v.clone());
            }
        }
        E::And(a, b) | E::Or(a, b) => {
            iris_compared(a, out);
            iris_compared(b, out);
        }
        E::Not(a) => iris_compared(a, out),
        _ => {}
    }
}

/// Every pattern inside a pattern, also those of EXISTS.
pub(crate) fn each(p: &P, f: &mut impl FnMut(&P)) {
    fn dynamic(p: &P, f: &mut dyn FnMut(&P)) {
        f(p);
        match p {
            P::Join { left, right } | P::Union { left, right } | P::Minus { left, right } => {
                dynamic(left, f);
                dynamic(right, f);
            }
            P::LeftJoin { left, right, expression } => {
                dynamic(left, f);
                dynamic(right, f);
                expression.iter().for_each(|e| inside(e, f));
            }
            P::Filter { expr, inner } => {
                inside(expr, f);
                dynamic(inner, f);
            }
            P::Extend { inner, expression, .. } => {
                inside(expression, f);
                dynamic(inner, f);
            }
            P::Graph { inner, .. }
            | P::OrderBy { inner, .. }
            | P::Project { inner, .. }
            | P::Distinct { inner }
            | P::Reduced { inner }
            | P::Slice { inner, .. }
            | P::Group { inner, .. }
            | P::Service { inner, .. } => dynamic(inner, f),
            _ => {}
        }
    }
    fn inside(e: &E, f: &mut dyn FnMut(&P)) {
        match e {
            E::Exists(p) => dynamic(p, f),
            E::Not(a) | E::UnaryPlus(a) | E::UnaryMinus(a) => inside(a, f),
            E::And(a, b) | E::Or(a, b) | E::Equal(a, b) => {
                inside(a, f);
                inside(b, f);
            }
            E::If(a, b, c) => [a, b, c].into_iter().for_each(|e| inside(e, f)),
            _ => {}
        }
    }
    dynamic(p, f);
}

pub(crate) fn vars(p: &P) -> HashSet<Variable> {
    let mut all = Vars::new();
    count(p, &mut all);
    all.into_keys().collect()
}

pub(super) fn count_term(t: &TermPattern, out: &mut Vars) {
    if let TermPattern::Variable(v) = t {
        *out.entry(v.clone()).or_default() += 1;
    }
}

pub(super) fn count_triple(t: &TriplePattern, out: &mut Vars) {
    count_term(&t.subject, out);
    count_term(&t.object, out);
    if let NamedNodePattern::Variable(v) = &t.predicate {
        *out.entry(v.clone()).or_default() += 1;
    }
}

pub(super) fn count_step(s: &Step, out: &mut Vars) {
    match s {
        Step::Filter(e) => count_expression(e, out),
        Step::Extend(v, e) => {
            *out.entry(v.clone()).or_default() += 1;
            count_expression(e, out);
        }
        Step::Optional(p, e) => {
            count(p, out);
            e.iter().for_each(|e| count_expression(e, out));
        }
        Step::Minus(p) => count(p, out),
    }
}

/// How often each variable is used in a pattern.
pub(super) fn count(p: &P, out: &mut Vars) {
    let mut one = |v: &Variable| *out.entry(v.clone()).or_default() += 1;
    match p {
        P::Bgp { patterns } => patterns.iter().for_each(|t| count_triple(t, out)),
        P::Path { subject, object, .. } => {
            count_term(subject, out);
            count_term(object, out);
        }
        P::Join { left, right } | P::Union { left, right } | P::Minus { left, right } => {
            count(left, out);
            count(right, out);
        }
        P::LeftJoin { left, right, expression } => {
            count(left, out);
            count(right, out);
            expression.iter().for_each(|e| count_expression(e, out));
        }
        P::Filter { expr, inner } => {
            count_expression(expr, out);
            count(inner, out);
        }
        P::Graph { name, inner } | P::Service { name, inner, .. } => {
            if let NamedNodePattern::Variable(v) = name {
                one(v);
            }
            count(inner, out);
        }
        P::Extend { inner, variable, expression } => {
            one(variable);
            count_expression(expression, out);
            count(inner, out);
        }
        P::Values { variables, .. } => variables.iter().for_each(one),
        P::OrderBy { inner, expression } => {
            for OrderExpression::Asc(e) | OrderExpression::Desc(e) in expression {
                count_expression(e, out);
            }
            count(inner, out);
        }
        P::Project { inner, variables } => {
            variables.iter().for_each(one);
            count(inner, out);
        }
        P::Distinct { inner } | P::Reduced { inner } | P::Slice { inner, .. } => count(inner, out),
        P::Group { inner, variables, aggregates } => {
            variables.iter().for_each(&mut one);
            for (v, a) in aggregates {
                *out.entry(v.clone()).or_default() += 1;
                if let Agg::FunctionCall { expr, .. } = a {
                    count_expression(expr, out);
                }
            }
            count(inner, out);
        }
        #[allow(unreachable_patterns)]
        _ => {}
    }
}

pub(super) fn count_expression(e: &E, out: &mut Vars) {
    match e {
        E::Variable(v) | E::Bound(v) => *out.entry(v.clone()).or_default() += 1,
        E::Or(a, b)
        | E::And(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => {
            count_expression(a, out);
            count_expression(b, out);
        }
        E::In(a, all) => {
            count_expression(a, out);
            all.iter().for_each(|e| count_expression(e, out));
        }
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => count_expression(a, out),
        E::Exists(p) => count(p, out),
        E::If(a, b, c) => [a, b, c].into_iter().for_each(|e| count_expression(e, out)),
        E::Coalesce(all) | E::FunctionCall(_, all) => all.iter().for_each(|e| count_expression(e, out)),
        E::NamedNode(_) | E::Literal(_) => {}
    }
}

/// Blank nodes of patterns as variables, so that their patterns can be answered apart.
pub(super) fn name_blanks(p: &mut P) {
    let term = |t: &mut TermPattern| {
        if let TermPattern::BlankNode(b) = t {
            *t = Variable::new_unchecked(format!("_b{}", b.as_str().replace(['-', '.'], "_"))).into();
        }
    };
    fn expression(e: &mut E) {
        match e {
            E::Exists(p) => name_blanks(p),
            E::Not(a) => expression(a),
            E::And(a, b) | E::Or(a, b) | E::Equal(a, b) => {
                expression(a);
                expression(b);
            }
            E::If(a, b, c) => [a, b, c].into_iter().for_each(|e| expression(e)),
            _ => {}
        }
    }
    match p {
        P::Bgp { patterns } => patterns.iter_mut().for_each(|t| {
            term(&mut t.subject);
            term(&mut t.object);
        }),
        P::Path { subject, object, .. } => {
            term(subject);
            term(object);
        }
        P::Join { left, right } | P::Union { left, right } | P::Minus { left, right } => {
            name_blanks(left);
            name_blanks(right);
        }
        P::LeftJoin { left, right, expression: e } => {
            name_blanks(left);
            name_blanks(right);
            e.iter_mut().for_each(expression);
        }
        P::Filter { expr, inner } => {
            expression(expr);
            name_blanks(inner);
        }
        P::Extend { inner, expression: e, .. } => {
            expression(e);
            name_blanks(inner);
        }
        P::Graph { inner, .. }
        | P::Service { inner, .. }
        | P::OrderBy { inner, .. }
        | P::Project { inner, .. }
        | P::Distinct { inner }
        | P::Reduced { inner }
        | P::Slice { inner, .. }
        | P::Group { inner, .. } => name_blanks(inner),
        _ => {}
    }
}

pub(super) fn split_and(e: E, out: &mut Vec<Step>) {
    if let E::And(a, b) = e {
        split_and(*a, out);
        split_and(*b, out);
    } else {
        out.push(Step::Filter(e));
    }
}

/// The joined patterns of a group and what is done with them afterwards, in order. A step is
/// moved behind a later join only when the join cannot change what it sees.
pub(super) fn flatten(p: P) -> Chain {
    match p {
        P::Filter { expr, inner } => {
            let mut c = flatten(*inner);
            split_and(expr, &mut c.steps);
            c
        }
        P::Extend { inner, variable, expression } => {
            let mut c = flatten(*inner);
            c.steps.push(Step::Extend(variable, expression));
            c
        }
        P::LeftJoin { left, right, expression } => {
            let mut c = flatten(*left);
            c.steps.push(Step::Optional(*right, expression));
            c
        }
        P::Minus { left, right } => {
            let mut c = flatten(*left);
            c.steps.push(Step::Minus(*right));
            c
        }
        P::Join { left, right } => {
            let movable = |c: &Chain, other: &P| {
                let certain: HashSet<Variable> = c.parts.iter().filter(|p| matches!(p, P::Bgp { .. } | P::Path { .. })).flat_map(vars).collect();
                let other = vars(other);
                c.steps.iter().all(|s| {
                    let mut used = Vars::new();
                    count_step(s, &mut used);
                    used.keys().all(|v| certain.contains(v) || !other.contains(v))
                })
            };
            let whole = (*left).clone();
            let (mut a, mut b) = (flatten(*left), flatten((*right).clone()));
            if !movable(&a, &right) {
                a = Chain { parts: vec![whole.clone()], steps: vec![] };
            }
            if !movable(&b, &whole) {
                b = Chain { parts: vec![*right], steps: vec![] };
            }
            a.parts.extend(b.parts);
            a.steps.extend(b.steps);
            a
        }
        p => Chain { parts: vec![p], steps: vec![] },
    }
}
