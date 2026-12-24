//! Turning graph patterns over tables into plans.

use super::*;

impl<'a> Tables<'a> {
    /// Finds what each variable is.
    pub(super) fn look(&mut self, p: &P) -> Result<(), Problem> {
        let mut all = vec![];
        each(p, &mut |p| all.push(p.clone()));
        let mut rows: Vec<(Variable, Known, String)> = vec![];
        let mut nodes: Vec<Variable> = vec![];
        for p in &all {
            match p {
                P::Bgp { patterns } => {
                    for t in patterns {
                        let table = self.table_of(t);
                        match (&t.subject, table) {
                            (TermPattern::Variable(v), Some(k)) => {
                                *self.rows.entry(v.clone()).or_default() += 1;
                                rows.push((v.clone(), k, pattern_iri(t)));
                            }
                            (_, Some(_)) => *self.rows.entry(Variable::new_unchecked("_")).or_default() += 1,
                            (s, None) => {
                                nodes.extend(variable(s));
                                if let (Some(v), NamedNodePattern::NamedNode(p)) = (variable(&t.object), &t.predicate) {
                                    let read = self.engine.ks.read();
                                    if read.store.quads_for_pattern(None, Some(p.as_ref()), None, None).next().is_some_and(|q| q.is_ok_and(|q| matches!(q.object, Term::NamedNode(_)))) {
                                        nodes.push(v);
                                    }
                                }
                            }
                        }
                    }
                }
                P::Path { subject, path, object } => {
                    if let Some(k) = path_iris(path).iter().find(|i| self.column_of(&NamedNodePattern::NamedNode((*i).clone())).is_some()) {
                        return Err(self.place(Problem::new("Between columns, only / and ^ can be used in a path."), k.as_str()));
                    }
                    nodes.extend(variable(subject));
                    nodes.extend(variable(object));
                }
                P::Values { variables, bindings } => {
                    nodes.extend(variables.iter().enumerate().filter(|(i, _)| bindings.iter().any(|b| matches!(b[*i], Some(GroundTerm::NamedNode(_))))).map(|(_, v)| v.clone()))
                }
                P::Filter { expr, .. } => iris_compared(expr, &mut nodes),
                _ => {}
            }
        }
        for (v, k, iri) in rows {
            match self.roles.get(&v) {
                Some(Role::Row(other)) if *other != k => {
                    return Err(self.place(Problem::new(format!("{v} is a row of {}, so it has no columns of {}. Use a second variable for the other table.", other.name(), k.name())), &iri));
                }
                _ => self.roles.insert(v, Role::Row(k)),
            };
        }
        for v in nodes {
            self.roles.entry(v).or_insert(Role::Node);
        }
        Ok(())
    }

