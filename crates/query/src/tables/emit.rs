//! Writing expressions, groups and rows as SQL.

use super::*;

impl<'a> Tables<'a> {
    /// An expression as SQL that is true, false or unknown exactly when SPARQL's is true, false
    /// or an error.
    pub(super) fn expression(&self, plan: &Plan, e: &E) -> Result<Option<(String, Class, Vec<usize>)>, Problem> {
        macro_rules! sql {
            ($e:expr) => {
                match self.expression(plan, $e)? {
                    Some(x) => x,
                    None => return Ok(None),
                }
            };
        }
        let both = |a: Vec<usize>, b: Vec<usize>| [a, b].concat().into_iter().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        let compare = |a: &E, op: &str, b: &E| -> Result<Option<(String, Class, Vec<usize>)>, Problem> {
            for (x, y) in [(a, b), (b, a)] {
                if let (E::Variable(v), E::NamedNode(n)) = (x, y) {
                    return Ok(match plan.world.bind(v) {
                        Some(Bind { is: Is::Entity(s), at, .. }) if op == "=" => Some((format!("{s} = {}", quoted(n.as_str())), Class::Boolean, at.clone())),
                        _ => None,
                    });
                }
                if let (E::Variable(v), E::Literal(l)) = (x, y)
                    && let Some(Bind { is: Is::Value(_, class), .. }) = plan.world.bind(v)
                    && literal(l).is_some_and(|(_, c)| !c.compares(*class))
                {
                    return Err(self.mismatch(&v.to_string(), *class, l));
                }
            }
            let (x, y) = (self.expression(plan, a)?, self.expression(plan, b)?);
            Ok(match (x, y) {
                (Some((x, cx, ax)), Some((y, cy, ay))) if cx.compares(cy) => Some((format!("({x} {op} {y})"), Class::Boolean, both(ax, ay))),
                _ => None,
            })
        };
        let number = |a: &E, op: &str, b: &E| -> Result<Option<(String, Class, Vec<usize>)>, Problem> {
            let (x, y) = (self.expression(plan, a)?, self.expression(plan, b)?);
            Ok(match (x, y) {
                (Some((x, cx, ax)), Some((y, cy, ay))) if cx.number() && cy.number() && !(op == "/" && cx != Class::Double && cy != Class::Double) => {
                    let class = if [cx, cy].contains(&Class::Double) {
                        Class::Double
                    } else if [cx, cy].contains(&Class::Decimal) {
                        Class::Decimal
                    } else {
                        Class::Integer
                    };
                    // Dividing by 0 is an error in SPARQL and no value here.
                    let y = if op == "/" { format!("NULLIF({y}, 0)") } else { y };
                    Some((format!("({x} {op} {y})"), class, both(ax, ay)))
                }
                _ => None,
            })
        };
        Ok(match e {
            E::Variable(v) => match (plan.constants.get(v), plan.world.bind(v)) {
                (Some(GroundTerm::Literal(l)), _) => literal(l).map(|(s, c)| (s, c, vec![])),
                (None, Some(Bind { is: Is::Value(s, c), at, .. })) => Some((s.clone(), *c, at.clone())),
                _ => None,
            },
            E::Literal(l) => literal(l).map(|(s, c)| (s, c, vec![])),
            E::And(a, b) | E::Or(a, b) => {
                let (x, y) = (sql!(a), sql!(b));
                if x.1 != Class::Boolean || y.1 != Class::Boolean {
                    return Ok(None);
                }
                let op = if matches!(e, E::And(..)) { "AND" } else { "OR" };
                Some((format!("({} {op} {})", x.0, y.0), Class::Boolean, both(x.2, y.2)))
            }
            E::Not(a) => {
                let (s, c, at) = sql!(a);
                (c == Class::Boolean).then(|| (format!("(NOT {s})"), Class::Boolean, at))
            }
            E::Equal(a, b) => compare(a, "=", b)?,
            E::Greater(a, b) => compare(a, ">", b)?,
            E::GreaterOrEqual(a, b) => compare(a, ">=", b)?,
            E::Less(a, b) => compare(a, "<", b)?,
            E::LessOrEqual(a, b) => compare(a, "<=", b)?,
            E::In(a, all) => {
                let mut out: Option<(String, Class, Vec<usize>)> = None;
                for b in all {
                    let Some((s, c, at)) = compare(a, "=", b)? else { return Ok(None) };
                    out = Some(match out {
                        Some((o, _, old)) => (format!("{o} OR {s}"), c, both(old, at)),
                        None => (s, c, at),
                    });
                }
                out.map(|(s, c, at)| (format!("({s})"), c, at))
            }
            E::Add(a, b) => number(a, "+", b)?,
            E::Subtract(a, b) => number(a, "-", b)?,
            E::Multiply(a, b) => number(a, "*", b)?,
            E::Divide(a, b) => number(a, "/", b)?,
            E::Bound(v) => plan.world.bind(v).and_then(|b| {
                let sql = match &b.is {
                    Is::Value(s, _) | Is::Entity(s) => s,
                    Is::Row(_, key) => &key.first()?.1,
                };
                Some((format!("({sql} IS NOT NULL)"), Class::Boolean, b.at.clone()))
            }),
            E::FunctionCall(f, args) => {
                let mut all = vec![];
                for a in args {
                    all.push(sql!(a));
                }
                let at = all.iter().fold(vec![], |at, a| both(at, a.2.clone()));
                let text = all.iter().all(|a| a.1 == Class::Text);
                let s: Vec<&str> = all.iter().map(|a| a.0.as_str()).collect();
                let day = all.first().is_some_and(|a| matches!(a.1, Class::Date | Class::Time));
                let (sql, class) = match (f, s.as_slice()) {
                    (Function::Str, [a]) if text => (a.to_string(), Class::Text),
                    (Function::LCase, [a]) if text => (format!("lower({a})"), Class::Text),
                    (Function::UCase, [a]) if text => (format!("upper({a})"), Class::Text),
                    (Function::StrLen, [a]) if text => (format!("character_length({a})"), Class::Integer),
                    (Function::Contains, [a, b]) if text => (format!("(strpos({a}, {b}) > 0)"), Class::Boolean),
                    (Function::StrStarts, [a, b]) if text => (format!("starts_with({a}, {b})"), Class::Boolean),
                    (Function::StrEnds, [a, b]) if text => (format!("ends_with({a}, {b})"), Class::Boolean),
                    (Function::Year, [a]) if day => (format!("CAST(date_part('year', {a}) AS BIGINT)"), Class::Integer),
                    (Function::Month, [a]) if day => (format!("CAST(date_part('month', {a}) AS BIGINT)"), Class::Integer),
                    (Function::Day, [a]) if day => (format!("CAST(date_part('day', {a}) AS BIGINT)"), Class::Integer),
                    _ => return Ok(None),
                };
                Some((sql, class, at))
            }
            _ => None,
        })
    }

