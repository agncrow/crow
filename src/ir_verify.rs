//! The IR checked before either backend sees it (docs/bug-classes.md §2).
//!
//! The lowering decides every type once; the interpreter walks what it
//! decided and the Rust backend prints it. A lowering that decides wrongly
//! showed up late and far away: a Rust compile error in the generated
//! program, or a value the interpreter carried where its type said it could
//! not be. This pass walks every body of a lowered program with the
//! bindings in scope and checks that the parts agree with each other: every
//! local read is bound and read at its binding's type, every value fits the
//! slot it is stored in, a decision is made on a boolean that cannot fail,
//! a loop walks something with items, a call hands a function what its
//! parameters take, a conversion converts what it says it does. A program
//! that fails it is a bug in the lowering, reported as one, never a program
//! the user must change.

use std::collections::HashMap;

use crate::ir::*;

/// Whether the lowering checks what it made, and what it does with a
/// finding.
pub enum Mode {
    Off,
    /// Print each finding and go on (`CROW_IR_VERIFY=report`).
    Report,
    /// Refuse the program as the lowering's bug: every build, unless
    /// `CROW_IR_VERIFY` says otherwise (`off`, or `report` to print the
    /// findings and run on). A release binary had skipped the check, so a
    /// lowering slip reached the backends silently — the interpreter
    /// computing around it where it could, the compiled program not
    /// building — and the pass costs one walk of the IR.
    Strict,
}

pub fn mode() -> Mode {
    match std::env::var("CROW_IR_VERIFY").as_deref() {
        Ok("off") => Mode::Off,
        Ok("report") => Mode::Report,
        _ => Mode::Strict,
    }
}

/// What the checks found, one line each: the body, the line, what
/// disagrees. Empty for a program whose parts agree.
#[cfg(test)]
pub fn verify(program: &Program) -> Vec<String> {
    verify_in(program, &HashMap::new(), &[])
}

/// `verify`, for a session's fragment: the names earlier fragments bound
/// are in scope for its main, with their types, and the functions they
/// defined (`earlier`) are the fragment's to call — one it defines again is
/// its own.
pub fn verify_in<'p>(program: &'p Program, known: &HashMap<String, Ty>, earlier: &[&'p Fn]) -> Vec<String> {
    let mut v = Verifier::new(program);
    for f in earlier {
        v.fns.entry(f.name.as_str()).or_insert(*f);
    }
    for part in &program.parts {
        for f in &part.facts {
            v.body = format!("fact {}", f.name);
            v.line = f.line;
            let t = v.expr(&f.default);
            // a refused default is a result of the fact's type: the payload
            // is what the fact holds
            let t = if f.refuses && t.is_result() { t.payload().clone() } else { t };
            if f.refuses && !f.default.ty().is_result() {
                v.found(format!("the fact refuses a failed default, but its default ({}) cannot fail", f.default.ty()));
            }
            if !fits(&t, &f.ty) {
                v.found(format!("the default ({}) does not fit the fact's type {}", t, f.ty));
            }
        }
        for d in &part.derives {
            v.body = format!("derive {}", d.name);
            v.kind = None;
            v.testing = false;
            v.ret = Some(d.ty.clone());
            v.scopes = vec![HashMap::new()];
            v.block(&d.body);
        }
        // the original of a specialized function is never run or compiled:
        // its clones are, and its signature is every call's types joined
        let specialized: std::collections::HashSet<&str> = part
            .fns
            .iter()
            .filter(|f| crate::ir::is_copy(&f.name))
            .map(|f| crate::ir::copy_base(&f.name))
            .collect();
        let reached = crate::ir::reached_fns(part);
        for f in &part.fns {
            if specialized.contains(f.name.as_str()) {
                continue;
            }
            v.runs = reached.contains(&f.name) || reached.contains(crate::ir::made_base(&f.name));
            v.body = format!("fn {}", f.name);
            v.line = 0;
            // a builtin written in Crow answers what its row states: the
            // kind, and whether it can fail (a body typed as fallible
            // where the row never fails would not build compiled)
            if let Some(row) = crow_row_of(&f.name) {
                let fails = matches!(row.fails, crate::table::Fails::Value(_));
                let want = row.ret.ty();
                if f.ret.is_result() != fails {
                    v.found(format!("answers {}, but its row ({}) {}", f.ret, row.id, if fails { "can fail" } else { "never fails" }));
                } else if want != Ty::Unknown && !fits(f.ret.payload(), &want) {
                    v.found(format!("answers {}, but its row ({}) answers {}", f.ret, row.id, want));
                }
            }
            v.kind = Some(f.kind);
            v.testing = false;
            v.ret = Some(f.ret.clone());
            v.scopes = vec![f.params.iter().cloned().collect()];
            v.block(&f.body);
        }
        v.runs = true;
        for t in &part.tests {
            v.body = format!("test {}", t.name.clone().unwrap_or_default());
            v.kind = None;
            v.testing = true;
            v.ret = None;
            v.scopes = vec![t.params.iter().cloned().collect()];
            v.block(&t.body);
        }
        v.body = format!("{} main", part.name);
        v.kind = None;
        v.testing = false;
        v.ret = None;
        v.scopes = vec![known.clone()];
        v.block(&part.main);
    }
    v.out
}

/// The row a function inlined from a standard module written in Crow is
/// the body of (its name the row's, a specialization's or a traced copy's
/// stripped), or none for a program's own function.
fn crow_row_of(name: &str) -> Option<&'static crate::table::Row> {
    if !crate::modules::is_crow_fn(name) {
        return None;
    }
    let base = crate::ir::made_base(name);
    crate::table::ROWS.iter().find(|r| r.is_crow() && crate::table::crow_fn_name(r) == base)
}