    pub(super) fn rewrite<'b>(&'b mut self, p: P) -> BoxFuture<'b, Result<P>> {
        async move {
            Ok(match p {
                P::Group { inner, variables, aggregates } => self.group(*inner, variables, aggregates).await?,
                P::Distinct { inner } if matches!(*inner, P::Project { .. }) => P::Distinct { inner: Box::new(self.project(*inner, Mode::Distinct).await?) },
                P::Reduced { inner } if matches!(*inner, P::Project { .. }) => P::Reduced { inner: Box::new(self.project(*inner, Mode::Distinct).await?) },
                P::Slice { inner, start, length: Some(n) } if matches!(*inner, P::Project { .. }) => {
                    let mode = Mode::First(vec![], start.saturating_add(n));
                    P::Slice { inner: Box::new(self.project(*inner, mode).await?), start, length: Some(n) }
                }
                P::Distinct { inner } => P::Distinct { inner: Box::new(self.rewrite(*inner).await?) },
                P::Reduced { inner } => P::Reduced { inner: Box::new(self.rewrite(*inner).await?) },
                P::Slice { inner, start, length } => P::Slice { inner: Box::new(self.rewrite(*inner).await?), start, length },
                P::Project { inner, variables } => P::Project { inner: Box::new(self.rewrite(*inner).await?), variables },
                P::OrderBy { inner, expression } => P::OrderBy { inner: Box::new(self.rewrite(*inner).await?), expression },
                P::Union { left, right } => P::Union { left: Box::new(self.rewrite(*left).await?), right: Box::new(self.rewrite(*right).await?) },
                P::Graph { name, inner } => {
                    let mut found = None;
                    each(&inner, &mut |p| {
                        if let P::Bgp { patterns } = p {
                            found = found.take().or(patterns.iter().find(|t| self.table_of(t).is_some()).map(pattern_iri))
                        }
                    });
                    if let Some(iri) = found {
                        return Err(self.place(Problem::new("The rows of tables are not in a named graph. Write this pattern outside GRAPH."), &iri).into());
                    }
                    P::Graph { name, inner }
                }
                p @ (P::Values { .. } | P::Service { .. } | P::Path { .. }) => p,
                p => self.chain(p, Mode::Rows).await?,
            })
        }
        .boxed()
    }

    pub(super) async fn project(&mut self, p: P, mode: Mode) -> Result<P> {
        let P::Project { inner, variables } = p else { return self.rewrite(p).await };
        let inner = match (*inner, mode) {
            (P::OrderBy { inner, expression }, Mode::First(_, n)) => P::OrderBy { inner: Box::new(self.chain(*inner, Mode::First(expression.clone(), n)).await?), expression },
            (P::OrderBy { inner, expression }, mode) => P::OrderBy { inner: Box::new(self.chain(*inner, mode).await?), expression },
            (inner, mode) => self.chain(inner, mode).await?,
        };
        Ok(P::Project { inner: Box::new(inner), variables })
    }

    /// Splits a group into what SQL answers and what is left.
    pub(super) async fn plan(&mut self, p: P) -> Result<Plan> {
        let chain = flatten(p);
        let mut plan = Plan::default();
        let mut triples = vec![];
        for part in chain.parts {
            match part {
                P::Bgp { patterns } => {
                    let (rows, graph): (Vec<_>, Vec<_>) = patterns.into_iter().partition(|t| self.table_of(t).is_some());
                    triples.extend(rows);
                    for t in &graph {
                        if let Some(Role::Row(k)) = variable(&t.subject).and_then(|v| self.roles.get(&v)) {
                            let what = match &t.predicate {
                                NamedNodePattern::Variable(p) => {
                                    format!("Name the column instead of {p}, such as {}:{}.", prefixes(k)[0], self.engine.columns_of(k).first().map(|c| enc(c)).unwrap_or_default())
                                }
                                p => format!("{p} is not one of its columns."),
                            };
                            return Err(self.place(Problem::new(format!("{} is a row of {}. {what}", t.subject, k.name())), &pattern_iri(t)).into());
                        }
                    }
                    if !graph.is_empty() {
                        plan.rest.push(P::Bgp { patterns: graph });
                    }
                }
                part => plan.rest.push(part),
            }
        }
        triples.iter().for_each(|t| count_triple(t, &mut plan.own));
        for t in &triples {
            if let Some(v) = variable(&t.subject) {
                *plan.rows.entry(v).or_default() += 1;
            }
        }
        self.required(&mut plan.world, triples).await?;
        if plan.world.aliases.is_empty() {
            plan.kept = chain.steps;
            return Ok(plan);
        }
        // Parameters and short lists of values.
        for part in &plan.rest {
            let P::Values { variables, bindings } = part else { continue };
            for (i, v) in variables.iter().enumerate() {
                let all: Option<Vec<&GroundTerm>> = bindings.iter().map(|b| b[i].as_ref()).collect();
                let Some(all) = all.filter(|a| a.len() <= PUSHED_VALUES) else { continue };
                if let ([one], true) = (all.as_slice(), !plan.world.binds.contains_key(v.as_str())) {
                    plan.constants.insert(v.clone(), (*one).clone());
                }
                let terms: Vec<Term> = all.into_iter().map(ground).collect();
                self.only(&mut plan.world, v, &terms)?;
            }
        }
        let mut seen: HashSet<Variable> = HashSet::new();
        for part in &plan.rest {
            seen.extend(vars(part));
        }
        for step in chain.steps {
            let (mut mentioned, own) = (Vars::new(), step.clone());
            count_step(&step, &mut mentioned);
            let used = match step {
                Step::Filter(e) => match self.expression(&plan, &e)? {
                    Some((sql, _, at)) => {
                        plan.world.where_(at, sql);
                        true
                    }
                    None => false,
                },
                Step::Extend(v, e) if !seen.contains(&v) && !plan.world.binds.contains_key(v.as_str()) => match self.expression(&plan, &e)? {
                    Some((sql, class, at)) if !at.is_empty() => {
                        plan.world.join(&at);
                        let mut used = Vars::new();
                        count_expression(&e, &mut used);
                        let optional = divides(&e) || used.keys().any(|v| plan.world.bind(v).is_some_and(|b| b.optional));
                        plan.world.binds.insert(v.as_str().into(), Bind { is: Is::Value(sql, class), at, optional });
                        true
                    }
                    _ => false,
                },
                Step::Optional(p, None) => self.optional(&mut plan, p, &seen).await?,
                _ => false,
            };
            // A row that is read anyway can have several OPTIONAL columns in one query.
            seen.extend(mentioned.keys().filter(|v| !used || plan.world.of_row(v).is_none_or(|a| plan.world.aliases[a].left.is_some())).cloned());
            if used {
                mentioned.into_iter().for_each(|(v, n)| *plan.own.entry(v).or_default() += n);
                if let Step::Optional(p, _) = &own {
                    each(p, &mut |p| {
                        if let P::Bgp { patterns } = p {
                            patterns.iter().filter_map(|t| variable(&t.subject)).for_each(|v| *plan.rows.entry(v).or_default() += 1)
                        }
                    });
                }
            } else {
                plan.kept.push(own);
            }
        }
        self.narrow_by_graph(&mut plan)?;
        Ok(plan)
    }

    /// Adds patterns that have to match.
    pub(super) async fn required(&mut self, w: &mut World, mut triples: Vec<TriplePattern>) -> Result<()> {
        for t in &mut triples {
            // A row given by its IRI.
            if let TermPattern::NamedNode(n) = &t.subject {
                let table = self.table_of(t).expect("only patterns about tables");
                let Some((k, key)) = self.row_key(n.as_str()).filter(|(k, _)| *k == table) else {
                    return Err(self.place(Problem::new(format!("{n} is not a row of {}.", table.name())), &pattern_iri(t)).into());
                };
                let v = Variable::new_unchecked(format!("_row{:x}", fingerprint(n.as_str())));
                if w.of_row(&v).is_none() {
                    let a = w.alias(k.clone(), v.clone());
                    for (column, value) in key {
                        let c = self.class(&k, &column).await?;
                        w.where_(vec![a], format!("a{a}.{} = {}", ident(&column), as_class(&value, c)));
                    }
                }
                t.subject = v.into();
            }
            if let (Some(k), Some(v)) = (self.table_of(t), variable(&t.subject))
                && w.of_row(&v).is_none()
            {
                w.alias(k, v);
            }
        }
        for a in 0..w.aliases.len() {
            let Alias { table, row, .. } = w.aliases[a].clone();
            let key = self
                .key(&table)
                .into_iter()
                .map(|c| {
                    let sql = format!("a{a}.{}", ident(&c));
                    (c, sql)
                })
                .collect();
            w.binds.entry(row.as_str().into()).or_insert(Bind { is: Is::Row(table, key), at: vec![a], optional: false });
        }
        for t in &triples {
            let (Some((k, column)), Some(row)) = (self.column_of(&t.predicate), variable(&t.subject)) else { continue };
            let a = w.of_row(&row).expect("every row has its table");
            let sql = format!("a{a}.{}", ident(&column));
            let class = self.class(&k, &column).await?;
            w.where_(vec![a], format!("{sql} IS NOT NULL"));
            match &t.object {
                TermPattern::Variable(v) => {
                    let bind = self.value(w, &k, &column, class, a, v)?;
                    match (w.bind(v).cloned(), bind) {
                        (None, Some(b)) => {
                            if let Is::Entity(e) = &b.is {
                                w.where_(vec![a], format!("{e} IS NOT NULL"));
                            }
                            w.binds.insert(v.as_str().into(), b);
                        }
                        (Some(old), Some(new)) => {
                            let [x, y] = [&old.is, &new.is].map(|b| match b {
                                Is::Value(s, _) | Is::Entity(s) => s.clone(),
                                Is::Row(_, key) => key.first().map(|k| k.1.clone()).unwrap_or_default(),
                            });
                            let at = [old.at, new.at].concat();
                            w.join(&at);
                            w.equal.push((at, format!("{x} = {y}")));
                        }
                        (_, None) => {}
                    }
                }
                TermPattern::NamedNode(n) => match self.row_key(n.as_str()) {
                    Some((_, key)) if key.len() == 1 => w.where_(vec![a], format!("{sql} = {}", as_class(&key[0].1, class))),
                    _ => w.where_(vec![a], format!("ENTITY({sql}) = {}", quoted(n.as_str()))),
                },
                TermPattern::Literal(l) => match literal(l).filter(|(_, c)| c.compares(class)) {
                    Some((value, _)) => w.where_(vec![a], format!("{sql} = {value}")),
                    None => return Err(self.mismatch(&format!("{}:{column}", prefixes(&k)[0]), class, l).into()),
                },
                _ => bail!("only values can be the object of a column"),
            }
        }
        Ok(())
    }

    /// What a variable is that stands for a column. `None` when it is a joined row.
    pub(super) fn value(&self, w: &mut World, k: &Known, column: &str, class: Class, a: usize, v: &Variable) -> Result<Option<Bind>, Problem> {
        let sql = format!("a{a}.{}", ident(column));
        let bind = |is| Some(Bind { is, at: vec![a], optional: false });
        Ok(match self.roles.get(v) {
            None => bind(Is::Value(sql, class)),
            Some(Role::Node) => bind(Is::Entity(format!("ENTITY({sql})"))),
            Some(Role::Row(to)) => {
                let iri = self.engine.column_iri(k, column);
                let Some(target) = self.linked(&iri, to) else {
                    let p = Problem::new(format!("{column} is not linked to {}. Confirm the relationship under Knowledge, or compare two columns by using the same variable for both.", to.name()));
                    return Err(self.place(p, &iri));
                };
                if let Some(b) = w.of_row(v) {
                    w.join(&[a, b]);
                    w.equal.push((vec![a, b], format!("{sql} = a{b}.{}", ident(&target))));
                    None
                } else if self.key(to) == [target.clone()] {
                    bind(Is::Row(to.clone(), vec![(target, sql)]))
                } else {
                    return Err(self.place(Problem::new(format!("{column} does not say which single row of {} is meant.", to.name())), &iri));
                }
            }
        })
    }

    /// The column of `to` that a column refers to.
    pub(super) fn linked(&self, column: &str, to: &Known) -> Option<String> {
        let v = self.engine.ks.read();
        let table = self.engine.known_iri(to);
        mapping::targets(v.store, column).into_iter().find_map(|t| Some(dec(t.strip_prefix(&table)?.strip_prefix('/')?)))
    }

    /// The columns that tell one row from another: the primary key, or what others refer to.
    pub(super) fn key(&self, k: &Known) -> Vec<String> {
        let v = self.engine.ks.read();
        let columns = self.engine.columns_of(k);
        let key: Vec<String> = columns.iter().filter(|c| v.store.text(&self.engine.column_iri(k, c), inv::PRIMARY_KEY).as_deref() == Some("true")).cloned().collect();
        if !key.is_empty() {
            return key;
        }
        columns.into_iter().find(|c| !mapping::referrers(v.store, &self.engine.column_iri(k, c)).is_empty()).into_iter().collect()
    }

    /// The table and key in the IRI of a row, such as `…/customers/id=5`.
    pub(super) fn row_key(&self, iri: &str) -> Option<(Known, Vec<(String, String)>)> {
        let (table, key) = iri.rsplit_once('/')?;
        let k = self.known.get(table)?.clone();
        let key = key.split(';').map(|p| p.split_once('=').map(|(c, v)| (dec(c), dec(v)))).collect::<Option<Vec<_>>>()?;
        Some((k, key))
    }

    pub(super) async fn class(&mut self, k: &Known, column: &str) -> Result<Class> {
        let table = k.sql();
        if !self.columns.contains_key(&table) {
            let all = self.engine.check(&format!("SELECT * FROM {table}"), &Params::new()).await?;
            self.columns.insert(table.clone(), all.into_iter().map(|(n, t)| (n, Class::of(&t))).collect());
        }
        match self.columns[&table].iter().find(|c| c.0 == column) {
            Some(c) => Ok(c.1),
            None => Err(self.place(Problem::new(format!("{} has no column {column}.", k.name())), &self.engine.column_iri(k, column)).into()),
        }
    }

    /// Says how a value has to be written to be compared with a column.
    pub(super) fn mismatch(&self, what: &str, class: Class, l: &Literal) -> Problem {
        let p = Problem::new(format!("{what} is {}, so it never equals {l}.", class.words()));
        let Some(right) = class.written(l.value()) else { return p };
        let number = literal(l).is_some_and(|(_, c)| c.number());
        let written: Vec<String> = if number { vec![l.value().to_string()] } else { vec![format!("\"{}\"", l.value()), format!("'{}'", l.value())] };
        let place = written.iter().find_map(|w| {
            let mut all = self.text.match_indices(w.as_str());
            let one = all.next()?.0;
            all.next().is_none().then(|| {
                let end = one + w.len();
                // A type that is written there goes with it.
                let kind = if self.text[end..].starts_with("^^") { self.text[end..].find(|c: char| c.is_whitespace() || matches!(c, ')' | ',' | ';')).unwrap_or(self.text.len() - end) } else { 0 };
                one..end + kind
            })
        });
        let p = Problem { message: format!("{} Write {right}.", p.message), ..p };
        match place {
            Some(r) => p.at(self.text, r.clone()).fix(format!("Write {right}"), self.text, r, &right),
            None => p,
        }
    }

    /// An OPTIONAL about rows that are read anyway, or about one table they refer to.
    pub(super) async fn optional(&mut self, plan: &mut Plan, p: P, seen: &HashSet<Variable>) -> Result<bool> {
        let P::Bgp { patterns } = p else { return Ok(false) };
        if patterns.iter().any(|t| self.table_of(t).is_none() || !matches!(t.subject, TermPattern::Variable(_))) {
            return Ok(false);
        }
        let subjects: Vec<Variable> = patterns.iter().filter_map(|t| variable(&t.subject)).collect::<HashSet<_>>().into_iter().collect();
        let (old, new): (Vec<_>, Vec<_>) = subjects.into_iter().partition(|v| plan.world.of_row(v).is_some());
        let fresh = |v: &Variable| !plan.world.binds.contains_key(v.as_str()) && !seen.contains(v);
        let objects: Vec<Variable> = patterns.iter().filter_map(|t| variable(&t.object)).collect();
        let mut once = HashSet::new();
        if new.len() > 1 || objects.iter().any(|v| !new.contains(v) && (!fresh(v) || !once.insert(v.clone()))) || seen.iter().any(|v| old.contains(v) || new.contains(v)) {
            return Ok(false);
        }
        // Everything that has to be there for the block to match, on both sides of a join.
        let mut w = plan.world.clone();
        let mut present: Vec<String> = vec![];
        let mut binds: Vec<(Variable, Bind)> = vec![];
        let mut needs: Vec<usize> = vec![];
        let mut link = None;
        let joined = match new.first() {
            Some(v) => {
                let Some(Role::Row(k)) = self.roles.get(v).cloned() else { return Ok(false) };
                // Reached before this block, as in `?s orders:customer ?c . OPTIONAL { ?c customers:name ?n }`.
                if let Some(Bind { is: Is::Row(_, key), at, .. }) = w.bind(v).cloned() {
                    let [(target, sql)] = key.as_slice() else { return Ok(false) };
                    let a = w.alias(k, v.clone());
                    present.push(format!("{sql} = a{a}.{}", ident(target)));
                    link = Some((a, format!("a{a}.{}", ident(target))));
                    needs.extend(at);
                    Some(a)
                } else if fresh(v) {
                    Some(w.alias(k, v.clone()))
                } else {
                    return Ok(false);
                }
            }
            None => None,
        };
        for t in &patterns {
            let Some(row) = variable(&t.subject) else { return Ok(false) };
            let a = w.of_row(&row).expect("every row has its table");
            needs.push(a);
            let Some((k, column)) = self.column_of(&t.predicate) else { continue };
            let sql = format!("a{a}.{}", ident(&column));
            let class = self.class(&k, &column).await?;
            match &t.object {
                TermPattern::Variable(v) if Some(v) == new.first() => {
                    let Some(target) = linked_or(self, &k, &column, v)? else { return Ok(false) };
                    let b = joined.expect("the new row has its table");
                    present.push(format!("{sql} = a{b}.{}", ident(&target)));
                    link = Some((b, format!("a{b}.{}", ident(&target))));
                }
                TermPattern::Variable(v) => {
                    present.push(format!("{sql} IS NOT NULL"));
                    let Some(b) = self.value(&mut w, &k, &column, class, a, v)? else { return Ok(false) };
                    if let Is::Entity(e) = &b.is {
                        if joined.is_some() {
                            return Ok(false);
                        }
                        present.push(format!("{e} IS NOT NULL"));
                    }
                    binds.push((v.clone(), b));
                }
                TermPattern::Literal(l) => match literal(l).filter(|(_, c)| c.compares(class)) {
                    Some((value, _)) => present.push(format!("{sql} = {value}")),
                    None => return Err(self.mismatch(&format!("{}:{column}", prefixes(&k)[0]), class, l).into()),
                },
                _ => return Ok(false),
            }
        }
        let there = match (joined, link) {
            (Some(a), Some((_, key))) => {
                w.aliases[a].left = Some(present.join(" AND "));
                format!("{key} IS NOT NULL")
            }
            (Some(_), None) => return Ok(false),
            (None, _) => present.join(" AND "),
        };
        needs.extend(joined);
        w.join(&needs);
        if let (Some(a), Some(v)) = (joined, new.first()) {
            let k = w.aliases[a].table.clone();
            let key = self
                .key(&k)
                .into_iter()
                .map(|c| {
                    let sql = format!("a{a}.{}", ident(&c));
                    (c, sql)
                })
                .collect();
            w.binds.entry(v.as_str().into()).or_insert(Bind { is: Is::Row(k, key), at: vec![a], optional: true });
        }
        let simple = present.len() == 1 && joined.is_none();
        for (v, mut b) in binds {
            let when = |sql: &str| if simple || Some(b.at[0]) == joined { sql.to_string() } else { format!("CASE WHEN {there} THEN {sql} END") };
            b.is = match &b.is {
                Is::Value(s, c) => Is::Value(when(s), *c),
                Is::Entity(s) => Is::Entity(when(s)),
                Is::Row(k, key) => Is::Row(k.clone(), key.iter().map(|(c, s)| (c.clone(), when(s))).collect()),
            };
            b.at = needs.clone();
            b.optional = true;
            w.binds.insert(v.as_str().into(), b);
        }
        plan.world = w;
        Ok(true)
    }

    /// Keeps only rows with one of these values.
    pub(super) fn only(&self, w: &mut World, v: &Variable, terms: &[Term]) -> Result<(), Problem> {
        let Some(Bind { is, at, .. }) = w.bind(v).cloned() else { return Ok(()) };
        let list: Option<Vec<String>> = match &is {
            Is::Entity(_) => terms.iter().map(|t| if let Term::NamedNode(n) = t { Some(quoted(n.as_str())) } else { None }).collect(),
            Is::Value(_, class) => {
                // A single value that was written is worth a word when it cannot fit.
                if let [Term::Literal(l)] = terms
                    && literal(l).is_none_or(|(_, c)| !c.compares(*class))
                {
                    return Err(self.mismatch(&v.to_string(), *class, l));
                }
                terms.iter().map(|t| if let Term::Literal(l) = t { literal(l).filter(|(_, c)| c.compares(*class)).map(|l| l.0) } else { None }).collect()
            }
            Is::Row(..) => None,
        };
        if let (Some(mut list), Is::Entity(sql) | Is::Value(sql, _)) = (list, &is) {
            list.sort();
            list.dedup();
            w.where_(at, if list.is_empty() { "false".into() } else { format!("{sql} IN ({})", list.join(", ")) });
        }
        Ok(())
    }

    /// Asks the graph which values can match at all, when they are few.
    pub(super) fn narrow_by_graph(&mut self, plan: &mut Plan) -> Result<()> {
        let simple: Vec<P> = plan
            .rest
            .iter()
            .filter(|p| matches!(p, P::Path { .. } | P::Graph { .. }))
            .cloned()
            .chain(plan.rest.iter().filter_map(|p| if let P::Bgp { patterns } = p { Some(patterns) } else { None }).flatten().map(|t| P::Bgp { patterns: vec![t.clone()] }))
            .collect();
        let shared: Vec<Variable> = plan.world.binds.keys().map(Variable::new_unchecked).filter(|v| simple.iter().any(|p| vars(p).contains(v))).collect();
        for v in shared {
            // Only what is connected with it, or unrelated patterns would multiply.
            let mut reached = HashSet::from([v.clone()]);
            let mut used = vec![false; simple.len()];
            while let Some(i) = (0..simple.len()).find(|i| !used[*i] && vars(&simple[*i]).iter().any(|x| reached.contains(x))) {
                used[i] = true;
                reached.extend(vars(&simple[i]));
            }
            let inner = simple.iter().zip(&used).filter(|(_, u)| **u).map(|(p, _)| p.clone()).reduce(join).unwrap_or_default();
            let pattern = P::Slice { inner: Box::new(P::Distinct { inner: Box::new(P::Project { inner: Box::new(inner), variables: vec![v.clone()] }) }), start: 0, length: Some(PUSHED_VALUES + 1) };
            let found = self.engine.ks.query(Query::Select { dataset: None, pattern, base_iri: None }, None)?.table()?;
            if found.rows.len() <= PUSHED_VALUES {
                let terms: Vec<Term> = found.rows.into_iter().filter_map(|mut r| r.pop().flatten()).collect();
                if terms.len() != 1 || !matches!(plan.world.bind(&v), Some(Bind { is: Is::Value(..), .. })) || matches!(&terms[0], Term::Literal(l) if literal(l).is_some()) {
                    self.only(&mut plan.world, &v, &terms).ok();
                }
            }
        }
        Ok(())
    }

    /// One group of patterns: rows from the sources, joined with what the graph answers.
    pub(super) fn chain<'b>(&'b mut self, p: P, mode: Mode) -> BoxFuture<'b, Result<P>> {
        self.chained(p, mode).boxed()
    }

    pub(super) async fn chained(&mut self, p: P, mode: Mode) -> Result<P> {
        let plan = self.plan(p).await?;
        let mut parts = vec![];
        if !plan.world.aliases.is_empty() {
            let needed: BTreeSet<String> = plan
                .world
                .binds
                .keys()
                .filter(|v| {
                    let v = Variable::new_unchecked(v.as_str());
                    self.mentions.get(&v).copied().unwrap_or(0) > plan.own.get(&v).copied().unwrap_or(0)
                })
                .cloned()
                .collect();
            let roots = plan.world.roots();
            let alone = roots.len() == 1 && plan.rest.is_empty() && plan.kept.is_empty();
            for root in roots {
                let out: Vec<&String> = needed.iter().filter(|v| plan.world.root(plan.world.binds[*v].at[0]) == root).collect();
                let numbered = out.iter().any(|v| matches!(&plan.world.binds[*v].is, Is::Row(_, key) if key.is_empty()));
                let mut end = String::new();
                if let (Mode::First(order, n), true) = (&mode, alone) {
                    let mut by = vec![];
                    for o in order {
                        let (e, way) = match o {
                            OrderExpression::Asc(e) => (e, "ASC NULLS FIRST"),
                            OrderExpression::Desc(e) => (e, "DESC NULLS LAST"),
                        };
                        by.push(self.expression(&plan, e)?.map(|(s, ..)| format!("{s} {way}")));
                    }
                    if let Some(by) = by.into_iter().collect::<Option<Vec<_>>>() {
                        end = format!("{} LIMIT {n}", if by.is_empty() { String::new() } else { format!(" ORDER BY {}", by.join(", ")) });
                    }
                }
                parts.push(self.rows(&plan, root, &out, &[], matches!(mode, Mode::Distinct) && !numbered, &end).await?);
            }
        }
        self.finish(parts, plan.rest, plan.kept).await
    }

    /// Joins the parts of a group again and applies what is left of its steps.
    pub(super) async fn finish(&mut self, mut parts: Vec<P>, rest: Vec<P>, kept: Vec<Step>) -> Result<P> {
        for p in rest {
            parts.push(if matches!(p, P::Bgp { .. }) { p } else { self.rewrite(p).await? });
        }
        let mut out = parts.into_iter().reduce(join).unwrap_or_default();
        for step in kept {
            out = match step {
                Step::Filter(e) => P::Filter { expr: self.exists(e).await?, inner: Box::new(out) },
                Step::Extend(variable, e) => P::Extend { inner: Box::new(out), variable, expression: self.exists(e).await? },
                Step::Optional(p, e) => P::LeftJoin {
                    left: Box::new(out),
                    right: Box::new(self.rewrite(p).await?),
                    expression: match e {
                        Some(e) => Some(self.exists(e).await?),
                        None => None,
                    },
                },
                Step::Minus(p) => P::Minus { left: Box::new(out), right: Box::new(self.chain(p, Mode::Distinct).await?) },
            };
        }
        Ok(out)
    }

    /// Reads the patterns inside EXISTS.
    pub(super) fn exists<'b>(&'b mut self, e: E) -> BoxFuture<'b, Result<E>> {
        async move {
            macro_rules! two {
                ($k:ident, $a:expr, $b:expr) => {
                    E::$k(Box::new(self.exists(*$a).await?), Box::new(self.exists(*$b).await?))
                };
            }
            Ok(match e {
                E::Exists(p) => E::Exists(Box::new(self.chain(*p, Mode::Distinct).await?)),
                E::Not(a) => E::Not(Box::new(self.exists(*a).await?)),
                E::And(a, b) => two!(And, a, b),
                E::Or(a, b) => two!(Or, a, b),
                E::Equal(a, b) => two!(Equal, a, b),
                E::If(a, b, c) => E::If(Box::new(self.exists(*a).await?), Box::new(self.exists(*b).await?), Box::new(self.exists(*c).await?)),
                e => e,
            })
        }
        .boxed()
    }
}

pub(super) fn linked_or(t: &Tables, k: &Known, column: &str, v: &Variable) -> Result<Option<String>, Problem> {
    let Some(Role::Row(to)) = t.roles.get(v) else { return Ok(None) };
    let iri = t.engine.column_iri(k, column);
    match t.linked(&iri, to) {
        Some(target) => Ok(Some(target)),
        None => {
            Err(t.place(Problem::new(format!("{column} is not linked to {}. Confirm the relationship under Knowledge, or compare two columns by using the same variable for both.", to.name())), &iri))
        }
    }
}