    pub(super) async fn group(&mut self, inner: P, variables: Vec<Variable>, aggregates: Vec<(Variable, Agg)>) -> Result<P> {
        let plan = self.plan(inner.clone()).await?;
        if plan.world.aliases.is_empty() || plan.world.roots().len() != 1 {
            return Ok(P::Group { inner: Box::new(self.chain(inner, Mode::Rows).await?), variables, aggregates });
        }
        let root = *plan.world.roots().first().expect("one");
        let single = plan.world.aliases.len() == 1;
        // The argument of an aggregate in SQL, and whether every row has it.
        let argument = |t: &Self, e: &E| -> Result<Option<(String, Class, bool)>, Problem> {
            if let E::Variable(v) = e {
                return Ok(match plan.world.bind(v) {
                    Some(Bind { is: Is::Row(_, key), optional: false, .. }) if key.is_empty() && single => Some(("*".into(), Class::Text, true)),
                    Some(Bind { is: Is::Row(_, key), optional, .. }) if key.len() == 1 => Some((key[0].1.clone(), Class::Text, !optional)),
                    Some(Bind { is: Is::Entity(s), optional, .. }) => Some((s.clone(), Class::Text, !optional)),
                    Some(Bind { is: Is::Value(s, c), optional, .. }) => Some((s.clone(), *c, !optional)),
                    _ => None,
                });
            }
            let mut used = Vars::new();
            count_expression(e, &mut used);
            let certain = used.keys().all(|v| plan.world.bind(v).is_some_and(|b| !b.optional)) && !divides(e);
            Ok(t.expression(&plan, e)?.map(|(s, c, _)| (s, c, certain)))
        };
        let pure = plan.rest.is_empty() && plan.kept.is_empty() && variables.iter().all(|v| matches!(plan.world.bind(v), Some(b) if !matches!(&b.is, Is::Row(_, key) if key.is_empty())));
        if pure {
            let mut out = vec![];
            for (v, a) in &aggregates {
                out.push(match a {
                    Agg::CountSolutions { distinct: false } => Some((v.clone(), "COUNT(*)".to_string(), Class::Integer)),
                    Agg::CountSolutions { .. } => None,
                    Agg::FunctionCall { name, expr, distinct } => match (name, argument(self, expr)?) {
                        // Rows without a key are all different.
                        (AggFn::Count, Some((s, ..))) if s == "*" => Some((v.clone(), "COUNT(*)".into(), Class::Integer)),
                        (_, Some((s, ..))) if s == "*" => None,
                        (AggFn::Count, Some((s, ..))) => Some((v.clone(), format!("COUNT({}{s})", if *distinct { "DISTINCT " } else { "" }), Class::Integer)),
                        (AggFn::Sum, Some((s, c, true))) if c.number() => Some((v.clone(), format!("COALESCE(SUM({}{s}), 0)", if *distinct { "DISTINCT " } else { "" }), c)),
                        (AggFn::Avg, Some((s, c, true))) if c.number() => {
                            Some((v.clone(), format!("COALESCE(AVG({}{s}), 0)", if *distinct { "DISTINCT " } else { "" }), if c == Class::Integer { Class::Decimal } else { c }))
                        }
                        (AggFn::Min, Some((s, c, true))) if !is_node(&plan, expr) => Some((v.clone(), format!("MIN({s})"), c)),
                        (AggFn::Max, Some((s, c, true))) if !is_node(&plan, expr) => Some((v.clone(), format!("MAX({s})"), c)),
                        _ => None,
                    },
                });
            }
            if let Some(out) = out.into_iter().collect::<Option<Vec<_>>>() {
                let names: Vec<String> = variables.iter().map(|v| v.as_str().to_string()).collect();
                return self.rows(&plan, root, &names.iter().collect::<Vec<_>>(), &out, false, "").await;
            }
        }
        // Together with the graph: first per value, then over the join.
        let mut outside = Vars::new();
        plan.rest.iter().for_each(|p| count(p, &mut outside));
        plan.kept.iter().for_each(|s| count_step(s, &mut outside));
        variables.iter().for_each(|v| *outside.entry(v.clone()).or_default() += 1);
        let (mut partial, mut last, mut after): (Vec<(Variable, String, Class)>, Vec<(Variable, Agg)>, Vec<(Variable, E)>) = (vec![], vec![], vec![]);
        let sum = |v: &Variable| Agg::FunctionCall { name: AggFn::Sum, expr: E::Variable(v.clone()), distinct: false };
        let mut possible = true;
        for (v, a) in &aggregates {
            let (first, second) = (self.name("part"), self.name("part"));
            match a {
                Agg::CountSolutions { distinct: false } => {
                    partial.push((first.clone(), "COUNT(*)".into(), Class::Integer));
                    last.push((v.clone(), sum(&first)));
                }
                Agg::CountSolutions { .. } => possible = false,
                Agg::FunctionCall { name, expr, distinct } => {
                    let read = if *distinct { None } else { argument(self, expr)? };
                    match (name, read) {
                        (AggFn::Count, Some((s, ..))) => {
                            partial.push((first.clone(), format!("COUNT({s})"), Class::Integer));
                            last.push((v.clone(), sum(&first)));
                        }
                        (AggFn::Sum, Some((s, c, true))) if c.number() => {
                            partial.push((first.clone(), format!("SUM({s})"), c));
                            last.push((v.clone(), sum(&first)));
                        }
                        (AggFn::Avg, Some((s, c, true))) if c.number() => {
                            partial.push((first.clone(), format!("SUM({s})"), c));
                            partial.push((second.clone(), format!("COUNT({s})"), Class::Integer));
                            let (total, n) = (self.name("sum"), self.name("sum"));
                            last.push((total.clone(), sum(&first)));
                            last.push((n.clone(), sum(&second)));
                            let zero = E::Literal(Literal::from(0));
                            after.push((
                                v.clone(),
                                E::If(
                                    Box::new(E::Equal(Box::new(E::Variable(n.clone())), Box::new(zero.clone()))),
                                    Box::new(zero),
                                    Box::new(E::Divide(Box::new(E::Variable(total)), Box::new(E::Variable(n)))),
                                ),
                            ));
                        }
                        // These do not mind repeated rows, so the value itself is enough.
                        (AggFn::Min | AggFn::Max | AggFn::Sample, _) => {
                            count_expression(expr, &mut outside);
                            last.push((v.clone(), a.clone()));
                        }
                        (_, _) if *distinct => {
                            count_expression(expr, &mut outside);
                            last.push((v.clone(), a.clone()));
                        }
                        _ => possible = false,
                    }
                }
            }
        }
        let keys: Vec<&String> = plan.world.binds.keys().filter(|v| outside.contains_key(&Variable::new_unchecked(v.as_str()))).collect();
        if !possible || keys.iter().any(|v| matches!(&plan.world.binds[*v].is, Is::Row(_, key) if key.is_empty())) {
            return Ok(P::Group { inner: Box::new(self.chain(inner, Mode::Rows).await?), variables, aggregates });
        }
        let counted = self.name("part");
        if partial.is_empty() {
            partial.push((counted, "COUNT(*)".into(), Class::Integer));
        }
        let end = if keys.is_empty() { " HAVING COUNT(*) > 0" } else { "" };
        let rows = self.rows(&plan, root, &keys, &partial, false, end).await?;
        let inner = self.finish(vec![rows], plan.rest, plan.kept).await?;
        let grouped = P::Group { inner: Box::new(inner), variables, aggregates: last };
        Ok(after.into_iter().fold(grouped, |p, (variable, expression)| P::Extend { inner: Box::new(p), variable, expression }))
    }