struct Verifier<'p> {
    fns: HashMap<&'p str, &'p Fn>,
    facts: HashMap<&'p str, &'p Ty>,
    derives: HashMap<&'p str, &'p Ty>,
    /// A script's top-level variables, which its functions read as globals
    /// (a connection, a module's constants).
    globals: HashMap<&'p str, &'p Ty>,
    /// The kind of function whose body is checked: a handler's value goes
    /// to nobody, and a test runs in the interpreter only.
    kind: Option<FnKind>,
    testing: bool,
    /// The locals in scope, innermost last.
    scopes: Vec<HashMap<String, Ty>>,
    /// The body being checked, and the type its `return` hands back.
    body: String,
    ret: Option<Ty>,
    line: usize,
    /// Whether the body being checked can run: a function nothing in the
    /// program reaches (a shared part's, in another part's program) cannot.
    runs: bool,
    /// inside `grad[f]`'s arguments: the function differentiated is typed
    /// by the calls of its gradient, later
    differentiating: bool,
    out: Vec<String>,
}

impl<'p> Verifier<'p> {
    fn new(program: &'p Program) -> Self {
        let mut fns = HashMap::new();
        let mut facts = HashMap::new();
        let mut derives = HashMap::new();
        let mut globals = HashMap::new();
        for part in &program.parts {
            for s in &part.main {
                if let Stmt::Let { var, ty, .. } = s {
                    globals.insert(var.as_str(), ty);
                }
            }
            for f in &part.fns {
                fns.insert(f.name.as_str(), f);
            }
            for f in &part.facts {
                facts.insert(f.name.as_str(), &f.ty);
            }
            for d in &part.derives {
                derives.insert(d.name.as_str(), &d.ty);
            }
        }
        Verifier { fns, facts, derives, globals, kind: None, testing: false, differentiating: false, scopes: vec![HashMap::new()], body: String::new(), ret: None, line: 0, runs: true, out: Vec::new() }
    }

    fn found(&mut self, what: String) {
        self.out.push(format!("{}: line {}: {}", self.body, self.line, what));
    }