    pub(super) fn name(&mut self, what: &str) -> Variable {
        self.fresh += 1;
        Variable::new_unchecked(format!("_{what}{}", self.fresh))
    }

    /// Runs the SQL of one connected set of tables. Its rows as VALUES.
    pub(super) async fn rows(&mut self, plan: &Plan, root: usize, out: &[&String], aggregates: &[(Variable, String, Class)], distinct: bool, end: &str) -> Result<P> {
        let w = &plan.world;
        let mut select: Vec<String> = vec![];
        for v in out {
            match &w.binds[*v].is {
                Is::Value(s, _) | Is::Entity(s) => select.push(s.clone()),
                Is::Row(k, key) if key.is_empty() => {
                    let v = Variable::new_unchecked(v.as_str());
                    let elsewhere = self.rows.get(&v).copied().unwrap_or(0) > plan.rows.get(&v).copied().unwrap_or(0);
                    if elsewhere || (0..w.aliases.len()).filter(|a| w.root(*a) == root).count() > 1 {
                        bail!(Problem::new(format!("The rows of {} have no key, so {v} cannot be compared or shown. Select its columns instead.", k.name())));
                    }
                    select.push("row_number() OVER ()".into());
                }
                Is::Row(_, key) => select.extend(key.iter().map(|k| k.1.clone())),
            }
        }
        let keys = select.len();
        select.extend(aggregates.iter().map(|a| a.1.clone()));
        if select.is_empty() {
            select.push("1".into());
        }
        let columns: Vec<String> = select.iter().enumerate().map(|(i, s)| format!("{s} AS c{i}")).collect();
        // Each table after one it is joined with.
        let mine: Vec<usize> = (0..w.aliases.len()).filter(|a| w.root(*a) == root).collect();
        let (mut placed, mut used) = (vec![], vec![false; w.equal.len()]);
        let mut from = String::new();
        let required: Vec<usize> = mine.iter().copied().filter(|a| w.aliases[*a].left.is_none()).collect();
        while placed.len() < required.len() {
            let next = required
                .iter()
                .copied()
                .filter(|a| !placed.contains(a))
                .max_by_key(|a| (w.equal.iter().any(|(at, _)| at.contains(a) && at.iter().any(|b| placed.contains(b))), std::cmp::Reverse(*a)))
                .expect("one is left");
            placed.push(next);
            let on: Vec<&str> = w
                .equal
                .iter()
                .enumerate()
                .filter(|(i, (at, _))| !used[*i] && at.iter().all(|a| placed.contains(a)))
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
                .into_iter()
                .map(|i| {
                    used[i] = true;
                    w.equal[i].1.as_str()
                })
                .collect();
            let table = format!("{} a{next}", w.aliases[next].table.sql());
            from += &match (placed.len(), on.is_empty()) {
                (1, true) => table,
                (1, false) => format!("{table} JOIN (SELECT 1) one ON {}", on.join(" AND ")),
                (_, true) => format!(" CROSS JOIN {table}"),
                (_, false) => format!(" JOIN {table} ON {}", on.join(" AND ")),
            };
        }
        for a in mine.iter().filter(|a| w.aliases[**a].left.is_some()) {
            from += &format!(" LEFT JOIN {} a{a} ON {}", w.aliases[*a].table.sql(), w.aliases[*a].left.as_deref().unwrap_or_default());
        }
        let mut wheres: Vec<&str> = vec![];
        for (at, s) in &w.wheres {
            if at.first().is_none_or(|a| w.root(*a) == root) && !wheres.contains(&s.as_str()) {
                wheres.push(s);
            }
        }
        let mut sql = format!("SELECT {}{} FROM {from}", if distinct { "DISTINCT " } else { "" }, columns.join(", "));
        if !wheres.is_empty() {
            sql += &format!(" WHERE {}", wheres.join(" AND "));
        }
        if !aggregates.is_empty() && keys > 0 {
            sql += &format!(" GROUP BY {}", (1..=keys).map(|i| i.to_string()).collect::<Vec<_>>().join(", "));
        }
        sql += end;
        let variables: Vec<Variable> = out.iter().map(|v| Variable::new_unchecked(v.as_str())).chain(aggregates.iter().map(|a| a.0.clone())).collect();
        self.sql.push(sql.clone());
        self.classes.extend(out.iter().map(|v| (Variable::new_unchecked(v.as_str()), if let Is::Value(_, c) = &w.binds[*v].is { *c } else { Class::Text })));
        self.classes.extend(aggregates.iter().map(|a| (a.0.clone(), a.2)));
        let rows = if self.check {
            self.engine.check(&sql, &Params::new()).await?;
            vec![]
        } else {
            let r = self.engine.rows_of(&sql).await?;
            self.calls.extend(r.source_calls);
            r.rows
        };
        if variables.is_empty() {
            return Ok(P::Values { variables: vec![self.name("row")], bindings: rows.iter().map(|_| vec![None]).collect() });
        }
        let mut bindings = Vec::with_capacity(rows.len());
        for row in rows {
            let mut cells = row.iter();
            let mut line: Vec<Option<GroundTerm>> = Vec::with_capacity(variables.len());
            for v in out {
                line.push(match &w.binds[*v].is {
                    Is::Value(_, c) => cells.next().and_then(|v| c.term(v)).map(GroundTerm::Literal),
                    Is::Entity(_) => cells.next().and_then(Value::as_str).map(|s| GroundTerm::NamedNode(vocab::nn(s))),
                    Is::Row(k, key) => {
                        let table = self.engine.known_iri(k);
                        let names = if key.is_empty() { vec!["row"] } else { key.iter().map(|k| k.0.as_str()).collect() };
                        let parts: Option<Vec<String>> = names
                            .into_iter()
                            .map(|n| match cells.next() {
                                None | Some(Value::Null) => None,
                                Some(Value::String(s)) => Some(format!("{}={}", enc(n), enc(s))),
                                Some(v) => Some(format!("{}={}", enc(n), enc(&v.to_string()))),
                            })
                            .collect::<Vec<_>>()
                            .into_iter()
                            .collect();
                        parts.map(|p| GroundTerm::NamedNode(vocab::nn(&format!("{table}/{}", p.join(";")))))
                    }
                });
            }
            line.extend(aggregates.iter().map(|(_, _, c)| cells.next().and_then(|v| c.term(v)).map(GroundTerm::Literal)));
            bindings.push(line);
        }
        Ok(P::Values { variables, bindings })
    }
}

/// A value from an IRI, to compare with a column.
pub(super) fn as_class(value: &str, class: Class) -> String {
    match class {
        Class::Integer if value.parse::<i64>().is_ok() => value.to_string(),
        Class::Text => quoted(value),
        _ => format!(
            "CAST({} AS {})",
            quoted(value),
            match class {
                Class::Integer => "BIGINT",
                Class::Decimal => "DECIMAL(38, 10)",
                Class::Double => "DOUBLE",
                Class::Boolean => "BOOLEAN",
                Class::Date => "DATE",
                _ => "TIMESTAMP",
            }
        ),
    }
}

pub(super) fn is_node(plan: &Plan, e: &E) -> bool {
    matches!(e, E::Variable(v) if !matches!(plan.world.bind(v), Some(Bind { is: Is::Value(..), .. })))
}