    fn local(&self, name: &str) -> Option<&Ty> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).or_else(|| self.globals.get(name).copied())
    }

    fn bind(&mut self, name: &str, ty: Ty) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), ty);
        }
    }

    fn scoped(&mut self, b: &[Stmt], bound: Option<(&str, Ty)>) {
        self.scopes.push(HashMap::new());
        if let Some((n, t)) = bound {
            self.bind(n, t);
        }
        self.block(b);
        self.scopes.pop();
    }

    fn block(&mut self, b: &[Stmt]) {
        for s in b {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Line(n) => self.line = *n,
            Stmt::Let { var, ty, expr } => {
                let t = self.expr(expr);
                if !fits(&t, ty) && !sentinel(expr, ty) {
                    self.found(format!("'{}' is declared {} but its first value is {}{}", var, ty, t, what(expr)));
                }
                self.bind(var, ty.clone());
            }
            Stmt::Set { var, expr } => {
                let t = self.expr(expr);
                match self.local(var).cloned() {
                    None if self.facts.contains_key(var.as_str()) => {}
                    None => self.found(format!("'{}' is assigned before it is bound", var)),
                    Some(held) => {
                        if !fits(&t, &held) && !sentinel(expr, &held) {
                            self.found(format!("'{}' holds {} but is assigned {}{}", var, held, t, what(expr)));
                        }
                    }
                }
            }
            Stmt::SetPath { var, path, expr, .. } => {
                let t = self.expr(expr);
                for step in path {
                    if let PathStep::Index(i) = step {
                        self.expr(i);
                    }
                }
                match self.local(var).or_else(|| self.facts.get(var.as_str()).copied()) {
                    None => self.found(format!("'{}' is assigned through before it is bound", var)),
                    // a list's item assigned holds what the list's items
                    // hold (an int into a list of floats had reached the
                    // emitter, and the compiled program had not built)
                    Some(held) => {
                        if let ([PathStep::Index(_)], Ty::List(item)) = (path.as_slice(), held.payload()) {
                            if !fits(t.payload(), item) {
                                let item = item.clone();
                                self.found(format!("an item of '{}', a list of {}, is assigned {}", var, item, t));
                            }
                        }
                    }
                }
            }
            Stmt::Store { fact, expr } => {
                let t = self.expr(expr);
                match self.facts.get(fact.as_str()).copied().cloned() {
                    None => self.found(format!("a store to '{}', which is no fact", fact)),
                    // a value that can fail stops the handler before it
                    // lands: a fact never holds an error (both backends)
                    Some(held) => {
                        if !fits(t.payload(), &held) {
                            self.found(format!("the fact '{}' holds {} but is stored {}", fact, held, t));
                        }
                    }
                }
            }
            Stmt::If { cond, then, els } => {
                self.decision(cond, "an if");
                self.scoped(then, None);
                if let Some(e) = els {
                    self.scoped(e, None);
                }
            }
            Stmt::While { cond, body } => {
                self.decision(cond, "a while");
                self.scoped(body, None);
            }
            Stmt::For { var, iter, body, .. } => {
                let item = self.walked(iter);
                self.scoped(body, Some((var, item)));
            }
            Stmt::Return(e) => {
                let t = e.as_ref().map(|x| self.expr(x)).unwrap_or(Ty::Unit);
                // a handler's or a helper's value goes to nobody
                let valueless = matches!(self.kind, Some(FnKind::Handler | FnKind::Helper));
                if let Some(ret) = self.ret.clone() {
                    // (a local that can fail, returned where the function
                    // answers another that can fail, is a guard's: `if not
                    // h.ok` then `return h` hands on a failure, whatever it
                    // would have held)
                    let guarded = t.is_result() && ret.is_result() && e.as_ref().is_some_and(|x| matches!(x, Expr::Local(..) | Expr::Move(..)));
                    // (and a call after which the program does not go on
                    // answers nothing in any function: `halt[…]` last)
                    let ends = e.as_ref().is_some_and(crate::ir::ends_program);
                    if !valueless && !guarded && !ends && !returns(&t, &ret) && !e.as_ref().is_some_and(|x| sentinel(x, &ret)) {
                        self.found(format!("returns {} from a body typed {}", t, ret));
                    }
                }
            }
            Stmt::Break | Stmt::Continue => {}
            Stmt::Do(e) => {
                self.expr(e);
            }
            Stmt::Propagate { values, .. } => {
                for v in values {
                    match self.local(v) {
                        None => self.found(format!("propagates '{}', which is not bound", v)),
                        Some(t) if !t.is_result() && *t != Ty::Unknown => {
                            let t = t.clone();
                            self.found(format!("propagates '{}', which is {} and cannot fail", v, t))
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// A condition: a boolean, and one that cannot fail — a propagation
    /// before the decision refuses an error, and the condition reads what
    /// is left.
    fn decision(&mut self, cond: &Expr, what: &str) {
        let t = self.expr(cond);
        if !matches!(t, Ty::Bool | Ty::Unknown | Ty::Json) {
            self.found(format!("{} decides on a value of type {}", what, t));
        }
    }

    /// What a loop walks, and the type of each item.
    fn walked(&mut self, iter: &Expr) -> Ty {
        let t = self.expr(iter);
        // (the lowering refuses a loop over a tensor whose rank it does
        // not know, so both backends walk rows or numbers as the type says)
        if let Ty::Tensor(_, None) = t.payload() {
            self.found("a loop walks a tensor whose rank is not known — rows or numbers, decided by nothing".to_string());
        }
        match &t {
            Ty::List(e) | Ty::Column(e) => e.as_ref().clone(),
            Ty::Tensor(e, dims) => Ty::tensor_item(e, dims),
            Ty::Json | Ty::Unknown => Ty::Unknown,
            // refused where it runs, by both backends: `cannot loop over an
            // error value`
            Ty::Result(inner) => match inner.as_ref() {
                Ty::List(e) | Ty::Column(e) => e.as_ref().clone(),
                Ty::Tensor(e, dims) => Ty::tensor_item(e, dims),
                _ => Ty::Unknown,
            },
            other => {
                let other = other.clone();
                self.found(format!("a loop walks {}, which has no items", other));
                Ty::Unknown
            }
        }
    }

    fn expr(&mut self, e: &Expr) -> Ty {
        match e {
            Expr::Const(_, t) | Expr::Constant(_, t) => t.clone(),
            // a function handed as a value is compiled as it is called: a
            // parameter nothing typed cannot be (the compiled program had
            // named a function it did not emit — a predicate handed to
            // `any` over a list that can fail, fuzz seed 1791429824)
            Expr::FnRef(name, t) => {
                // (a function of a group — a list literal's, called by
                // name — is held as its name, never as a function value)
                if self.runs && !self.testing && !self.differentiating && !matches!(t, Ty::Fns(_)) {
                    // (a view, a handler or a helper handed to a page or a
                    // control is typed by the runtime that calls it)
                    if let Some(f) = self.fns.get(name.as_str()).filter(|f| !matches!(f.kind, FnKind::View | FnKind::Handler | FnKind::Helper)) {
                        if let Some((p, _)) = f.params.iter().find(|(_, t)| matches!(t, Ty::Unknown)) {
                            self.found(format!("`{}` is handed as a value, but its parameter `{}` is typed by nothing: the compiled program cannot hold it", name, p));
                        }
                    }
                }
                t.clone()
            }
            Expr::Local(n, t) | Expr::Move(n, t) => {
                match self.local(n).cloned() {
                    None => {
                        // a script's top-level variable read as a global,
                        // a fact read as a local by a body that holds it
                        if !self.facts.contains_key(n.as_str()) {
                            self.found(format!("reads '{}', which is not bound", n));
                        }
                    }
                    Some(bound) => {
                        if !agrees(t, &bound) {
                            self.found(format!("reads '{}' as {}, but it is bound as {}", n, t, bound));
                        }
                    }
                }
                t.clone()
            }
            Expr::Load(n, t) => {
                match self.facts.get(n.as_str()).copied().cloned() {
                    None => self.found(format!("loads '{}', which is no fact", n)),
                    Some(held) => {
                        if !agrees(t, &held) {
                            self.found(format!("loads the fact '{}' as {}, but it holds {}", n, t, held));
                        }
                    }
                }
                t.clone()
            }
            Expr::Derived(n, t) => {
                if !self.derives.contains_key(n.as_str()) && !self.fns.contains_key(n.as_str()) {
                    self.found(format!("reads the derivation '{}', which is not defined", n));
                }
                t.clone()
            }
            Expr::Call { target, args, ty, propagates } => {
                // an argument that can fail is marked with an unwrap for a
                // call that hands the error on: the error is the call's value
                let saved_differentiating = std::mem::replace(&mut self.differentiating, crate::ir::call_name(e).as_deref() == Some("grad"));
                let ts: Vec<Ty> = args
                    .iter()
                    .map(|a| {
                        let t = self.expr(a);
                        match a {
                            Expr::Convert { how: Convert::Unwrap, expr, .. } if expr.ty().is_result() => expr.ty(),
                            _ => t,
                        }
                    })
                    .collect();
                self.differentiating = saved_differentiating;
                match target {
                    Target::User(name) => self.user_call(name, &ts, ty, *propagates),
                    // the row the lowering picked: each argument is of the
                    // kind its parameter takes
                    Target::Row(row) => self.check_row(row, &ts, true),
                    Target::Module(m, name) => self.row_call(m, name, &ts),
                    // a core builtin with rows: the row the arguments' types
                    // pick, as both backends pick it
                    // a builtin by name: a form of its own, or one an
                    // argument of unknown kind leaves to its values — the
                    // lowering names the row of any other
                    Target::Runtime(path) => {
                        let name = crate::ir::RUNTIME_TABLE.iter().find(|(_, r)| r == path).map_or(path.as_str(), |(b, _)| b);
                        let kinds: Vec<crate::table::Arg> = ts.iter().map(|t| crate::table::Arg::of_type(&crate::lower_ir::as_inferred(t))).collect();
                        if !kinds.contains(&crate::table::Arg::Unknown)
                            && let Some(row) = crate::table::core_row(name, &kinds)
                        {
                            self.found(format!("calls {} by name, where its arguments pick the row {}", name, row.id));
                        }
                        if crate::table::has_core_rows(name) {
                            // the calls still left by name, in what can run
                            // (CROW_IR_BY_NAME=1): a value nothing types;
                            // web's `json[map]` is a response, a form of its own
                            let response = name == "json" && ts.first().is_some_and(|t| crate::table::Arg::of_type(t).json_response());
                            if std::env::var_os("CROW_IR_BY_NAME").is_some() && self.runs && !response {
                                let shown: Vec<String> = ts.iter().map(|t| format!("{:?}", t)).collect();
                                self.found(format!("by name: {}({})", name, shown.join(", ")));
                            }
                            self.row_call("", name, &ts);
                        }
                    }
                }
                ty.clone()
            }
            Expr::Effect { args, ty, .. } => {
                // a query's parameter list holds values of every type: each
                // is bound as its own
                for a in args {
                    match a {
                        Expr::ListLit(items, _) => {
                            for i in items {
                                self.expr(i);
                            }
                        }
                        other => {
                            self.expr(other);
                        }
                    }
                }
                ty.clone()
            }
            Expr::Convert { how, expr, ty } => {
                let inner = self.expr(expr);
                self.conversion(*how, &inner, ty);
                ty.clone()
            }
            Expr::Binary { op, l, r, ty } => {
                let lt = self.expr(l);
                let rt = self.expr(r);
                // an int meets a float only through the lowering's conversion
                // (spec §1): a pair here is what the interpreter's fallback
                // arms had computed around, and the compiled program refused
                if matches!(op.as_str(), "add" | "sub" | "mul" | "div" | "mod" | "pow")
                    && matches!((lt.payload(), rt.payload()), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int))
                {
                    self.found(format!("an int meets a float in '{}' without a conversion", op));
                }
                ty.clone()
            }
            Expr::Unary { expr, ty, .. } => {
                self.expr(expr);
                ty.clone()
            }
            Expr::Index { base, indices, ty } => {
                let bt = self.expr(base);
                let mut index_types = Vec::new();
                for i in indices {
                    index_types.push(self.expr(i));
                }
                // (a row or a number, decided by a rank the lowering knows)
                if let (Ty::Tensor(_, None), [it]) = (bt.payload(), index_types.as_slice())
                    && matches!(it.payload(), Ty::Int | Ty::Unknown)
                {
                    self.found("an index reads a tensor whose rank is not known — a row or a number, decided by nothing".to_string());
                }
                ty.clone()
            }
            Expr::Field { base, ty, .. } => {
                self.expr(base);
                ty.clone()
            }
            Expr::Meta { base, .. } => {
                self.expr(base);
                e.ty()
            }
            Expr::Interp(pieces) => {
                for p in pieces {
                    if let Piece::Expr(x) = p {
                        self.expr(x);
                    }
                }
                e.ty()
            }
            Expr::ListLit(items, ty) => {
                // (a tensor literal's items are its rows where it has them)
                let el = match ty {
                    Ty::List(el) => Some(el.as_ref().clone()),
                    Ty::Tensor(el, dims) => Some(Ty::tensor_item(el, dims)),
                    _ => None,
                };
                for i in items {
                    let t = self.expr(i);
                    // (a vector of whole numbers takes a growing one, held
                    // exactly or stopped where the vector is made)
                    let grown = matches!((ty, &t), (Ty::Tensor(el, _), Ty::Big) if matches!(el.as_ref(), Ty::Int));
                    if let Some(el) = &el {
                        if !fits(&t, el) && !numbers(&t, el) && !grown {
                            self.found(format!("a list of {} holds an item of type {}", el, t));
                        }
                    }
                }
                ty.clone()
            }
            Expr::MapLit(pairs, ty) => {
                for (_, x) in pairs {
                    self.expr(x);
                }
                ty.clone()
            }
            Expr::RecordLit { fields, .. } => {
                for f in fields {
                    self.expr(f);
                }
                e.ty()
            }
            Expr::Tree { attrs, children, .. } => {
                for (_, x) in attrs {
                    self.expr(x);
                }
                for c in children {
                    self.expr(c);
                }
                Ty::Node
            }
            Expr::ForExpr { var, iter, body, ty, .. } => {
                let item = self.walked(iter);
                self.scoped(body, Some((var, item)));
                ty.clone()
            }
            Expr::Deferred { args, .. } => {
                for a in args {
                    self.expr(a);
                }
                Ty::Unit
            }
        }
    }

    /// A call of one of the program's functions: as many arguments as it
    /// has parameters, each fitting its parameter. An argument that can
    /// fail where the parameter cannot is the call's own error to hand on,
    /// so the call must propagate and be typed as able to fail.
    fn user_call(&mut self, name: &str, args: &[Ty], ty: &Ty, propagates: bool) {
        let Some(f) = self.fns.get(name).copied() else {
            self.found(format!("calls '{}', which the program does not define", name));
            return;
        };
        // a render reads state and never moves it: a view, or a derivation,
        // calls only what writes nothing
        let renders_here = matches!(self.kind, Some(FnKind::View)) || self.body.starts_with("derive ");
        if renders_here && matches!(f.kind, FnKind::Handler | FnKind::Helper) {
            self.found(format!("calls '{}', a {} that writes the session's facts, from a render", name, f.kind.word()));
        }
        if f.params.len() != args.len() {
            self.found(format!("calls '{}' with {} arguments; it takes {}", name, args.len(), f.params.len()));
            return;
        }
        // a view renders a failed argument as its text; a call whose value
        // is nothing drops the error it would hand on (a handler refuses
        // such an argument before it calls a helper for what it writes:
        // docs/bug-classes.md, decision 1)
        let renders = f.kind == FnKind::View || (propagates && *ty == Ty::Unit);
        for (i, ((p, pt), at)) in f.params.iter().zip(args).enumerate() {
            if at.is_result() && !pt.is_result() && *pt != Ty::Unknown {
                if !renders && !(propagates && (ty.is_result() || *ty == Ty::Unknown)) {
                    self.found(format!("hands '{}' a value that can fail for its parameter '{}' ({}), and the call does not hand the error on", name, p, pt));
                }
                continue;
            }
            // a test runs in the interpreter, which holds numbers either way
            let numbers_either_way = self.testing && same_numbers(at, pt);
            if !fits(at, pt) && !numbers_either_way {
                self.found(format!("hands '{}' {} for its parameter '{}' (argument {}), which is {}", name, at, p, i + 1, pt));
            }
        }
    }

    /// A call of a builtin's row (docs/bug-classes.md §4): each argument of
    /// the kind its parameter takes, as the interpreter reads it and the
    /// compiled program is printed for it. A list of numbers or a column
    /// handed to a tensor is converted by the lowering; one that is not
    /// reached the compiled program as a list, which did not build.
    fn row_call(&mut self, module: &str, name: &str, args: &[Ty]) {
        // a name the core also answers picks its builtin by the values
        if !module.is_empty() && crate::lower_ir::CORE_RESERVED.contains(&name) {
            return;
        }
        let kinds: Vec<crate::table::Arg> = args.iter().map(|t| crate::table::Arg::of_type(&crate::lower_ir::as_inferred(t))).collect();
        // (a core call no row takes is the lowering's to refuse, or a JSON
        // value's, whose kind shows as it runs; one with an argument the
        // table has no kind for — a handle, a value of unknown type — picks
        // its row by the value, as the interpreter does)
        if module.is_empty() && kinds.iter().any(|k| matches!(k, crate::table::Arg::Unknown | crate::table::Arg::Json)) {
            return;
        }
        let row = if module.is_empty() { crate::table::core_row(name, &kinds) } else { crate::table::module(module, name, &kinds) };
        let Some(row) = row else {
            return;
        };
        self.check_row(row, args, false);
    }

    /// A row's call: each argument of the kind its parameter takes; a row
    /// the IR names takes the count it is handed, too.
    fn check_row(&mut self, row: &crate::table::Row, args: &[Ty], named: bool) {
        let Some(params) = crate::table::kinds_of(row.params, args.len()) else {
            if named {
                self.found(format!("hands {} arguments to {}, which takes another count", args.len(), row.id));
            }
            return;
        };
        for (i, (at, k)) in args.iter().zip(params).enumerate() {
            if !row_takes(k, at.payload()) {
                self.found(format!("hands {} to {} (argument {}), whose parameter takes {:?}", at, row.id, i + 1, k));
            }
        }
    }

    fn conversion(&mut self, how: Convert, inner: &Ty, ty: &Ty) {
        let ok = match how {
            Convert::Unwrap | Convert::Known => match inner {
                Ty::Result(p) => agrees(p, ty),
                Ty::Unknown => true,
                // a plain value read through the mark is itself
                other => agrees(other, ty),
            },
            // (a value that can fail converts as its payload does)
            Convert::IntToFloat => matches!(inner.payload(), Ty::Int | Ty::Big | Ty::Unknown) && matches!(ty.payload(), Ty::Float),
            Convert::IntsToFloats => crate::ir::floats_of_ints(ty.payload(), inner.payload(), true),
            // numbers held as a list, a frame's column, or already a tensor
            Convert::ToTensor => matches!(ty.payload(), Ty::Tensor(..)) && matches!(inner.payload(), Ty::List(_) | Ty::Column(_) | Ty::Tensor(..) | Ty::Unknown),
            Convert::ToList => matches!(ty.payload(), Ty::List(_)),
            // an int held as a growing one, or a growing one held in 64 bits:
            // the int, or a list or a map of them
            Convert::ToBig => big_shape(inner, ty, true),
            Convert::ToSmall(_) => big_shape(inner, ty, false),
            // an int, or a float literal, as the decimal it is; an int or a
            // decimal as the fraction it is
            Convert::ToDecimal => matches!(inner.payload(), Ty::Int | Ty::Big | Ty::Float | Ty::Decimal | Ty::Unknown) && matches!(ty.payload(), Ty::Decimal),
            Convert::ToFraction => matches!(inner.payload(), Ty::Int | Ty::Big | Ty::Decimal | Ty::Fraction | Ty::Unknown) && matches!(ty.payload(), Ty::Fraction),
            // (arithmetic of ints proven within 64 bits)
            Convert::Proven => matches!(inner, Ty::Int) && matches!(ty, Ty::Int),
        };
        if !ok {
            self.found(format!("a conversion {:?} of {} claims to give {}", how, inner, ty));
        }
    }
}

/// A conversion between an int and a growing one (`to_big`), or back: the
/// two types alike but for their ints.
fn big_shape(from: &Ty, to: &Ty, to_big: bool) -> bool {
    match (from.payload(), to.payload()) {
        (Ty::Unknown, _) => true,
        (Ty::Int, Ty::Big) => to_big,
        (Ty::Big, Ty::Int) => !to_big,
        (Ty::List(a), Ty::List(b)) | (Ty::Map(_, a), Ty::Map(_, b)) => big_shape(a, b, to_big),
        (a, b) => a == b,
    }
}

/// A value of type `v` stored in a slot of type `slot`: the same type, or
/// one the slot holds as it is — a plain value in a slot that can fail, a
/// string where markup goes, an empty list whose items are not known yet.
/// An int in a float slot is not: the lowering converts it explicitly.
pub fn fits(v: &Ty, slot: &Ty) -> bool {
    if v == slot {
        return true;
    }
    match (v, slot) {
        (Ty::Unknown, _) | (_, Ty::Unknown) => true,
        (Ty::Result(a), Ty::Result(b)) => fits(a, b),
        (_, Ty::Result(inner)) => fits(v, inner),
        (Ty::Markup, Ty::Str) | (Ty::Str, Ty::Markup) => true,
        // a view's tree placed where markup goes is its markup
        (Ty::Node, Ty::Markup | Ty::Str) | (Ty::Markup, Ty::Node) => true,
        // an empty list literal handed where numbers go is an empty tensor
        (Ty::List(a), Ty::Tensor(..)) if **a == Ty::Unknown => true,
        // a tensor of ints in a slot of floats: both hold f64, and an int
        // counts as its float (a parameter one call hands ints and another
        // floats is a tensor of floats)
        (Ty::Tensor(a, _), Ty::Tensor(b, _)) => fits(a, b) || (**a == Ty::Int && **b == Ty::Float),
        (Ty::List(a), Ty::List(b)) | (Ty::Map(_, a), Ty::Map(_, b)) | (Ty::Column(a), Ty::Column(b)) => fits(a, b),
        (Ty::Frame(_), Ty::Frame(_)) => true,
        (Ty::Record(a), Ty::OptRecord(b)) | (Ty::OptRecord(a), Ty::Record(b)) => a == b,
        (Ty::Fn(..), Ty::Fn(..)) => true,
        // one of a group in a slot of a wider group: both are the
        // function's name, and the slot's dispatch names every member
        (Ty::Fns(a), Ty::Fns(b)) => a.iter().all(|n| b.contains(n)),
        _ => false,
    }
}

/// Whether a builtin row's parameter of kind `k` takes a value of type `t`
/// as both backends read it: a tensor for a tensor (an empty literal is
/// one), a number for a number, and so on; a value whose type is not known
/// is read by the value it holds.
fn row_takes(k: crate::table::Kind, t: &Ty) -> bool {
    use crate::table::Kind;
    // (a list whose items are not known — nothing typed them, or they are
    // parsed values — is any list, as the table reads it: its items are
    // read as the parameter takes them; so is one whose items can fail and
    // are not known, as `Arg::of_type` reads it: a row of a test's pass
    // whose canvas nothing made, a painter's failure reaching it)
    let unknown = |e: &Ty| matches!(e, Ty::Unknown | Ty::Json) || matches!(e, Ty::Result(i) if **i == Ty::Unknown);
    let items = |t: &Ty, ok: &dyn std::ops::Fn(&Ty) -> bool| matches!(t, Ty::List(e) if unknown(e) || ok(e));
    let cell = |t: &Ty| matches!(t, Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Markup | Ty::Moment);
    *t == Ty::Unknown
        || match k.each() {
            Kind::Int | Kind::Float => matches!(t, Ty::Int | Ty::Float),
            Kind::Moment => *t == Ty::Moment,
            Kind::Whole => *t == Ty::Int,
            Kind::Big => *t == Ty::Big,
            Kind::Decimal => *t == Ty::Decimal,
            Kind::Fraction => *t == Ty::Fraction,
            // (items that can fail are read as words each, a failed one
            // stopping the program with its reason, in both modes)
            Kind::Words => matches!(t, Ty::Tensor(..) | Ty::Column(_)) || items(t, &|e| matches!(e.payload(), Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Markup | Ty::Moment)),
            Kind::Bool => *t == Ty::Bool,
            Kind::Bytes => *t == Ty::Bytes,
            Kind::Stream => matches!(t, Ty::Handle(h) if h.name == crate::table::STREAM.name),
            // a function handed where a row takes one, a walked collection,
            // a connection; a request and a match are answered, never taken
            Kind::FnOf(_) => matches!(t, Ty::Fn(..)),
            Kind::Record => matches!(t, Ty::Record(_) | Ty::OptRecord(_)),
            Kind::Walked => matches!(t, Ty::List(_) | Ty::Tensor(..) | Ty::Column(_)),
            Kind::Db | Kind::Tx => matches!(t, Ty::Handle(h) if h.name == crate::table::DB.name || h.name == crate::table::TX.name),
            Kind::Request | Kind::Found => false,
            Kind::Str => matches!(t, Ty::Str | Ty::Markup),
            // a map's key: text or an int, by its map
            Kind::Key => matches!(t, Ty::Str | Ty::Markup | Ty::Int),
            Kind::Keys => matches!(t, Ty::Tensor(..)) || items(t, &|e| matches!(e, Ty::Str | Ty::Markup | Ty::Int)),
            Kind::Tensor => matches!(t, Ty::Tensor(..)) || items(t, &|_| false),
            Kind::Tensors => items(t, &|e| matches!(e, Ty::Tensor(..))),
            Kind::Strs => items(t, &|e| matches!(e, Ty::Str | Ty::Markup)),
            Kind::Chunks => items(t, &|e| *e == Ty::Bytes),
            Kind::Frames => items(t, &|e| matches!(e, Ty::Frame(_))),
            Kind::Bools => items(t, &|e| *e == Ty::Bool),
            Kind::Sparse => matches!(t, Ty::Sparse),
            Kind::Frame => matches!(t, Ty::Frame(_)),
            Kind::Cell => cell(t) || *t == Ty::Json,
            // a column's values: a list of cells, a tensor, a column, a cell
            // (a list of vectors, or of lists of numbers, is a column of vectors)
            Kind::Cells => cell(t) || matches!(t, Ty::Tensor(..) | Ty::Column(_)) || items(t, &|e| cell(e) || matches!(e, Ty::Tensor(..)) || matches!(e, Ty::List(i) if matches!(i.as_ref(), Ty::Int | Ty::Float))),
            // a collection of anything: its items are the function's own type
            Kind::List | Kind::Seq => matches!(t, Ty::List(_)),
            Kind::MapOf | Kind::MapRef => matches!(t, Ty::Map(..)),
            Kind::Ints => items(t, &|e| *e == Ty::Int),
            Kind::Bigs => items(t, &|e| *e == Ty::Big),
            Kind::Floats => items(t, &|e| *e == Ty::Float),
            Kind::Fractions => items(t, &|e| *e == Ty::Fraction),
            Kind::Decimals => items(t, &|e| *e == Ty::Decimal),
            Kind::Texts => items(t, &|e| matches!(e, Ty::Str | Ty::Markup)),
            Kind::Json => *t == Ty::Json,
            Kind::Column => matches!(t, Ty::Column(_)),
            Kind::Operand => matches!(t, Ty::Tensor(..) | Ty::Int | Ty::Float),
            Kind::Scalar => matches!(t, Ty::Int | Ty::Float | Ty::Str | Ty::Markup | Ty::Bool),
            Kind::Socket => matches!(t, Ty::Handle(h) if h.name == crate::table::SOCKET.name),
            Kind::Response => matches!(t, Ty::Handle(h) if h.name == crate::table::RESPONSE.name),
            Kind::Markup => matches!(t, Ty::Markup | Ty::Str),
            // (what a row gives, never takes; a map of text or a record read
            // by its fields; what a row shows or encodes, which is any
            // value; the rest of the arguments as sizes or operands)
            Kind::Unit | Kind::Answer | Kind::Shell | Kind::Reply | Kind::TextRows | Kind::JsonList => true,
            Kind::Mailer | Kind::Sizes | Kind::Lists | Kind::Item | Kind::ItemRef | Kind::TextMap | Kind::Shown | Kind::Encoded | Kind::Shows | Kind::ShownDyn | Kind::Operands | Kind::Scalars => true,
        }
}

/// What a `return` hands back fits the body's type; an error of another
/// shape passes through with the body's default as its value.
fn returns(v: &Ty, ret: &Ty) -> bool {
    // (a function whose value is a frame's cell — JSON, which holds any
    // cell — answers text or a number as that JSON: the emitter wraps it)
    let cell = matches!(ret.payload(), Ty::Json) && matches!(v.payload(), Ty::Str | Ty::Int | Ty::Float | Ty::Bool);
    // (a value that can fail returned where the function answers another
    // that can fail is handed on as its failure: its payload must be the
    // answer's, or of no value — compiled, a success of another payload
    // had been handed on as an empty value, a wrong answer; Rosetta Code,
    // Weiler-Atherton polygon clipping)
    let failure = v.is_result() && ret.is_result() && (matches!(v.payload(), Ty::Unit | Ty::Unknown) || fits(v.payload(), ret.payload()) || matches!((v.payload(), ret.payload()), (Ty::Frame(_), Ty::Frame(_))));
    fits(v, ret) || failure || cell
}

/// A read's type and its binding's agree: the same, or one side not known.
fn agrees(a: &Ty, b: &Ty) -> bool {
    a == b || fits(a, b) && fits(b, a)
}

/// What a value is, where a finding needs it: the call it comes from.
fn what(e: &Expr) -> String {
    match e {
        Expr::Call { target: Target::Row(row), .. } => format!(" (from the runtime's {})", row.id),
        Expr::Call { target: Target::Runtime(n), .. } => format!(" (from the runtime's {})", n),
        Expr::Call { target: Target::Module(m, n), .. } => format!(" (from {}.{})", m, n),
        Expr::Call { target: Target::User(n), .. } => format!(" (from {})", n),
        Expr::Effect { name, .. } => format!(" (from the effect {})", name),
        _ => String::new(),
    }
}

/// `0`, the empty sentinel, where a recursive link is held.
fn sentinel(e: &Expr, slot: &Ty) -> bool {
    matches!((e, slot.payload()), (Expr::Const(Const::Int(0), _), Ty::OptRecord(_)))
}

/// A tensor and a list of the same numbers.
fn same_numbers(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Tensor(x, _), Ty::List(y)) | (Ty::List(x), Ty::Tensor(y, _)) => fits(x, y) || numbers(x, y) || numbers(y, x),
        _ => false,
    }
}

/// Numbers in a list of numbers: an int item of a float list or tensor is
/// the float it widens to.
fn numbers(item: &Ty, el: &Ty) -> bool {
    matches!((item, el), (Ty::Int, Ty::Float))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lowered(src: &str) -> Program {
        let stmts = crate::build(src).expect("parses");
        crate::ir_interp::prepare(&stmts, "t").expect("lowers").0
    }

    #[test]
    fn a_program_whose_parts_agree_passes() {
        let p = lowered("fn add[a, b]\n    return a + b\nx = add[1, 2]\ny = 2.5\ny = x\nlog[y]\nfor i in range[3]\n    log[i]\n");
        assert_eq!(verify(&p), Vec::<String>::new());
    }

    /// A part built without its callers (a test of one file, the language
    /// server) knows nothing of a parameter: a function returning one
    /// returned "nothing", and the local holding its value was declared as
    /// the unit type, which a float variable was then assigned (finch's
    /// sim/autonext.co alone).
    #[test]
    fn a_function_returning_what_it_does_not_know_returns_an_unknown() {
        let p = lowered("fn closing[xs, w]\n    held = -1.0\n    e = ended[xs, 0, w]\n    held = e\n    return held\nfn ended[xs, i, w]\n    if xs[i] lt 0.0\n        return w\n    return xs[i]\n");
        assert_eq!(verify(&p), Vec::<String>::new());
        let ended = p.parts[0].fns.iter().find(|f| f.name == "ended").expect("ended is lowered");
        assert_eq!(ended.ret, Ty::Unknown);
    }

    /// An int default of a fact a handler stores floats into is a float
    /// from the start: the interpreter held the int, the compiled program
    /// converted it.
    #[test]
    fn a_facts_int_default_is_a_float_where_it_holds_floats() {
        let p = lowered("use web, ui\nlevel = 0\nfn lift[x]\n    level = x * 1.5\nfn up[]\n    lift[2.0]\nview render[]\n    return stack[p['`level`'], button['+', click = up]]\npage['/', render]\n");
        assert_eq!(verify(&p), Vec::<String>::new());
        let fact = p.parts[0].facts.iter().find(|f| f.name == "level").expect("the fact");
        assert_eq!(fact.ty, Ty::Float);
        assert!(matches!(fact.default, Expr::Convert { how: Convert::IntToFloat, .. }), "{:?}", fact.default);
    }

    /// An int returned by a function whose value is a float is the float
    /// (the interpreter handed its caller the int: the layout engine's
    /// `lay_lines`).
    #[test]
    fn an_int_returned_where_the_function_is_a_float_is_the_float() {
        let p = lowered("fn lines[w]\n    if w lte 0.0\n        return 1.0\n    return ceil[w / 3.0]\nlog[lines[7.0]]\n");
        assert_eq!(verify(&p), Vec::<String>::new());
        let f = p.parts[0].fns.iter().find(|f| f.name == "lines").expect("lines");
        let converted = f.body.iter().any(|s| matches!(s, Stmt::Return(Some(Expr::Convert { how: Convert::IntToFloat, .. }))));
        assert!(converted, "{:?}", f.body);
    }

    /// Numbers written as a literal, a tensor, handed to a parameter
    /// another call made a list, are converted where they meet: the
    /// generated Rust did not build.
    #[test]
    fn a_tensor_handed_where_a_list_is_taken_is_converted() {
        let p = lowered("fn first[xs]\n    return xs[0]\nfn grown[b]\n    xs = []\n    xs = push[xs, b]\n    return first[xs]\nlog[grown[2.5]]\nlog[first[[1.5, 2.5]]]\n");
        assert_eq!(verify(&p), Vec::<String>::new());
        let mut converted = false;
        for s in &p.parts[0].main {
            crate::ir::visit_stmts(std::slice::from_ref(s), &mut |st| {
                if let Stmt::Do(e) = st {
                    crate::ir::visit_expr(e, &mut |x| converted |= matches!(x, Expr::Convert { how: Convert::ToList, .. }));
                }
            });
        }
        assert!(converted, "{:?}", p.parts[0].main);
    }

    #[test]
    fn a_read_of_an_unbound_local_is_found() {
        let mut p = lowered("x = 1\nlog[x]\n");
        p.parts[0].main.push(Stmt::Do(Expr::Local("nowhere".into(), Ty::Int)));
        let found = verify(&p);
        assert!(found.iter().any(|f| f.contains("reads 'nowhere', which is not bound")), "{:?}", found);
    }

    /// A list of numbers or a frame's column handed to a builtin row's
    /// tensor parameter is converted where it is handed over (compiled, a
    /// list did not build, and a column's missing cell was read as 0); a
    /// call the lowering left unconverted is found.
    #[test]
    fn a_rows_tensor_parameter_is_handed_a_tensor() {
        let p = lowered("use math\nuse chart\nxs = []\nfor i in range[3]\n    xs = push[xs, float[i]]\nlog[sum[xs]]\nlog[sma[xs, 2]]\nlog[math.mean[xs]]\n");
        assert_eq!(verify(&p), Vec::<String>::new());
        let mut converted = 0;
        crate::ir::visit_stmts(&p.parts[0].main, &mut |st| {
            crate::ir::visit_stmt(st, &mut |x| converted += matches!(x, Expr::Convert { how: Convert::ToTensor, .. }) as usize);
        });
        assert_eq!(converted, 3, "{:?}", p.parts[0].main);
        let mut p = lowered("use math\nx = 1\n");
        let list = Expr::ListLit(vec![Expr::Const(Const::Float(1.0), Ty::Float)], Ty::List(Box::new(Ty::Float)));
        p.parts[0].main.push(Stmt::Do(Expr::Call { target: Target::Module("math".into(), "sum".into()), args: vec![list], ty: Ty::Float, propagates: true }));
        let found = verify(&p);
        assert!(found.iter().any(|f| f.contains("hands List(Float) to math.sum (argument 1), whose parameter takes Tensor")), "{:?}", found);
    }

    #[test]
    fn a_decision_on_a_value_that_can_fail_is_found() {
        let mut p = lowered("x = 1\n");
        p.parts[0].main.push(Stmt::If { cond: Expr::Const(Const::Bool(true), Ty::Result(Box::new(Ty::Bool))), then: vec![], els: None });
        let found = verify(&p);
        assert!(found.iter().any(|f| f.contains("an if decides on a value of type Result(Bool)")), "{:?}", found);
    }

    #[test]
    fn an_int_stored_where_a_float_is_held_is_found() {
        let mut p = lowered("y = 2.5\nlog[y]\n");
        p.parts[0].main.push(Stmt::Set { var: "y".into(), expr: Expr::Const(Const::Int(1), Ty::Int) });
        let found = verify(&p);
        assert!(found.iter().any(|f| f.contains("'y' holds Float but is assigned Int")), "{:?}", found);
    }

    #[test]
    fn a_call_with_the_wrong_arguments_is_found() {
        let mut p = lowered("fn half[x]\n    return x / 2.0\nlog[half[3.0]]\n");
        p.parts[0].main.push(Stmt::Do(Expr::Call { target: Target::User("half".into()), args: vec![], ty: Ty::Float, propagates: true }));
        let found = verify(&p);
        assert!(found.iter().any(|f| f.contains("calls 'half' with 0 arguments; it takes 1")), "{:?}", found);
    }

    /// A standard module's function written in Crow is verified as the
    /// program's own: its answer is what its body says (a value that can
    /// fail, where a branch answers an error), and a signature that says
    /// otherwise is the lowering's finding, not the program's
    #[test]
    fn a_modules_function_written_in_crow_answers_what_its_body_says() {
        let src = "use web, web.auth\nsecret = 'a-secret-of-at-least-thirty-two-chars'\nt = sign[map[user = 'ada'], secret]\nlog[t.ok]\n";
        let mut program = lowered(src);
        assert!(verify(&program).is_empty(), "{:?}", verify(&program));
        let f = program.parts[0].fns.iter_mut().find(|f| f.name == "_web_auth··sign").expect("the module's function is inlined");
        assert!(matches!(f.ret, Ty::Result(_)), "a token or the reason: {:?}", f.ret);
        f.ret = Ty::Str;
        let found = verify(&program);
        assert!(found.iter().any(|l| l.contains("_web_auth··sign")), "{:?}", found);
        let f = program.parts[0].fns.iter_mut().find(|f| f.name == "_web_auth··sign").expect("inlined");
        f.ret = Ty::Result(Box::new(Ty::Int));
        let found = verify(&program);
        assert!(found.iter().any(|l| l.contains("_web_auth··sign")), "{:?}", found);
    }
}
