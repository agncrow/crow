//! Functions, derivations and statements.

use super::program::call_name;
use super::*;

/// A function's success where it answers nothing and can fail: the value
/// a bare `return` and a body's end hand back.
const UNIT_OK: &str = "CrowResult { ok: true, value: (), reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }";

impl Emitter {
    /// The derivations a block reads directly (inside text too).
    pub(crate) fn derivations_read(block: &[Stmt]) -> BTreeSet<String> {
        crate::ir::derivations_read(block)
    }

    // ── functions ───────────────────────────────────────────────────

    pub(crate) fn emit_function(&mut self, f: &Fn) {
        let name = f.name.clone();
        let refs = self.by_ref_params.get(&name).cloned().unwrap_or_default();
        let saved_lent = std::mem::replace(&mut self.lent_here, self.lent_params.get(&name).cloned().unwrap_or_default());
        let is_live_render = self.live_render_fns.contains(&name);
        let is_live_handle = self.live_handle_fns.contains(&name);
        let is_reactive_render = self.reactive_render_fns.contains(&name);
        let is_reactive_handler = self.reactive_event_handlers.contains(&name);
        let is_component_view = self.views.contains(&name);

        let param_ty = |t: &Ty| -> Ty { as_inferred(t) };
        // a parameter the body changes is the body's own copy, in a handler
        // and a view as in any function (a handler clamping its parameter,
        // `if by gt 5` / `by = 5`, had not built)
        let changed = Self::mutated_in(&f.body);
        let own = |p: &str| if changed.contains(p) { "mut " } else { "" };
        // (a view's parameter held as the node it is handed: `node_params`)
        let node_ps: BTreeSet<usize> = if is_component_view { self.node_params.get(&name).cloned().unwrap_or_default() } else { BTreeSet::new() };
        let params: Vec<String> = if is_reactive_render {
            let mut ps = vec!["state: &CrowLiveState".to_string()];
            for (i, (p, t)) in f.params.iter().enumerate() {
                let rt = match param_ty(t) {
                    _ if node_ps.contains(&i) => "tree::Node".to_string(),
                    Ty::Str | Ty::Markup | Ty::Unknown => "String".to_string(),
                    other => other.to_rust_type(),
                };
                ps.push(format!("{}{}: {}", own(p), p, rt));
            }
            ps
        } else if is_reactive_handler {
            let mut ps = vec!["state: &mut CrowLiveState".to_string()];
            for (p, t) in &f.params {
                let rt = match param_ty(t) {
                    Ty::Int => "i64".to_string(),
                    Ty::Float => "f64".to_string(),
                    Ty::Bool => "bool".to_string(),
                    Ty::Str | Ty::Markup | Ty::Unknown => "String".to_string(),
                    other => other.to_rust_type(),
                };
                ps.push(format!("{}{}: {}", own(p), p, rt));
            }
            ps
        } else if is_live_render {
            f.params.iter().enumerate().map(|(i, (p, _))| if i == 0 { format!("{}: &CrowLiveState", p) } else { format!("{}{}: String", own(p), p) }).collect()
        } else if is_live_handle {
            f.params
                .iter()
                .enumerate()
                .map(|(i, (p, _))| match i {
                    0 => format!("{}: &mut CrowLiveState", p),
                    1 => format!("{}: &str", p),
                    2 => format!("{}: Option<&str>", p),
                    _ => format!("{}{}: String", own(p), p),
                })
                .collect()
        } else {
            f.params
                .iter()
                .enumerate()
                .map(|(i, (p, t))| {
                    let rt = if node_ps.contains(&i) { "tree::Node".to_string() } else { param_ty(t).to_rust_type() };
                    if refs.contains(p) {
                        format!("{}: &{}", p, rt)
                    } else if changed.contains(p) {
                        // a parameter the body changes — `c = false`,
                        // `xs[0] = 5`, `p.x = 3` — is the body's own copy,
                        // as the interpreter's is (compiled, it had not built)
                        format!("mut {}: {}", p, rt)
                    } else {
                        format!("{}: {}", p, rt)
                    }
                })
                .collect()
        };
        let ret_ty = as_inferred(&f.ret);
        let answers = is_reactive_handler && self.handler_answers(f);
        let ret_str = if is_live_render || is_component_view {
            " -> tree::Node".to_string()
        } else if is_live_handle && !answers {
            String::new()
        } else {
            match &ret_ty {
                Ty::Unit => String::new(),
                t => format!(" -> {}", t.to_rust_type()),
            }
        };
        self.line("#[allow(unused_mut, unused_variables, non_snake_case, unreachable_code)]");
        self.line(&format!("fn {}({}){} {{", Self::rust_fn_name(&name), params.join(", "), ret_str));
        self.indent += 1;

        // the function's own context, restored when it is printed
        let saved = (
            std::mem::take(&mut self.scopes),
            std::mem::take(&mut self.ref_params),
            std::mem::take(&mut self.mutated),
            self.cur_ret.take(),
            self.returns_unit,
            std::mem::take(&mut self.cur_fn),
            self.view_mark,
        );
        // a recursive function's calls nest to the limit and no deeper, as
        // the interpreter counts them (crow_runtime::stops::DEPTH)
        if f.recursive {
            self.needs_crow_runtime = true;
            self.line(&format!("let __crow_depth = crow_runtime::stops::Depth::enter().unwrap_or_else(|e| crow_stop({}, e));", crate::ir::first_line(&f.body)));
        }
        self.scopes = vec![HashMap::new()];
        self.ref_params = refs;
        self.cur_ret = Some(ret_ty.clone());
        self.returns_unit = ret_str.is_empty();
        self.cur_fn = name.clone();
        self.mutated = Self::mutated_in(&f.body);
        for (i, (p, t)) in f.params.iter().enumerate() {
            let mut ty = as_inferred(t);
            if (is_reactive_handler || is_reactive_render) && matches!(ty, Ty::Unknown) {
                ty = Ty::Str;
            }
            if node_ps.contains(&i) {
                ty = Ty::Node;
            }
            self.declare(p, ty);
        }
        // a function that calls cpu[…] puts its caller's count back as it
        // returns (crow_runtime::cores)
        if crate::ir::sets_cores(&f.body) {
            self.needs_crow_runtime = true;
            self.line("let _cores· = crow_runtime::cores::Restore::new();");
        }
        // the vectors the body only reads and writes by index, kept plain
        // (vectors.rs); a parameter's is made as the body starts
        let saved_vecs = std::mem::take(&mut self.plain_vecs);
        let saved_ints = std::mem::take(&mut self.int_vecs);
        let saved_views = std::mem::take(&mut self.read_vecs);
        let saved_builders = std::mem::take(&mut self.text_builders);
        let saved_texts = std::mem::take(&mut self.indexed_texts);
        if !(is_reactive_render || is_reactive_handler || is_live_render || is_live_handle || is_component_view || self.emitting_dual || self.emitting_traced) {
            // and the lists of text it only builds and joins, kept as text
            // (builders.rs)
            self.text_builders = builders::text_builders(f);
            // and the texts it reads by position, each with what is known
            // of its start (texts.rs)
            self.indexed_texts = texts::indexed_texts(&f.params, &f.body);
            for (p, _) in &f.params {
                if self.indexed_texts.contains(p) {
                    self.needs_crow_runtime = true;
                    self.line(&format!("let {p}·known· = crow_runtime::text::Known::new();"));
                }
            }
            self.plain_vecs = vectors::plain_vectors(f);
            self.int_vecs = vectors::int_vectors(f, &self.plain_vecs);
            self.read_vecs = vectors::read_views(f, &self.plain_vecs);
            for (p, _) in &f.params {
                if self.plain_vecs.contains(p) {
                    self.needs_crow_runtime = true;
                    let (ty, made) = self.vector_of(p, p);
                    self.line(&format!("let mut {p}: {ty} = {made};"));
                }
                if self.read_vecs.contains(p) {
                    self.line(&format!("let {p}·v· = {p}.numbers();"));
                }
            }
        }

        self.view_mark = is_reactive_render && is_component_view && !self.derive_fns.contains(&name);
        let saved_nodes = std::mem::take(&mut self.node_locals);
        if self.view_mark || !node_ps.is_empty() {
            let named: BTreeSet<String> = node_ps.iter().map(|i| f.params[*i].0.clone()).collect();
            self.node_locals = self.node_locals(&f.body, &named);
        }
        if self.view_mark {
            // the view's last node, kept with what it read
            // (crow_web/src/live/views.rs): handed back when nothing it
            // read moved, else the view runs and its node is kept
            self.views_kept = true;
            let reads_owned = self.view_reads.get(&name).cloned();
            let reads = reads_owned.as_ref();
            let facts = reads.map(|r| r.facts.iter().map(|x| format!("{:?}", x)).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let always = match reads {
                None => "Some(\"its reads are not known\")".to_string(),
                Some(r) => match &r.always {
                    Some(why) => format!("Some({:?})", why),
                    None => "None".to_string(),
                },
            };
            // (its arguments' text is its key: each compares as it shows; past
            // views::KEY_MAX bytes there is none, and the view runs)
            // (a parameter its copy binds is left out, and its text kept
            // beside the key; one handed from a source is keyed by the
            // source's version: derive::specialize)
            let uses: Vec<crate::derive::ArgUse> = reads.map(|r| r.args.clone()).unwrap_or_default();
            let use_of = |i: usize| uses.get(i).cloned().unwrap_or(crate::derive::ArgUse::Value);
            // (one handed a node is not keyed, as the interpreter keys none
            // whose argument is a node)
            let args = if reads.is_some_and(|r| r.keyed) && node_ps.is_empty() {
                let ps: Vec<String> = f
                    .params
                    .iter()
                    .enumerate()
                    .filter_map(|(i, (p, _))| match use_of(i) {
                        crate::derive::ArgUse::Value => Some(format!("&{}", p)),
                        crate::derive::ArgUse::Bound => None,
                        crate::derive::ArgUse::Source { root, derive } => Some(format!("(\"@{}\", state.source_version({:?}, {}))", root, root, derive)),
                    })
                    .collect();
                format!("state.view_args(&{})", debug_tuple(&ps))
            } else {
                "None".to_string()
            };
            let bound_ps: Vec<String> = f.params.iter().enumerate().filter(|(i, _)| use_of(*i) == crate::derive::ArgUse::Bound).map(|(_, (p, _))| format!("&{}", p)).collect();
            let bound_args = if bound_ps.is_empty() {
                "None".to_string()
            } else {
                // (what it binds past the longest key: no key at all)
                self.line(&format!("let __bound: Option<String> = state.view_args(&{});", debug_tuple(&bound_ps)));
                "__bound".to_string()
            };
            // (its bindings computed again where what they read moved alone)
            let eval = if self.values_emitted() { "&|ids: &[u32]| __crow_values_eval(state, ids)" } else { "&|_: &[u32]| None" };
            let args = if bound_ps.is_empty() { args } else { format!("if __bound.is_some() {{ {} }} else {{ None }}", args) };
            // (and those it reads only in its bindings: derive::bind_sites)
            let bound = reads.map(|r| r.bound.iter().map(|x| format!("{:?}", x)).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            self.line(&format!(
                "let __view = match state.view_kept({:?}, &[{}], {}, &[{}], {}, {}, &|n: &str| __refresh_derive(state, n), {}) {{ Ok(r) => r, Err(n) => return *n }};",
                name, facts, always, bound, args, bound_args, eval
            ));
        }
        // the session's facts are read and written in place, where the body
        // does; a handler, which writes them, reads a derivation where it
        // uses it too — the memo answers at once unless a fact it reads has
        // moved — and a view, which writes none, reads its derivations once
        // as it starts
        let saved_facts = self.facts_in_state;
        self.facts_in_state = is_reactive_render || is_reactive_handler;
        // a route's handler reads the derivations it names as it starts
        // (the lowering binds each to a local), from the app's values
        if self.web_handlers.contains(&name) && !is_reactive_render && !is_reactive_handler && !Self::derivations_read(&f.body).is_empty() {
            self.line("let state: &CrowLiveState = crow_web::live::app();");
        }
        if is_reactive_render {
            if !self.derive_fns.is_empty() {
                for d in Self::derivations_read(&f.body) {
                    if d == name {
                        continue;
                    }
                    let dty = self.derives.get(&d).map(|x| as_inferred(&x.ty)).unwrap_or(Ty::Unknown);
                    self.line(&format!("let {} = __derive_{}(state);", d, d));
                    self.declare(&d, dty);
                }
            }
        }

        // a handler of no answer is void: its last statement runs for its
        // effect and the epilogue follows it; a function with a value, and a
        // handler that answers one, returns its last one
        let mut body = f.body.clone();
        let last = body.iter().rposition(|s| !matches!(s, Stmt::Line(_)));
        if is_reactive_handler || is_live_handle {
            if let Some(i) = last {
                match &body[i] {
                    Stmt::Return(Some(e)) if !answers => body[i] = Stmt::Do(e.clone()),
                    Stmt::Do(e) if answers && !crate::ir::is_unreached(e) && self.answer_fits(e, &f.ret) => body[i] = Stmt::Return(Some(e.clone())),
                    _ => {}
                }
            }
        } else if !matches!(ret_ty, Ty::Unit) {
            if let Some(i) = last {
                if let Stmt::Do(e) = &body[i] {
                    body[i] = Stmt::Return(Some(e.clone()));
                }
            }
        }
        if is_reactive_handler {
            self.needs_serde_json = true;
            let mut lines: Vec<String> = Vec::new();
            // the writes this handler made, each with what it says about its
            // rows (crow_db records them): the readers of their tables look
            // again, and a derivation over a slice they did not touch keeps
            // its value
            if self.needs_crow_db {
                if self.derive_fns.is_empty() {
                    lines.push("let _ = crow_db::take_write_keys();".to_string());
                } else {
                    lines.push("state.note_writes(crow_db::take_write_keys());".to_string());
                }
            } else if !self.derive_fns.is_empty() {
                for t in &f.tables_written {
                    lines.push(format!("state.note_table_write(\"{}\");", t));
                }
                // (a file it wrote, as it ran)
                lines.push("state.note_file_writes();".to_string());
            }
            self.reactive_epilogue = Some(lines);
        }

        self.emit_block(&body);
        // (a function that can fail and answers nothing, ending on a
        // statement that is no return — an `if`, a loop — answers its
        // success there: it had ended on `()`, and did not build, E0308;
        // Rosetta Code, 15 puzzle game)
        if !is_reactive_handler
            && !is_live_handle
            && matches!(&ret_ty, Ty::Result(inner) if **inner == Ty::Unit)
            && !matches!(last.map(|i| &body[i]), Some(Stmt::Return(_)))
        {
            self.line(UNIT_OK);
        }

        self.facts_in_state = saved_facts;
        if let Some(lines) = self.reactive_epilogue.take() {
            // (a body that ends without a value of its own answers `done`,
            // which nothing reads: its type's placeholder)
            let returned = answers && matches!(last.map(|i| &body[i]), Some(Stmt::Return(_)));
            if !returned {
                for l in &lines {
                    self.line(l);
                }
                if answers {
                    let none = self.leave();
                    self.line(&none);
                }
            }
        }
        self.node_locals = saved_nodes;
        let (scopes, refs, mutated, ret, unit, cur, mark) = saved;
        self.scopes = scopes;
        self.ref_params = refs;
        self.mutated = mutated;
        self.cur_ret = ret;
        self.returns_unit = unit;
        self.cur_fn = cur;
        self.view_mark = mark;
        self.plain_vecs = saved_vecs;
        self.int_vecs = saved_ints;
        self.read_vecs = saved_views;
        self.text_builders = saved_builders;
        self.lent_here = saved_lent;
        self.indexed_texts = saved_texts;
        self.indent -= 1;
        self.line("}");
        self.line("");
    }

    /// A derivation: its body, and the memoizing reader the state asks
    /// for the cached value or a recomputation.
    pub(crate) fn emit_derive(&mut self, d: &Derive) {
        let name = d.name.clone();
        let rt = as_inferred(&d.ty);
        let ty = match &rt {
            Ty::Unit | Ty::Unknown => "String".to_string(),
            t => t.to_rust_type(),
        };
        self.line("#[allow(unused_mut, unused_variables, non_snake_case, unreachable_code)]");
        self.line(&format!("fn __derive_body_{}(state: &CrowLiveState) -> {} {{", name, ty));
        self.indent += 1;
        let saved = (std::mem::take(&mut self.scopes), self.cur_ret.take(), self.returns_unit, std::mem::take(&mut self.cur_fn), std::mem::take(&mut self.mutated));
        self.scopes = vec![HashMap::new()];
        self.cur_ret = Some(rt.clone());
        self.returns_unit = false;
        self.cur_fn = name.clone();
        self.mutated = Self::mutated_in(&d.body);
        let saved_facts = std::mem::replace(&mut self.facts_in_state, true);
        for other in Self::derivations_read(&d.body) {
            if other == name {
                continue;
            }
            let oty = self.derives.get(&other).map(|x| as_inferred(&x.ty)).unwrap_or(Ty::Unknown);
            self.line(&format!("let {} = __derive_{}(state);", other, other));
            self.declare(&other, oty);
        }
        let mut body = d.body.clone();
        if let Some(i) = body.iter().rposition(|s| !matches!(s, Stmt::Line(_))) {
            if let Stmt::Do(e) = &body[i] {
                body[i] = Stmt::Return(Some(e.clone()));
            }
        }
        self.emit_block(&body);
        self.facts_in_state = saved_facts;
        let (scopes, ret, unit, cur, mutated) = saved;
        self.scopes = scopes;
        self.cur_ret = ret;
        self.returns_unit = unit;
        self.cur_fn = cur;
        self.mutated = mutated;
        self.indent -= 1;
        self.line("}");
        self.line("");

        let rs = &d.spec;
        // early cutoff: a value recomputed equal to the last keeps its
        // version, so what reads it (a derivation, a kept view) stays as it
        // is — a list, a record or a frame by its contents, as `eq`
        // compares them (one-view-design.md, phase 2)
        let eq = if matches!(rt, Ty::Int | Ty::Float | Ty::Str | Ty::Bool) || self.cuts_off(&rt) { "|a, b| a == b" } else { "|_a·, _b·| false" };
        let list = |xs: &BTreeSet<String>| xs.iter().map(|x| format!("\"{}\"", x)).collect::<Vec<_>>().join(", ");
        self.line(&format!(
            "static __DERIVE_SPEC_{n}: crow_web::live::DeriveSpec = crow_web::live::DeriveSpec {{ name: \"{n}\", facts: &[{f}], derives: &[{dd}], tables: &[{t}], now: {now}, external: {ext}, fresh: {fresh:?}, shared: {sh}, keys: &[{k}] }};",
            n = name,
            f = list(&rs.facts),
            dd = list(&rs.derives),
            t = list(&rs.tables),
            now = rs.now,
            ext = rs.external,
            fresh = d.fresh,
            sh = rs.shared,
            k = rs.keys.iter().map(|(t, (c, f))| format!("(\"{}\", \"{}\", \"{}\")", t, c, f)).collect::<Vec<_>>().join(", ")
        ));
        self.line(&format!("fn __derive_{}(state: &CrowLiveState) -> {} {{", name, ty));
        self.indent += 1;
        // its inputs brought up to date as its own reading: a view reading
        // it reads it alone, not what it reads (`CrowLiveState::deriving`)
        let inputs: Vec<&String> = rs.derives.iter().filter(|o| *o != &name).collect();
        if !inputs.is_empty() {
            self.line("state.deriving(|| {");
            self.indent += 1;
            for other in inputs {
                self.line(&format!("let _ = __derive_{}(state);", other));
            }
            self.indent -= 1;
            self.line("});");
        }
        if rs.tables.is_empty() {
            self.line(&format!("state.derive(&__DERIVE_SPEC_{n}, __derive_body_{n}, {eq})", n = name, eq = eq));
        } else {
            let pending = match &rt {
                Ty::Result(inner) => format!(
                    "Some((|| CrowResult {{ ok: false, value: {}, reason: \"loading\".to_string(), kind: \"pending\".to_string(), trace: vec![], captured: 0.0 }}) as fn() -> {})",
                    inner.default_rust_value(),
                    ty
                ),
                _ => "None".to_string(),
            };
            self.line(&format!("state.derive_bg(&__DERIVE_SPEC_{n}, __derive_body_{n}, {eq}, {pending}, __derive_{n})", n = name, eq = eq, pending = pending));
        }
        self.indent -= 1;
        self.line("}");
        self.line("");
    }

    /// A function `grad` differentiates over tensors, or one it reaches:
    /// its copy over traced values (crow_runtime::autograd::Traced), every
    /// number and tensor traced, every operation the kernel's.
    pub(crate) fn emit_traced_function(&mut self, f: &Fn) {
        let traced = |t: &Ty| matches!(as_inferred(t), Ty::Float | Ty::Tensor(..));
        // (a parameter the body assigns — the stream of a transformer
        // block, `x = x + …` — is the copy's own, as the plain copy's is;
        // the traced copy had taken it immutable, and the program did not
        // build: parity 242)
        let changed = Self::mutated_in(&f.body);
        // (a list or a record a call hands a derivative in, and an answer
        // that carries one, in its traced form: emit_rs/traced.rs)
        let active = self.part.active.get(&f.name).cloned().unwrap_or_default();
        let params: Vec<String> = f
            .params
            .iter()
            .map(|(p, t)| {
                let own = if changed.contains(p) { "mut " } else { "" };
                if traced(t) {
                    format!("{}{}: crow_runtime::autograd::Traced", own, p)
                } else if active.contains(p) && self.held_traced(&as_inferred(t)) {
                    format!("{}{}: {}", own, p, self.traced_rust_type(&as_inferred(t)))
                } else {
                    format!("{}{}: {}", own, p, as_inferred(t).to_rust_type())
                }
            })
            .collect();
        let ret = if traced(&f.ret) {
            "crow_runtime::autograd::Traced".to_string()
        } else if matches!(as_inferred(&f.ret), Ty::Result(i) if traced(&i)) {
            // (an answer that can fail holds a traced number or tensor:
            // emit_rs/traced.rs, parity 519)
            "CrowResult<crow_runtime::autograd::Traced>".to_string()
        } else if self.traced_answers.contains(&f.name) {
            self.traced_rust_type(&as_inferred(&f.ret))
        } else {
            as_inferred(&f.ret).to_rust_type()
        };
        self.needs_crow_runtime = true;
        self.line("#[allow(unused_mut, unused_variables, non_snake_case, unreachable_code)]");
        self.line(&format!("fn {}({}) -> {} {{", crate::ir::traced_name(&Self::rust_fn_name(&f.name)), params.join(", "), ret));
        self.indent += 1;
        let saved = (
            std::mem::take(&mut self.scopes),
            std::mem::take(&mut self.ref_params),
            std::mem::take(&mut self.mutated),
            self.cur_ret.take(),
            self.returns_unit,
            std::mem::take(&mut self.cur_fn),
        );
        self.scopes = vec![HashMap::new()];
        self.cur_ret = Some(as_inferred(&f.ret));
        self.returns_unit = false;
        self.cur_fn = f.name.clone();
        self.emitting_traced = true;
        let names_were = std::mem::replace(&mut self.active_names, active);
        self.mutated = Self::mutated_in(&f.body);
        for (p, t) in &f.params {
            self.declare(p, as_inferred(t));
        }
        let mut body = f.body.clone();
        if let Some(i) = body.iter().rposition(|s| !matches!(s, Stmt::Line(_))) {
            if let Stmt::Do(e) = &body[i] {
                body[i] = Stmt::Return(Some(e.clone()));
            }
        }
        for s in &body {
            self.emit_stmt(s);
        }
        self.emitting_traced = false;
        self.active_names = names_were;
        let (scopes, refs, mutated, ret, unit, cur) = saved;
        self.scopes = scopes;
        self.ref_params = refs;
        self.mutated = mutated;
        self.cur_ret = ret;
        self.returns_unit = unit;
        self.cur_fn = cur;
        self.indent -= 1;
        self.line("}");
        self.line("");
    }

    /// A function `grad` differentiates, over dual numbers.
    pub(crate) fn emit_dual_function(&mut self, f: &Fn) {
        let params: Vec<String> = f.params.iter().map(|(p, _)| format!("{}: CrowDual", p)).collect();
        self.line("#[allow(unused_mut, unused_variables, non_snake_case)]");
        self.line(&format!("fn {}({}) -> CrowDual {{", crate::ir::dual_name(&Self::rust_fn_name(&f.name)), params.join(", ")));
        self.indent += 1;
        let saved = (
            std::mem::take(&mut self.scopes),
            std::mem::take(&mut self.ref_params),
            std::mem::take(&mut self.mutated),
            self.cur_ret.take(),
            self.returns_unit,
            std::mem::take(&mut self.cur_fn),
        );
        self.scopes = vec![HashMap::new()];
        self.cur_ret = Some(Ty::Float);
        self.returns_unit = false;
        self.cur_fn = f.name.clone();
        self.emitting_dual = true;
        self.mutated = Self::mutated_in(&f.body);
        for (p, _) in &f.params {
            self.declare(p, Ty::Float);
        }
        let mut body = f.body.clone();
        if let Some(i) = body.iter().rposition(|s| !matches!(s, Stmt::Line(_))) {
            if let Stmt::Do(e) = &body[i] {
                body[i] = Stmt::Return(Some(e.clone()));
            }
        }
        for s in &body {
            self.emit_stmt(s);
        }
        self.emitting_dual = false;
        let (scopes, refs, mutated, ret, unit, cur) = saved;
        self.scopes = scopes;
        self.ref_params = refs;
        self.mutated = mutated;
        self.cur_ret = ret;
        self.returns_unit = unit;
        self.cur_fn = cur;
        self.indent -= 1;
        self.line("}");
        self.line("");
    }

    // ── handlers and their helpers ──────────────────────────────────

    /// The handlers whose value another handler reads (`r = add[5]`), or
    /// hands back to one that does (`return add[5]`): a handler nothing
    /// reads — a click's, one called for what it writes — is run for its
    /// effects alone.
    pub(crate) fn settle_read_handlers(&mut self) {
        let mut read = BTreeSet::new();
        let mut handed = Vec::new();
        for h in &self.reactive_event_handlers {
            if let Some(f) = self.fns.get(h) {
                let last = f.body.iter().rposition(|s| !matches!(s, Stmt::Line(_)));
                if let Some(Stmt::Do(e)) = last.map(|i| &f.body[i])
                    && let Some((callee, _)) = self.handler_call(e)
                {
                    handed.push((h.clone(), callee.to_string()));
                }
                self.handlers_read_in(&f.body, h, &mut read, &mut handed);
            }
        }
        loop {
            let before = read.len();
            for (f, callee) in &handed {
                if read.contains(f) {
                    read.insert(callee.clone());
                }
            }
            if read.len() == before {
                break;
            }
        }
        self.read_handlers = read;
    }

    /// A handler's call: its name and what it is handed.
    fn handler_call<'e>(&self, e: &'e Expr) -> Option<(&'e str, &'e [Expr])> {
        match e {
            Expr::Call { target: Target::User(f), args, .. } if self.reactive_event_handlers.contains(f) => Some((f, args)),
            _ => None,
        }
    }

    /// The handlers called in a handler's body, by what is done with their
    /// value: read, handed back (`handed`), or dropped, a statement alone.
    fn handlers_read_in(&self, body: &[Stmt], within: &str, read: &mut BTreeSet<String>, handed: &mut Vec<(String, String)>) {
        let note = |e: &Expr, read: &mut BTreeSet<String>| {
            crate::ir::visit_expr(e, &mut |x| {
                if let Some((callee, _)) = self.handler_call(x) {
                    read.insert(callee.to_string());
                }
            })
        };
        for s in body {
            match s {
                Stmt::Do(e) | Stmt::Return(Some(e)) => match self.handler_call(e) {
                    Some((callee, args)) => {
                        if matches!(s, Stmt::Return(_)) {
                            handed.push((within.to_string(), callee.to_string()));
                        }
                        args.iter().for_each(|a| note(a, read));
                    }
                    None => note(e, read),
                },
                Stmt::If { cond, then, els } => {
                    note(cond, read);
                    self.handlers_read_in(then, within, read, handed);
                    if let Some(els) = els {
                        self.handlers_read_in(els, within, read, handed);
                    }
                }
                Stmt::While { cond, body } => {
                    note(cond, read);
                    self.handlers_read_in(body, within, read, handed);
                }
                Stmt::For { iter, body, .. } => {
                    note(iter, read);
                    self.handlers_read_in(body, within, read, handed);
                }
                _ => crate::ir::visit_stmt(s, &mut |x| {
                    if let Some((callee, _)) = self.handler_call(x) {
                        read.insert(callee.to_string());
                    }
                }),
            }
        }
    }

    /// Whether a handler is printed with what it answers, for the handler
    /// that reads it: `r = add[5]`, `count = r * 2` of a page's handlers had
    /// not built (E0308: every handler was printed with no answer). One
    /// whose every value is of its answer's own kind; any other is run for
    /// its effects alone, as every handler was.
    pub(crate) fn handler_answers(&self, f: &Fn) -> bool {
        if !self.read_handlers.contains(&f.name) {
            return false;
        }
        fn known(t: &Ty) -> bool {
            match t {
                Ty::Int | Ty::Big | Ty::Float | Ty::Decimal | Ty::Fraction | Ty::Bool | Ty::Str | Ty::Markup | Ty::Json | Ty::Moment | Ty::Tensor(..) | Ty::Frame(_) | Ty::Record(_) | Ty::OptRecord(_) => true,
                Ty::List(i) | Ty::Map(_, i) | Ty::Result(i) => known(i),
                _ => false,
            }
        }
        let ret = as_inferred(&f.ret);
        let mut fits = (known(&ret) || matches!(&ret, Ty::Result(inner) if **inner == Ty::Unit)) && self.leaves_default(&ret, &mut BTreeSet::new());
        crate::ir::visit_stmts(&f.body, &mut |s| {
            if let Stmt::Return(Some(e)) = s {
                fits &= crate::ir::ends_program(e) || self.answer_fits(e, &f.ret);
            }
        });
        fits
    }

    /// Whether a value is of the kind a handler answers: the same Rust
    /// type, or a failure of any (which hands on its reason alone).
    fn answer_fits(&self, e: &Expr, ret: &Ty) -> bool {
        let (t, ret) = (as_inferred(&e.ty()), as_inferred(ret));
        match (&t, &ret) {
            (Ty::Result(got), Ty::Result(want)) => matches!(got.as_ref(), Ty::Unit | Ty::Unknown) || self.held_type(got) == self.held_type(want),
            (Ty::Result(_), _) => false,
            (_, Ty::Result(want)) => self.held_type(&t) == self.held_type(want),
            _ => self.held_type(&t) == self.held_type(&ret),
        }
    }

    /// `return` where a handler stops, or ends with no value of its own: its
    /// answer's placeholder, which nothing reads.
    pub(crate) fn leave(&self) -> String {
        match self.cur_ret.as_ref().filter(|_| !self.returns_unit) {
            Some(Ty::Result(inner)) => format!("return CrowResult {{ ok: true, value: {}, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }};", self.payload_default(inner)),
            Some(t) => format!("return {};", self.payload_default(t)),
            None => "return;".to_string(),
        }
    }

    /// `return …;` of a function's value: a handler's is made first, and what
    /// its writes say noted after it (the epilogue).
    fn hand_back(&mut self, value: &str) {
        match self.reactive_epilogue.clone().filter(|lines| !lines.is_empty()) {
            Some(lines) => {
                self.line(&format!("let _answer· = {};", value));
                for l in &lines {
                    self.line(l);
                }
                self.line("return _answer·;");
            }
            None => self.line(&format!("return {};", value)),
        }
    }

    /// After a helper a handler called: when it stopped, the handler stops.
    pub(crate) fn stop_check(&self) -> String {
        if self.reactive_epilogue.is_some() && self.reactive_event_handlers.contains(&self.cur_fn) {
            format!("if state.is_stopped() {{ {} }} ", self.leave())
        } else {
            String::new()
        }
    }

    /// Whether a collecting loop's body can stop the handler it stands in:
    /// it calls another, or an effect held to the commit is handed a value
    /// that failed. Such a loop gathers in the handler itself, since a
    /// `return` in a closure leaves the closure alone (`out = for x in xs`,
    /// `add[x]` had not built).
    pub(crate) fn stops_handler(&self, body: &[Stmt]) -> bool {
        if self.reactive_epilogue.is_none() {
            return false;
        }
        let mut out = false;
        visit_block(body, &mut |e| {
            out |= matches!(e, Expr::Call { target: Target::User(f), .. } if self.reactive_event_handlers.contains(f)) || call_name(e).is_some_and(|n| crate::table::held(&n));
        });
        out
    }


    /// What a decision on an error does here: a handler stops, a function
    /// with a value hands the error back, a void function returns, the top
    /// level halts. `v` names the failed value.
    pub(crate) fn refuse(&self, v: &str) -> String {
        self.refuse_at(v, &Decision::Branch)
    }

    /// `refuse` for a refusal of any kind: a halt names it (`cannot loop
    /// over an error value`).
    pub(crate) fn refuse_at(&self, v: &str, at: &Decision) -> String {
        if self.reactive_epilogue.is_some() {
            format!("{{ state.stop(format!(\"{} stopped: {{}}\", {v}.reason)); {} }}", self.shown_fn_name(), self.leave(), v = v)
        } else if self.returns_unit && !self.cur_fn.is_empty() {
            "return;".to_string()
        } else if let Some(ret) = self.cur_ret.clone().filter(|_| !self.cur_fn.is_empty()) {
            if self.view_mark {
                // (through view_exit: the view's level closes, and a value
                // still being caught up with marks it stale)
                return format!("return state.view_end(__view, tree::failed(&{v}.reason), state.tables_drawn());", v = v);
            }
            if self.in_view() {
                return format!("return tree::failed(&{v}.reason);", v = v);
            }
            // (a traced copy's answer that can fail holds a traced number or
            // tensor: emit_rs/traced.rs)
            let inner_default = match &ret {
                Ty::Result(inner) => self.payload_default(inner),
                other => other.default_rust_value(),
            };
            let trace = self.trace_format_expr();
            if matches!(ret, Ty::Result(_)) {
                format!(
                    "return CrowResult {{ ok: false, value: {}, reason: {v}.reason.clone(), kind: {v}.kind.clone(), trace: {{ let mut _t· = {v}.trace.clone(); crow_trace_push(&mut _t·, {}); _t· }}, captured: 0.0 }};",
                    inner_default,
                    trace,
                    v = v
                )
            } else {
                // a function whose value is not a result cannot hand the error
                // back: the program halts with the reason, as the top level does
                self.halt_at(v, at)
            }
        } else {
            self.halt_at(v, at)
        }
    }

    /// The program stops on a refused error, naming the line and the reason.
    fn halt_at(&self, v: &str, at: &Decision) -> String {
        format!(
            "{{ crow_runtime::host::stopped(&format!(\"line {}: {} — {{}}\", {v}.reason)); }}",
            self.line_now(),
            at.refusal(),
            v = v
        )
    }

    /// A condition, printed to stand before its block. One that is a
    /// result: an error refuses, a value decides.
    pub(crate) fn guard_condition(&mut self, cond: &Expr, cond_str: String) -> String {
        if !matches!(self.tt(cond), Ty::Result(_)) {
            return before_brace(cond_str);
        }
        let on_error = self.refuse("_c·");
        format!("{{ let _c· = &({}); if !_c·.ok {{ {} }} _c·.value }}", cond_str, on_error)
    }

    // ── statements ──────────────────────────────────────────────────

    pub(crate) fn emit_block(&mut self, block: &[Stmt]) {
        for (i, s) in block.iter().enumerate() {
            match self.field_taken_at(block, i) {
                Some(taken) => self.emit_stmt(&taken),
                None => self.emit_stmt(s),
            }
        }
    }

    /// `vs = c.verts` where the block next writes that field whole (`c.verts
    /// = vs`) and nothing between reads it (`ir::field_taken_at`, the rule
    /// the interpreter reads too): the field is taken out of the record
    /// (`std::mem::take`), where reading it had copied it. Lory's `line`
    /// copied every vertex the canvas held for each line it drew, and a
    /// chart of 500 candles drew six frames a second (Kite, 2026-11-07).
    /// The statement, its value the taken field, once the take is printed;
    /// None where the block is of another shape, or the local or the
    /// record is held in a form of the emitter's own.
    fn field_taken_at(&mut self, block: &[Stmt], i: usize) -> Option<Stmt> {
        let (c, f) = crate::ir::field_taken_at(block, i)?;
        let (v, expr, let_ty) = match &block[i] {
            Stmt::Let { var, ty, expr } => (var, expr, Some(ty)),
            Stmt::Set { var, expr } => (var, expr, None),
            _ => return None,
        };
        if (self.facts_in_state && (self.reactive_vars.contains_key(c) || self.reactive_vars.contains_key(v)))
            || self.static_handle_vars.contains(c)
            || self.ref_params.contains(c)
            || self.borrowed(c)
            || self.plain_vecs.contains(v)
            || self.text_builders.contains_key(v)
        {
            return None;
        }
        if !matches!(self.local_ty(c)?.text(), Ty::Record(_)) {
            return None;
        }
        let field_ty = self.tt(expr);
        if !matches!(field_ty, Ty::List(_) | Ty::Map(..) | Ty::Str | Ty::Bytes | Ty::Tensor(..)) {
            return None;
        }
        let held = match let_ty {
            Some(t) => as_inferred(t).text(),
            None => self.local_ty(v)?.text(),
        };
        if held != field_ty {
            return None;
        }
        self.line(&format!("let _fk· = std::mem::take(&mut {}.{});", c, Self::rust_field(f)));
        self.declare("_fk·", field_ty.clone());
        let taken = Expr::Move("_fk·".to_string(), expr.ty());
        Some(match &block[i] {
            Stmt::Let { var, ty, .. } => Stmt::Let { var: var.clone(), ty: ty.clone(), expr: taken },
            _ => Stmt::Set { var: v.clone(), expr: taken },
        })
    }

    /// A block in a scope of its own.
    fn emit_scoped(&mut self, block: &[Stmt]) {
        self.push_scope();
        self.emit_block(block);
        self.pop_scope();
    }

    pub(crate) fn emit_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Line(n) => self.current_line = *n,
            Stmt::Let { var, ty, expr } => self.emit_let(var, ty, expr),
            Stmt::Set { var, expr } => self.emit_set(var, expr),
            Stmt::Store { fact, expr } => {
                if self.facts_in_state && self.reactive_vars.contains_key(fact) {
                    self.emit_store_fact(fact, expr);
                } else if self.declared(fact) {
                    self.emit_set(fact, expr);
                } else if self.has_page_routes && self.cur_fn.is_empty() {
                    // a page program's top-level assignment set the default
                } else {
                    let v = self.owned_expr(expr);
                    self.line(&format!("{} = {};", fact, v));
                }
            }
            Stmt::SetPath { var, path, expr, taken } => self.emit_set_path(var, path, expr, *taken),
            Stmt::If { cond, then, els } => {
                let c = self.expr(cond);
                let c = self.guard_condition(cond, c);
                self.line(&format!("if {} {{", c));
                self.indent += 1;
                self.emit_scoped(then);
                self.indent -= 1;
                if let Some(e) = els {
                    self.line("} else {");
                    self.indent += 1;
                    self.emit_scoped(e);
                    self.indent -= 1;
                }
                self.line("}");
            }
            Stmt::While { cond, body } => {
                let infinite = matches!(cond, Expr::Const(Const::Bool(true), _));
                if infinite {
                    self.line("loop {");
                } else {
                    let c = self.expr(cond);
                    let c = self.guard_condition(cond, c);
                    self.line(&format!("while {} {{", c));
                }
                self.indent += 1;
                self.emit_scoped(body);
                self.indent -= 1;
                self.line("}");
            }
            Stmt::For { var, iter, body, parallel } => self.emit_for(var, iter, body, *parallel),
            Stmt::Return(Some(e)) => self.emit_return(e),
            Stmt::Return(None) => {
                if let Some(lines) = self.reactive_epilogue.clone() {
                    for l in &lines {
                        self.line(l);
                    }
                }
                // (a function that can fail and answers nothing answers its
                // success: `return;` there had not built, E0069; Rosetta
                // Code, 15 puzzle game)
                if !self.returns_unit && matches!(self.cur_ret.as_ref(), Some(Ty::Result(inner)) if **inner == Ty::Unit) {
                    self.line(&format!("return {};", UNIT_OK));
                } else {
                    let none = if self.reactive_epilogue.is_some() { self.leave() } else { "return;".to_string() };
                    self.line(&none);
                }
            }
            Stmt::Break => self.line("break;"),
            Stmt::Continue => self.line("continue;"),
            Stmt::Do(e) => self.emit_do(e),
            Stmt::Propagate { values, at } => {
                for v in values {
                    if matches!(self.local_ty(v), Some(Ty::Result(_))) {
                        let on_error = self.refuse_at("_c·", at);
                        self.line(&format!("{{ let _c· = &{}; if !_c·.ok {{ {} }} }}", v, on_error));
                    }
                }
            }
        }
    }

    fn emit_do(&mut self, e: &Expr) {
        // a local freed after its last read (the move pass's `move x`
        // alone): dropped where it is, when the function owns it — a
        // parameter lent, a borrowed loop item and a static handle are not
        // its to drop
        if let Expr::Move(v, _) = e {
            if self.declared(v) && !self.borrowed(v) && !self.lent_here.contains(v) && !self.ref_params.contains(v) && !self.static_handle_vars.contains(v) {
                self.line(&format!("drop({});", v));
            }
            return;
        }
        // cpu[n] bounds the loops that start after it, where it runs
        // (crow_runtime::cores); gpu[] is the program's resource
        if call_name(e).as_deref() == Some("cpu")
            && let [n] = super::program::call_args(e)
        {
            let n = self.expr(n);
            let line = self.line_now();
            self.needs_crow_runtime = true;
            self.line(&format!("crow_runtime::cores::set(({}) as i64).unwrap_or_else(|e| crow_stop({}, e));", n, line));
            return;
        }
        if call_name(e).as_deref() == Some("gpu") && super::program::call_args(e).len() <= 1 && matches!(e, Expr::Call { target: Target::Runtime(_), .. }) {
            self.note_feature("gpu");
            self.needs_crow_runtime = true;
            self.line("crow_runtime::gpu::set_gpu_enabled(true);");
            return;
        }
        let text = self.expr(e);
        self.line(&format!("{};", text));
        // (the line no run reaches ends its block: what followed it was
        // dropped, and a body ending there answers nothing — the lowering's
        // `unreached`)
        if crate::ir::is_unreached(e) {
            self.line("unreachable!(\"the program ended\");");
        }
    }

    /// Does an expression build a tree: a view's call, or inside a view an
    /// element, a chart, an icon or a bound input?
    pub(crate) fn makes_node(&self, e: &Expr) -> bool {
        match Emitter::raw(e) {
            Expr::Tree { .. } => self.in_view(),
            Expr::Call { target: Target::User(n), .. } => self.views.contains(n),
            Expr::Call { target: Target::Runtime(n), args, .. } => {
                self.in_view()
                    && (matches!(n.as_str(), "chart" | "field" | "slider" | "checkbox" | "toggle" | "radio" | "tabs" | "progress" | "icon") || (n == "select" && crate::ops::tree::is_control_call(n, args.len())))
            }
            _ => false,
        }
    }

    /// The locals of a view that hold a node and are read only where a
    /// node is placed — an element's child, the view's answer: held as the
    /// node (`tree::Node`), not its markup, so the page's nodes are the
    /// view's own (a kept view's subtree is shared, live/views.rs). Every
    /// other local holding a node holds its markup, as before.
    pub(crate) fn node_locals(&self, body: &[Stmt], params: &BTreeSet<String>) -> BTreeSet<String> {
        let views = &self.node_params;
        Self::node_holders(body, &|e| self.makes_node(e), &|v| views.get(v).cloned(), params).0
    }

    /// The names of a view's body that hold a node and are read only where
    /// a node is placed (`node_locals`, `node_params`): of `params` (the
    /// view's parameters taken as nodes, none set by the body), those that
    /// stay so, and the locals given only a node (`makes`) or such a name
    /// and never set otherwise. A read is a placing when it is an
    /// element's child, the view's answer, an argument of a view's node
    /// parameter (`node_args`), or the whole value given to such a local
    /// (`shown = body`, then `shown = access.no_access[]`, Myna's screen).
    pub(crate) fn node_holders(body: &[Stmt], makes: &dyn std::ops::Fn(&Expr) -> bool, node_args: &dyn std::ops::Fn(&str) -> Option<BTreeSet<usize>>, params: &BTreeSet<String>) -> (BTreeSet<String>, BTreeSet<String>) {
        let local = |e: &Expr| match Emitter::raw(e) {
            Expr::Local(n, _) | Expr::Move(n, _) => Some(n.clone()),
            _ => None,
        };
        let mut given: BTreeMap<String, Vec<Expr>> = BTreeMap::new();
        let mut other: BTreeSet<String> = BTreeSet::new();
        crate::ir::visit_stmts(body, &mut |s| match s {
            Stmt::Let { var, expr, .. } | Stmt::Set { var, expr } => given.entry(var.clone()).or_default().push(expr.clone()),
            Stmt::SetPath { var, .. } | Stmt::For { var, .. } => {
                other.insert(var.clone());
            }
            Stmt::Propagate { values, .. } => other.extend(values.iter().cloned()),
            _ => {}
        });
        let mut ps: BTreeSet<String> = params.iter().filter(|p| !given.contains_key(*p) && !other.contains(*p)).cloned().collect();
        let mut ls: BTreeSet<String> = given.keys().filter(|v| !other.contains(*v) && !params.contains(*v)).cloned().collect();
        let last = body.iter().rposition(|s| !matches!(s, Stmt::Line(_)));
        loop {
            let before = (ps.len(), ls.len());
            let holds = |n: &str, ps: &BTreeSet<String>, ls: &BTreeSet<String>| ps.contains(n) || ls.contains(n);
            let keep: BTreeSet<String> = ls.iter().filter(|v| given[*v].iter().all(|e| makes(e) || local(e).is_some_and(|n| holds(&n, &ps, &ls)))).cloned().collect();
            ls = keep;
            let mut reads: BTreeMap<String, (usize, usize)> = BTreeMap::new();
            crate::ir::visit_block(body, &mut |e| {
                if let Expr::Local(n, _) | Expr::Move(n, _) = e {
                    reads.entry(n.clone()).or_default().0 += 1;
                }
                if let Expr::Tree { children, .. } = e {
                    for c in children {
                        if let Some(n) = local(c) {
                            reads.entry(n).or_default().1 += 1;
                        }
                    }
                }
                if let Expr::Call { target: Target::User(v), args, .. } = e
                    && let Some(theirs) = node_args(v)
                {
                    for (j, a) in args.iter().enumerate() {
                        if theirs.contains(&j)
                            && let Some(n) = local(a)
                        {
                            reads.entry(n).or_default().1 += 1;
                        }
                    }
                }
            });
            crate::ir::visit_stmts(body, &mut |s| match s {
                Stmt::Return(Some(e)) => {
                    if let Some(n) = local(e) {
                        reads.entry(n).or_default().1 += 1;
                    }
                }
                Stmt::Let { var, expr, .. } | Stmt::Set { var, expr } if ls.contains(var) => {
                    if let Some(n) = local(expr) {
                        reads.entry(n).or_default().1 += 1;
                    }
                }
                _ => {}
            });
            if let Some(Stmt::Do(e)) = last.map(|i| &body[i])
                && let Some(n) = local(e)
            {
                reads.entry(n).or_default().1 += 1;
            }
            ps.retain(|p| reads.get(p).is_none_or(|(all, placed)| all == placed));
            ls.retain(|v| reads.get(v).is_some_and(|(all, placed)| all == placed && *all > 0));
            if (ps.len(), ls.len()) == before {
                break;
            }
        }
        (ls, ps)
    }

    /// The parameters of each view that take a node and are read only where
    /// a node is placed — an element's child, the view's answer, or a node
    /// parameter of a view it hands it to (a greatest fixpoint): held as the
    /// node (`tree::Node`), not its markup, as `node_locals` holds a local.
    /// A view handed its page's body (finchdash's pages hand theirs to
    /// Myna's `workbench.screen`) had placed the body's markup, so the
    /// bindings and kept views inside it were lost to the page: a values
    /// turn set nothing there and its clock stood still, and a kept node's
    /// field differed from a render's (one-view-design.md §7, three faults
    /// a real app found, 2026-11-16). A view held as a function value keeps
    /// its markup parameters, as before.
    pub(crate) fn node_params(fns: &BTreeMap<String, Fn>) -> BTreeMap<String, BTreeSet<usize>> {
        use crate::ir::FnKind;
        let mut held: BTreeSet<String> = BTreeSet::new();
        for f in fns.values() {
            crate::ir::visit_block(&f.body, &mut |e| {
                if let Expr::FnRef(n, _) = e {
                    held.insert(n.clone());
                }
            });
        }
        let mut cand: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for f in fns.values().filter(|f| f.kind == FnKind::View && !held.contains(&f.name)) {
            let mut set: BTreeSet<String> = BTreeSet::new();
            crate::ir::visit_stmts(&f.body, &mut |s| match s {
                Stmt::Let { var, .. } | Stmt::Set { var, .. } | Stmt::SetPath { var, .. } | Stmt::For { var, .. } => {
                    set.insert(var.clone());
                }
                Stmt::Propagate { values, .. } => set.extend(values.iter().cloned()),
                _ => {}
            });
            let ps: BTreeSet<usize> = f
                .params
                .iter()
                .enumerate()
                .filter(|(_, (p, t))| matches!(as_inferred(t), Ty::Markup | Ty::Node) && !set.contains(p))
                .map(|(i, _)| i)
                .collect();
            if !ps.is_empty() {
                cand.insert(f.name.clone(), ps);
            }
        }
        let static_makes = |e: &Expr| match Emitter::raw(e) {
            Expr::Tree { .. } => true,
            Expr::Call { target: Target::User(n), .. } => fns.get(n).is_some_and(|g| g.kind == FnKind::View),
            Expr::Call { target: Target::Runtime(n), args, .. } => matches!(n.as_str(), "chart" | "field" | "slider" | "checkbox" | "toggle" | "radio" | "tabs" | "progress" | "icon") || (n == "select" && crate::ops::tree::is_control_call(n, args.len())),
            _ => false,
        };
        loop {
            let mut changed = false;
            let names: Vec<String> = cand.keys().cloned().collect();
            for name in names {
                let f = &fns[&name];
                let ps = cand[&name].clone();
                let named: BTreeSet<String> = ps.iter().map(|i| f.params[*i].0.clone()).collect();
                let snapshot = cand.clone();
                let (_, kept) = Self::node_holders(&f.body, &static_makes, &|v| snapshot.get(v).cloned(), &named);
                let left: BTreeSet<usize> = ps.iter().copied().filter(|i| kept.contains(&f.params[*i].0)).collect();
                if left != ps {
                    changed = true;
                    if left.is_empty() {
                        cand.remove(&name);
                    } else {
                        cand.insert(name, left);
                    }
                }
            }
            if !changed {
                break;
            }
        }
        cand
    }

    fn emit_let(&mut self, var: &str, ty: &Ty, expr: &Expr) {
        self.emit_let_value(var, ty, expr);
        // a text read by position: what is known of its start, none yet
        if self.indexed_texts.contains(var) {
            self.needs_crow_runtime = true;
            self.line(&format!("let {var}·known· = crow_runtime::text::Known::new();"));
        }
    }

    fn emit_let_value(&mut self, var: &str, ty: &Ty, expr: &Expr) {
        if self.text_builders.contains_key(var) {
            self.line(&format!("let mut {var}: String = String::new(); let mut {var}·count·: i64 = 0;"));
            self.declare(var, as_inferred(ty));
            return;
        }
        if self.plain_vecs.contains(var) {
            let text = self.owned_expr(expr);
            let (vty, made) = self.vector_of(var, &text);
            self.line(&format!("let mut {}: {} = {};", var, vty, made));
            self.declare(var, as_inferred(ty));
            return;
        }
        let node_held = matches!(Emitter::raw(expr), Expr::Local(n, _) | Expr::Move(n, _) if self.local_ty(n) == Some(Ty::Node));
        if self.node_locals.contains(var) && (self.makes_node(expr) || node_held) {
            let text = self.owned_expr(expr);
            let m = if self.mutated.contains(var) { "mut " } else { "" };
            self.line(&format!("let {}{}: tree::Node = tree::Node::from({});", m, var, text));
            self.declare(var, Ty::Node);
            return;
        }
        let mut text = self.owned_expr(expr);
        let mut holds_markup = false;
        // (a view's node held where markup is held — in a view, or outside
        // one where the name is markup — is its HTML, as the interpreter's
        // view answers it)
        if self.makes_node(expr) && (self.in_view() || matches!(as_inferred(ty), Ty::Markup | Ty::Str)) {
            text = format!("({}).to_html()", text);
            holds_markup = true;
        }
        let mut t = self.tt_full(expr);
        if holds_markup {
            t = Ty::Markup;
        }
        if t.has_unknown() {
            let declared = as_inferred(ty);
            // a first binding that cannot fail is not a result because a
            // later one can (`ts = []`, then `ts = push[ts, float[x]]`): the
            // later is a consumption point, and the variable holds values
            let declared = if matches!(t, Ty::Result(_)) { declared } else { Self::inner(&declared) };
            if !declared.has_unknown() || matches!(t, Ty::Unknown) {
                t = declared;
            } else if declared.compatible(&t) {
                // (each partly known — a map of maps nothing is written into
                // yet, `Map(Map(?))` declared and `Map(?)` made — what each
                // knows, joined: the value's alone had declared a map of
                // text, and the program did not build)
                t = declared.unify(&t);
            }
        }
        if matches!(t, Ty::Int) && matches!(as_inferred(ty), Ty::Float) {
            t = Ty::Float;
            text = format!("({}) as f64", text);
        }
        // a variable holding a record or none (a tree's child, 0 where
        // there is none): 0 is none, a record is wrapped
        if let Ty::OptRecord(_) = as_inferred(ty) {
            if matches!(Emitter::raw(expr), Expr::Const(Const::Int(0), _)) {
                t = as_inferred(ty);
                text = "None".to_string();
            } else if matches!(t, Ty::Record(_)) {
                t = as_inferred(ty);
                text = format!("Some(crow_runtime::link::new({}))", text);
            }
        }
        let text = self.held_form(var, &as_inferred(ty), expr, text);
        let kw = if self.mutated.contains(var) { "let mut" } else { "let" };
        let in_live_callback = self.live_render_fns.contains(&self.cur_fn) || self.live_handle_fns.contains(&self.cur_fn) || self.views.contains(&self.cur_fn);
        if self.emitting_dual || self.emitting_traced || in_live_callback || matches!(t, Ty::Unknown) {
            self.line(&format!("{} {} = {};", kw, var, text));
        } else {
            self.line(&format!("{} {}: {} = {};", kw, var, t.to_rust_type(), text));
        }
        self.declare(var, t);
    }

    fn emit_set(&mut self, var: &str, expr: &Expr) {
        self.emit_set_value(var, expr);
        // a text read by position given a new text: nothing known of it
        if self.indexed_texts.contains(var) {
            self.line(&format!("{var}·known·.reset();"));
        }
    }

    fn emit_set_value(&mut self, var: &str, expr: &Expr) {
        if let Some(sep) = self.text_builders.get(var).cloned() {
            match builders::appended(var, expr) {
                Some(piece) => self.emit_append(var, &sep, piece),
                None => self.line(&format!("{var}.clear(); {var}·count· = 0;")),
            }
            return;
        }
        if self.plain_vecs.contains(var) {
            // a number pushed: onto the vector (vectors.rs)
            if let Some(n) = vectors::pushed(var, expr) {
                let val = self.expr(n);
                self.line(&format!("{{ let _v· = {}; {}.push(_v·); }}", self.vector_number(var, &val), var));
                return;
            }
            let text = self.owned_expr(expr);
            let (_, made) = self.vector_of(var, &text);
            self.line(&format!("{} = {};", var, made));
            return;
        }
        // `x = push[x, v]` and its kin move `x` into the runtime call so the
        // collection grows in place; every other shape clones
        self.move_target = if self.declared(var) && !self.static_handle_vars.contains(var) && !self.ref_params.contains(var) && Self::in_place_call_on(expr, var) {
            Some(var.to_string())
        } else {
            None
        };
        let mut text = self.owned_expr(expr);
        self.move_target = None;
        if self.node_locals.contains(var) && self.local_ty(var) == Some(Ty::Node) {
            self.line(&format!("{} = tree::Node::from({});", var, text));
            return;
        }
        if self.makes_node(expr) && (self.in_view() || self.local_ty(var).is_some_and(|t| matches!(t, Ty::Markup | Ty::Str))) {
            text = format!("({}).to_html()", text);
        }
        let new_ty = self.tt(expr);
        if let Some(existing) = self.local_ty(var) {
            let existing = existing.text();
            // a result assigned into a variable whose first value could not
            // fail: the lowering refuses the error first (spec, Reassignment);
            // one whose type only this backend knew is refused the same way
            if let Ty::Result(inner) = &new_ty {
                if existing.compatible(inner) || (matches!(existing, Ty::Float) && matches!(inner.as_ref(), Ty::Int)) {
                    let abort = self.refuse_at("_asg·", &Decision::Assign(var.to_string()));
                    let cast = if matches!(existing, Ty::Float) && matches!(inner.as_ref(), Ty::Int) { " as f64" } else { "" };
                    // (in the form the variable holds: traced in a traced copy)
                    let value = self.held_form(var, &existing, expr, format!("_asg·.value{}", cast));
                    self.line(&format!("{{ let _asg· = {}; if !_asg·.ok {{ {} }} {} = {}; }}", text, abort, var, value));
                    return;
                }
            }
            if matches!(existing, Ty::Float) && matches!(new_ty, Ty::Int) {
                let value = self.held_form(var, &existing, expr, format!("({}) as f64", text));
                self.line(&format!("{} = {};", var, value));
                return;
            }
            // a variable holding a record or none given 0, or a record
            if let Ty::OptRecord(_) = &existing {
                if matches!(Emitter::raw(expr), Expr::Const(Const::Int(0), _)) {
                    self.line(&format!("{} = None;", var));
                    return;
                }
                if matches!(new_ty, Ty::Record(_)) {
                    self.line(&format!("{} = Some(crow_runtime::link::new({}));", var, text));
                    return;
                }
            }
            // a plain value given to a variable whose first value could
            // fail: the variable keeps holding a value that can fail, and
            // this one is a success (`cur = loss[…]`, then `cur = inf`:
            // the interpreter had run it, and this backend refused it)
            if let Ty::Result(inner) = &existing {
                if !matches!(new_ty, Ty::Result(_)) && (inner.compatible(&new_ty) || (matches!(inner.as_ref(), Ty::Float) && matches!(new_ty, Ty::Int))) {
                    let cast = if matches!(inner.as_ref(), Ty::Float) && matches!(new_ty, Ty::Int) { " as f64" } else { "" };
                    let value = self.payload_form(&format!("({}){}", text, cast), inner);
                    self.line(&format!("{} = CrowResult {{ ok: true, value: {}, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }};", var, value));
                    return;
                }
            }
            if !existing.compatible(&new_ty) {
                self.fail(format!("cannot reassign '{}' from {} to {} — variable type cannot change", var, existing.crow_name(), new_ty.crow_name()));
            }
        }
        let held = self.local_ty(var).map(|t| t.text()).unwrap_or_else(|| new_ty.clone());
        let text = self.held_form(var, &held, expr, text);
        self.line(&format!("{} = {};", var, text));
    }

    /// A statement after the lines it needs, in a block of its own when
    /// there are any (the indices a path assignment found first).
    fn line_after(&mut self, found: &[String], text: &str) {
        if found.is_empty() {
            self.line(text);
        } else {
            self.line(&format!("{{ {} {} }}", found.join(" "), text));
        }
    }

    /// `x = push[x, v]`: an in-place builtin whose collection is `x` itself.
    fn in_place_call_on(e: &Expr, var: &str) -> bool {
        match e {
            Expr::Call { target: target @ (Target::Runtime(_) | Target::Row(_)), args, .. } => {
                // (a row of any module that takes its collection whole —
                // sys's bytes — or a core row named in place)
                let in_place = match target {
                    Target::Row(row) => row.takes_in_place() || (row.module.is_empty() && in_place_builtin(row.name)),
                    Target::Runtime(path) => in_place_builtin(path),
                    _ => return false,
                };
                // only when the right side reads the variable once (spec:
                // `xs = push[xs, float[len[xs]]]` reads it again after the
                // move, and is a copy)
                let mut again = false;
                for a in args.iter().skip(1) {
                    crate::ir::visit_expr(a, &mut |x| again |= matches!(x, Expr::Local(n, _) | Expr::Move(n, _) if n == var));
                }
                !again && in_place && matches!(args.first().map(Emitter::raw), Some(Expr::Move(v, _)) | Some(Expr::Local(v, _)) if v == var)
            }
            _ => false,
        }
    }

    fn emit_set_path(&mut self, var: &str, path: &[PathStep], expr: &Expr, taken: bool) {
        if taken
            && !(self.facts_in_state && self.reactive_vars.contains_key(var))
            && !self.static_handle_vars.contains(var)
            && !self.plain_vecs.contains(var)
            && !self.text_builders.contains_key(var)
            && !self.ref_params.contains(var)
            && self.emit_grown_in_place(var, path, expr)
        {
            return;
        }
        if self.emit_field_through_call(var, path, expr) {
            return;
        }
        if self.plain_vecs.contains(var)
            && let [PathStep::Index(i)] = path
        {
            // the value first, then the index, as the interpreter reads them
            let val = self.expr(expr);
            let idx = self.expr(i);
            let at = self.index_at("_i·", &format!("{}.len()", var));
            self.line(&format!("{{ let _v· = {}; let _i· = {}; let _k· = {}; {}[_k·] = _v·; }}", self.vector_number(var, &val), idx, at, var));
            return;
        }
        // a part of a fact of the session (`items[0] = x`, `p.qty = 3`),
        // written in place: the value first, then the write, then the
        // fact's version (typed-values-design.md §6)
        let in_facts = self.facts_in_state && self.reactive_vars.contains_key(var);
        // (a local read again later is copied in: a growing int is no Copy;
        // and a field read is copied out of its record — `m[k] = c.whole`
        // of a loop's borrowed record had moved the field out, E0507,
        // parity 318)
        // (any local the IR reads again: a text written into a list, then
        // read, had been moved by the write, E0382; Rosetta Code, Best
        // shuffle)
        // (and a last read of a local the function does not own — a
        // record parameter lent, `k.bars = b`: printed bare, the field had
        // been given a reference, E0308; Kite's `set_bars`, parity 479)
        let copied = matches!(expr, Expr::Local(..) | Expr::Field { .. }) || (matches!(expr, Expr::Move(..)) && !self.moved_local(expr));
        let mut val = if copied { self.owned_expr(expr) } else { self.expr(expr) };
        if in_facts {
            self.line("{");
            self.indent += 1;
            self.line(&format!("let _fv· = {};", val));
            val = "_fv·".to_string();
        }
        self.emit_set_path_with(var, path, &val, expr, in_facts);
        if in_facts {
            self.line(&format!("state.touch(\"{}\");", var));
            self.indent -= 1;
            self.line("}");
        }
    }

    /// A fact of the session written in place: the value converted as an
    /// assignment converts it (an int into a float, a value that can fail
    /// refused first), then the fact's version bumps when the value moved,
    /// as the state's own `set` decides (typed-values-design.md §6).
    fn emit_store_fact(&mut self, fact: &str, expr: &Expr) {
        let existing = self.reactive_vars.get(fact).map(|(t, _)| t.clone()).unwrap_or(Ty::Unknown).text();
        let text = self.owned_expr(expr);
        let new_ty = self.tt(expr);
        let float_from_int = |a: &Ty, b: &Ty| matches!(a, Ty::Float) && matches!(b, Ty::Int);
        let value = match &new_ty {
            Ty::Result(inner) if !matches!(existing, Ty::Result(_)) && (existing.compatible(inner) || float_from_int(&existing, inner)) => {
                let abort = self.refuse_at("_asg·", &Decision::Assign(fact.to_string()));
                let cast = if float_from_int(&existing, inner) { " as f64" } else { "" };
                format!("{{ let _asg· = {}; if !_asg·.ok {{ {} }} _asg·.value{} }}", text, abort, cast)
            }
            _ if float_from_int(&existing, &new_ty) => format!("({}) as f64", text),
            _ => {
                if !matches!(existing, Ty::Unknown) && !existing.compatible(&new_ty) {
                    self.fail(format!("cannot reassign '{}' from {} to {} — variable type cannot change", fact, existing.crow_name(), new_ty.crow_name()));
                }
                text
            }
        };
        let field = Self::rust_field(fact);
        let moved = if self.crow_compares(&existing) {
            format!("__facts(&*state).{} != _v·", field)
        } else {
            format!("serde_json::to_value(&__facts(&*state).{}).ok() != serde_json::to_value(&_v·).ok()", field)
        };
        self.line(&format!("{{ let _v· = {}; let _moved· = {}; __facts_mut(state).{} = _v·; if _moved· {{ state.touch(\"{}\"); }} }}", value, moved, field, fact));
    }

    /// Whether a derivation of the type keeps its version when recomputed
    /// equal (early cutoff), as the interpreter's `same_value` decides: a
    /// number, a text, a truth, and a list, a map, a record or a value that
    /// can fail of them — a frame, a tensor, a decimal or a parsed value
    /// always moves on.
    pub(crate) fn cuts_off(&self, t: &Ty) -> bool {
        fn cuts(e: &Emitter, t: &Ty, seen: &mut BTreeSet<String>) -> bool {
            match t {
                // (a decimal compares equal at another scale, which shows
                // otherwise: it moves on)
                Ty::Int | Ty::Big | Ty::Fraction | Ty::Float | Ty::Bool | Ty::Str | Ty::Markup => true,
                Ty::List(i) | Ty::Map(_, i) | Ty::Result(i) => cuts(e, i, seen),
                Ty::Record(n) => {
                    if !seen.insert(n.clone()) {
                        return true;
                    }
                    e.record_compares(n, &mut BTreeSet::new()) && e.part.structs.iter().find(|s| &s.name == n).is_some_and(|s| s.fields.iter().all(|(_, f)| cuts(e, f, seen)))
                }
                _ => false,
            }
        }
        cuts(self, t, &mut BTreeSet::new())
    }

    /// Whether values of a type compare in Rust as `eq` compares them.
    pub(crate) fn crow_compares(&self, t: &Ty) -> bool {
        match t {
            Ty::Int | Ty::Big | Ty::Decimal | Ty::Fraction | Ty::Float | Ty::Bool | Ty::Str | Ty::Markup | Ty::Json | Ty::Tensor(..) | Ty::Frame(_) | Ty::Column(_) | Ty::Unknown => true,
            Ty::List(i) | Ty::Map(_, i) | Ty::Result(i) => self.crow_compares(i),
            Ty::Record(n) => self.record_compares(n, &mut BTreeSet::new()),
            _ => false,
        }
    }

    fn emit_set_path_with(&mut self, var: &str, path: &[PathStep], val: &str, given: &Expr, in_facts: bool) {
        let val = val.to_string();
        // the object the last step writes into, and its type; each list
        // index is found before the write (`out[m].status = …` read
        // `out.len()` inside the element it was writing, which Rust's
        // borrows refuse)
        let mut obj = if in_facts {
            format!("__facts_mut(state).{}", Self::rust_field(var))
        } else if self.static_handle_vars.contains(var) {
            format!("__crow_handle_{}.get().unwrap().clone()", var)
        } else {
            var.to_string()
        };
        let mut ty = if in_facts { self.reactive_vars.get(var).map(|(t, _)| t.clone()).unwrap_or(Ty::Unknown).text() } else { self.local_ty(var).unwrap_or(Ty::Unknown).text() };
        // the value first, then the path's positions, left to right, and only
        // then what they reach, as the interpreter's write reads them
        // (`g[say[0]][say[1]] = say[2]` had found its first list before the
        // value was computed, so an effect ran, and a stop was named, out of
        // its order: parity 626)
        self.push_scope();
        let failed = !in_facts && matches!(ty, Ty::Result(_));
        let (mut found, path) = if path.len() > 1 || failed { self.bound_positions(path) } else { (Vec::new(), path.to_vec()) };
        let front = &path[..path.len().saturating_sub(1)];
        let reaches = front.iter().any(|p| matches!(p, PathStep::Index(_)));
        let mut val = val;
        let still = matches!(Emitter::raw(given), Expr::Local(..) | Expr::Move(..)) || Self::constant_item(given);
        if (failed || reaches || !found.is_empty()) && !still {
            found.insert(0, format!("let _sv· = {};", val));
            val = "_sv·".to_string();
        }
        // a value that failed has no items to set, as it has none to read
        // (spec, Errors): the program stops as the interpreter does, and a
        // value that holds one is written into (`t[0] = 5.0` on a tensor a
        // moment's text reached had asked the status for its length, and
        // the compiled program did not build)
        if let (true, Ty::Result(inner)) = (failed, ty.clone()) {
            found.push(format!(
                "{{ let _c· = &{}; if !_c·.ok {{ crow_stop({}, format!(\"cannot set an item of an error value — {{}}\", _c·.reason)); }} }}",
                obj,
                self.line_now()
            ));
            obj = format!("{}.value", obj);
            ty = inner.as_ref().clone();
        }
        let (reached, mut obj, mut ty) = self.path_prefix(obj, ty, front);
        found.extend(reached);
        match path.last() {
            Some(PathStep::Field(f)) => {
                (obj, ty) = self.through_link(obj, &ty, f);
                if matches!(ty, Ty::Map(..)) {
                    self.line_after(&found, &format!("{}.insert(\"{}\".to_string(), {});", obj, f, val));
                } else {
                    // a link given a record holds it, given 0 none, as a
                    // constructor's field does
                    let held = match &ty {
                        Ty::Record(s) => self.structs.get(s).and_then(|d| d.fields.iter().find(|(n, _)| n == f).map(|(_, t)| as_inferred(t))),
                        _ => None,
                    };
                    let val = match held {
                        // (a field that can fail given a plain value: a success)
                        Some(Ty::Result(_)) if !matches!(self.tt(given), Ty::Result(_)) => ok_of(&val),
                        Some(Ty::OptRecord(_)) if matches!(Emitter::raw(given), Expr::Const(Const::Int(0), _)) => "None".to_string(),
                        Some(Ty::OptRecord(_)) if matches!(Self::inner(&self.tt(given)), Ty::Record(_)) => format!("Some(crow_runtime::link::new({}))", val),
                        _ => val,
                    };
                    self.line_after(&found, &format!("{}.{} = {};", obj, Self::rust_field(f), val));
                }
            }
            Some(PathStep::Index(i)) => {
                let idx = self.expr(i);
                // a plain value written where the items can fail is a
                // success, as a variable that can fail takes one (`m['b'] =
                // 5` beside `m['a'] = int[t]`: printed bare, it did not
                // build — parity 318)
                let val = match &ty {
                    Ty::Map(_, item) | Ty::List(item) if matches!(item.as_ref(), Ty::Result(_)) && !matches!(self.tt(given), Ty::Result(_)) => ok_of(&val),
                    // (an item that holds a record or none given a record
                    // holds it, given 0 none, as a field does)
                    Ty::List(item) if matches!(item.as_ref(), Ty::OptRecord(_)) && matches!(Emitter::raw(given), Expr::Const(Const::Int(0), _)) => "None".to_string(),
                    Ty::List(item) if matches!(item.as_ref(), Ty::OptRecord(_)) && matches!(Self::inner(&self.tt(given)), Ty::Record(_)) => format!("Some(crow_runtime::link::new({}))", val),
                    _ => val,
                };
                match &ty {
                    // the value first, then a copy of the key: `m[k] = m[k] + 1`
                    // reads the key after the insert would have taken it, and
                    // the program may read it again after
                    // (a map keyed by ints takes its int as it is: the key had
                    // been made text, and the program did not build — crow
                    // check --self)
                    Ty::Map(crate::ir::Key::Int, _) => self.line_after(&found, &format!("{{ let _v· = {}; {}.insert(({}) as i64, _v·); }}", val, obj, idx)),
                    Ty::Map(..) => self.line_after(&found, &format!("{{ let _v· = {}; {}.insert(({}).to_string(), _v·); }}", val, obj, idx)),
                    // the value first, then the index, as the interpreter
                    // reads them (a stop in each had reported the other's
                    // first when both failed); a tensor's number is set
                    // where the tensor lies — it had been copied out and
                    // built again at every write, n-body's 75 a step
                    Ty::Tensor(..) => {
                        self.needs_crow_runtime = true;
                        self.line_after(&found, &format!(
                            "{{ let _v· = ({}) as f64; let _i· = {}; crow_runtime::core::set_flat_at(&mut {}, _i·, _v·).unwrap_or_else(|e| crow_stop({}, e)); }}",
                            val, idx, obj, self.line_now()
                        ));
                    }
                    // (an item of no known kind is an item of a list nothing
                    // was put into: finding it stops the program, as the
                    // interpreter stops, before the write — printed as a
                    // list's write, `g[0][0] = 1` of `g = []` had not built;
                    // Rosetta Code, Abelian sandpile model)
                    Ty::Unknown => self.line_after(&found, &format!("{{ let _v· = {}; let _ = _v·; crow_stop({}, \"an item of no known kind is written by position\".to_string()); }}", val, self.line_now())),
                    _ => self.line_after(&found, &format!("{{ let _v· = {}; let _i· = {}; let _idx· = {}; {}[_idx·] = _v·; }}", val, idx, self.index_at("_i·", &format!("{}.len()", obj)), obj)),
                }
            }
            None => self.line_after(&found, &format!("{} = {};", obj, val)),
        }
        self.pop_scope();
    }

    /// A path's positions as its write reads them: one that acts or can
    /// stop, and a map's key that no local or literal holds, is bound to a
    /// name in its place, left to right. Written out where the path is
    /// read, a key had been computed at each use of the place it names —
    /// `m[next[]][0][1] = 'z'` called `next` three times (parity 626).
    fn bound_positions(&mut self, path: &[PathStep]) -> (Vec<String>, Vec<PathStep>) {
        let mut binds = Vec::new();
        let mut bound = Vec::with_capacity(path.len());
        for (k, step) in path.iter().enumerate() {
            let PathStep::Index(i) = step else {
                bound.push(step.clone());
                continue;
            };
            let number = matches!(Self::inner(&self.tt(i)), Ty::Int | Ty::Big);
            if matches!(Emitter::raw(i), Expr::Const(..) | Expr::Local(..) | Expr::Move(..)) || number && crate::ir::quiet(i) {
                bound.push(step.clone());
                continue;
            }
            let (name, ty) = (format!("_p{}·", k), as_inferred(&self.tt(i)));
            binds.push(format!("let {} = {};", name, self.owned_expr(i)));
            self.declare(&name, ty.clone());
            bound.push(PathStep::Index(Expr::Local(name, ty)));
        }
        (binds, bound)
    }

    /// A map's key lent to a look-up, and to the words of a missing one:
    /// read where it lies, never moved. The place a path reaches is written
    /// more than once in a write (its length, then its item), and a key a
    /// local held had been moved by the first (`m[k][0] = 5` had not built
    /// where `k` was read again, or the item was a list's: parity 626).
    fn key_lent(&mut self, key: &crate::ir::Key, i: &Expr) -> (String, String) {
        if let Expr::Const(Const::Str(s), _) = Emitter::raw(i) {
            return (format!("{:?}", s), format!("&{:?}", s));
        }
        let k = self.expr(i);
        match key {
            crate::ir::Key::Int => (format!("&(({}) as i64)", k), format!("&({})", k)),
            _ => (format!("&*({})", k), format!("&({})", k)),
        }
    }

    /// A link written through is the record it holds, copied first where
    /// another value holds it too (crow_runtime::link::make_mut): values
    /// stay values; none stops, as the interpreter stops assigning a field
    /// of 0.
    fn through_link(&self, obj: String, ty: &Ty, f: &str) -> (String, Ty) {
        match ty {
            Ty::OptRecord(s) => (
                format!("(*crow_runtime::link::make_mut({}.as_mut().unwrap_or_else(|| crow_stop({}, \"cannot assign field '{}' on int\".to_string()))))", obj, self.line_now(), f),
                Ty::Record(s.clone()),
            ),
            _ => (obj, ty.clone()),
        }
    }

    /// The object a path's steps reach, written into: each list index found
    /// before the write (`out[m].status = …` read `out.len()` inside the
    /// element it was writing, which Rust's borrows refuse) — the index
    /// lines, the object's text and its type.
    fn path_prefix(&mut self, mut obj: String, mut ty: Ty, steps: &[PathStep]) -> (Vec<String>, String, Ty) {
        let mut found: Vec<String> = Vec::new();
        for step in steps {
            match step {
                PathStep::Field(f) => {
                    (obj, ty) = self.through_link(obj, &ty, f);
                    let next = match &ty {
                        Ty::Record(s) => self.structs.get(s).and_then(|d| d.fields.iter().find(|(n, _)| n == f).map(|(_, t)| as_inferred(t))).unwrap_or(Ty::Unknown),
                        Ty::Map(_, inner) => inner.as_ref().clone(),
                        _ => Ty::Unknown,
                    };
                    obj = if matches!(ty, Ty::Map(..)) {
                        format!("(*{}.get_mut(\"{}\").unwrap_or_else(|| crow_stop({}, crow_runtime::stops::no_key(\"{}\"))))", obj, f, self.line_now(), f)
                    } else {
                        format!("{}.{}", obj, Self::rust_field(f))
                    };
                    ty = next;
                }
                PathStep::Index(i) => {
                    let next = match &ty {
                        Ty::List(inner) | Ty::Map(_, inner) => inner.as_ref().clone(),
                        _ => Ty::Unknown,
                    };
                    obj = if let Ty::Map(key, _) = &ty {
                        let (lent, said) = self.key_lent(key, i);
                        format!("(*{}.get_mut({}).unwrap_or_else(|| crow_stop({}, crow_runtime::stops::no_key({}))))", obj, lent, self.line_now(), said)
                    } else {
                        let idx = self.expr(i);
                        let k = found.len();
                        found.push(format!("let _at{k}· = {at};", k = k, at = self.index_at(&idx, &format!("{}.len()", obj))));
                        format!("{}[_at{}·]", obj, k)
                    };
                    ty = next;
                }
            }
        }
        (found, obj, ty)
    }

    /// `xs[i] = push[xs[i], v]` (ir::Stmt::SetPath, `taken`): the place's
    /// value taken out of its slot — a list's item, a map's value, a
    /// record's field, by `std::mem::take` — handed to the row moved, the
    /// in-place path a local takes, and the answer written back into the
    /// slot: the list under the key grows where it lies. False where the
    /// place is of a shape this does not print, which then copies as
    /// before.
    fn emit_grown_in_place(&mut self, var: &str, path: &[PathStep], expr: &Expr) -> bool {
        let Expr::Call { target: Target::Row(row), args, ty: call_ty, propagates } = expr else { return false };
        let (Some(first), Some(last)) = (args.first(), path.last()) else { return false };
        let root_ty = self.local_ty(var).unwrap_or(Ty::Unknown).text();
        if matches!(root_ty, Ty::Result(_) | Ty::Unknown) {
            return false;
        }
        let first_ty = Self::inner(&self.tt(first));
        if !matches!(first_ty, Ty::List(_) | Ty::Map(..) | Ty::Str | Ty::Bytes | Ty::Tensor(..)) {
            return false;
        }
        let (found, obj, ty) = self.path_prefix(var.to_string(), root_ty, &path[..path.len() - 1]);
        // the slot: its key or position computed once, the take and the write
        let (head, take, write) = match (last, &ty) {
            (PathStep::Index(i), Ty::Map(key, _)) => {
                let idx = self.expr(i);
                let k = match key {
                    crate::ir::Key::Int => format!("({}) as i64", idx),
                    _ => format!("({}).to_string()", idx),
                };
                self.needs_crow_runtime = true;
                (
                    format!("let _k· = {};", k),
                    format!("let _slot· = {}.get_mut(&_k·).unwrap_or_else(|| crow_stop({}, crow_runtime::stops::no_key(&_k·))); let _tk· = std::mem::take(_slot·);", obj, self.line_now()),
                    "*_slot· = _nv·;".to_string(),
                )
            }
            (PathStep::Index(i), Ty::List(_)) => {
                let idx = self.expr(i);
                (
                    format!("let _i· = {}; let _idx· = {};", idx, self.index_at("_i·", &format!("{}.len()", obj))),
                    format!("let _tk· = std::mem::take(&mut {}[_idx·]);", obj),
                    format!("{}[_idx·] = _nv·;", obj),
                )
            }
            (PathStep::Field(f), Ty::Record(_)) => {
                let field = Self::rust_field(f);
                (String::new(), format!("let _tk· = std::mem::take(&mut {}.{});", obj, field), format!("{}.{} = _nv·;", obj, field))
            }
            (PathStep::Field(f), Ty::Map(..)) => {
                self.needs_crow_runtime = true;
                (
                    format!("let _k· = \"{}\".to_string();", f),
                    format!("let _slot· = {}.get_mut(&_k·).unwrap_or_else(|| crow_stop({}, crow_runtime::stops::no_key(&_k·))); let _tk· = std::mem::take(_slot·);", obj, self.line_now()),
                    "*_slot· = _nv·;".to_string(),
                )
            }
            _ => return false,
        };
        // the call, its first argument the taken value: a moved local, so
        // the row's taken path prints
        let mut rest: Vec<Expr> = vec![Expr::Move("_tk·".to_string(), first.ty())];
        rest.extend(args[1..].iter().cloned());
        let call = Expr::Call { target: Target::Row(row), args: rest, ty: call_ty.clone(), propagates: *propagates };
        self.scopes.push(Default::default());
        self.declare("_tk·", first_ty);
        let val = self.owned_expr(&call);
        self.scopes.pop();
        self.line_after(&found, &format!("{{ {} {} let _nv· = {}; {} }}", head, take, val, write));
        true
    }

    /// `c.verts = quad[c.verts, x, c.clip]`: a record's field handed to a
    /// function of the program's that takes it by value, and its answer
    /// written back to that field. The field is taken out of the record
    /// (`std::mem::take`), handed on moved and the answer written back,
    /// where reading it had copied the field at every call: Lory's canvas
    /// copied its whole list of vertices for each rectangle drawn, and a
    /// chart of 500 candles drew one frame a second (Kite, 2026-11-07). Any
    /// other argument that computes, or reads the field, is computed first,
    /// in its order, into a temporary, so nothing reads the field while it
    /// is out; reading a place acts on nothing, so the effects keep their
    /// order. False where the write is of another shape, which then copies
    /// as before.
    fn emit_field_through_call(&mut self, var: &str, path: &[PathStep], expr: &Expr) -> bool {
        let [PathStep::Field(f)] = path else { return false };
        let Expr::Call { target: Target::User(g), args, ty: call_ty, propagates } = expr else { return false };
        let of_var = |b: &Expr| matches!(b, Expr::Local(n, _) | Expr::Move(n, _) if n == var);
        let field_of = |a: &Expr| matches!(a, Expr::Field { base, name, .. } if name == f && of_var(base));
        // (the field itself, or its value where it may hold a failure: the
        // call is then the failure where the field holds one)
        let unwrapped = |a: &Expr| matches!(a, Expr::Convert { how: crate::ir::Convert::Unwrap, expr, .. } if field_of(expr));
        let is_place = |a: &Expr| field_of(a) || unwrapped(a);
        // (a call whose arguments cannot fail, but for the field itself
        // where it is a record that may hold a failure — `p.c` of Lory's
        // pass, the canvas: one that can is the call's value where it
        // fails, which this path does not print otherwise)
        if args.iter().any(|a| a.ty().is_result()) {
            return false;
        }
        if (self.facts_in_state && self.reactive_vars.contains_key(var))
            || self.static_handle_vars.contains(var)
            || self.plain_vecs.contains(var)
            || self.text_builders.contains_key(var)
            || self.ref_params.contains(var)
            || self.borrowed(var)
        {
            return false;
        }
        if !matches!(self.local_ty(var).unwrap_or(Ty::Unknown).text(), Ty::Record(_)) {
            return false;
        }
        let places: Vec<usize> = args.iter().enumerate().filter(|(_, a)| is_place(a)).map(|(i, _)| i).collect();
        let [k] = places[..] else { return false };
        // (a place whose value has an empty one to leave behind, of the
        // very type the call answers: written back as it is — a list, a
        // map, a text, bytes, a tensor; or a record, or a record that may
        // hold a failure, whose every field has a value to leave: Lory's
        // pass had copied its whole canvas, every vertex of the frame so
        // far, for each rectangle, word and outline a control drew, and a
        // headset's page with its keyboard up took 64 ms a frame on a
        // desk, 2026-11-16)
        // (the field as its record declares it: a field that may hold a
        // failure is read as its value, and written as what may fail)
        let declared = match self.local_ty(var).unwrap_or(Ty::Unknown).text() {
            Ty::Record(r) => self.part.structs.iter().find(|s| s.name == r).and_then(|s| s.fields.iter().find(|(n, _)| n == f)).map(|(_, t)| as_inferred(t)),
            _ => None,
        };
        let field_ty = match (&args[k], declared) {
            (Expr::Convert { expr, .. }, _) => self.tt(expr),
            (_, Some(t @ Ty::Result(_))) => t,
            _ => self.tt(&args[k]),
        };
        let answer_ty = self.tt(expr);
        let left = match &field_ty {
            Ty::List(_) | Ty::Map(..) | Ty::Str | Ty::Bytes | Ty::Tensor(..) => None,
            Ty::Record(r) if self.record_leaves_default(r, &mut BTreeSet::new()) => Some(field_ty.default_rust_value()),
            Ty::Result(inner) if matches!(inner.as_ref(), Ty::Record(r) if self.record_leaves_default(r, &mut BTreeSet::new())) => Some(field_ty.default_rust_value()),
            _ => return false,
        };
        if answer_ty != field_ty {
            return false;
        }
        // (the function keeps what it is given: one that only reads it
        // borrows it where it lies, and copies nothing)
        let Some(param) = self.fns.get(g).and_then(|callee| callee.params.get(k)).map(|(p, _)| p.clone()) else { return false };
        if self.by_ref_params.get(g).is_some_and(|lent| lent.contains(&param)) {
            return false;
        }
        // whether an argument reads the variable other than through another
        // of its fields
        let reads_var = |e: &Expr| {
            let (mut all, mut others) = (0, 0);
            crate::ir::visit_expr(e, &mut |x| match x {
                Expr::Local(n, _) | Expr::Move(n, _) if n == var => all += 1,
                Expr::Field { base, name, .. } if name != f && of_var(base) => others += 1,
                _ => {}
            });
            all > others
        };
        let mut head = String::new();
        let mut given = Vec::new();
        self.scopes.push(Default::default());
        for (i, a) in args.iter().enumerate() {
            if i == k {
                let taken = Expr::Move("_tk·".to_string(), field_ty.clone());
                given.push(match a {
                    Expr::Convert { how, ty, .. } => Expr::Convert { how: how.clone(), expr: Box::new(taken), ty: ty.clone() },
                    _ => Expr::Move("_tk·".to_string(), a.ty()),
                });
            } else if crate::ir::quiet(a) && !reads_var(a) {
                given.push(a.clone());
            } else {
                let t = format!("_ta{}·", i);
                let text = self.owned_expr(a);
                head.push_str(&format!("let {} = {}; ", t, text));
                let at = self.tt(a);
                self.declare(&t, at);
                given.push(Expr::Move(t, a.ty()));
            }
        }
        self.declare("_tk·", field_ty);
        let call = Expr::Call { target: Target::User(g.clone()), args: given, ty: call_ty.clone(), propagates: *propagates };
        let val = self.owned_expr(&call);
        self.scopes.pop();
        let field = Self::rust_field(f);
        let take = match left {
            Some(empty) => format!("std::mem::replace(&mut {}.{}, {})", var, field, empty),
            None => format!("std::mem::take(&mut {}.{})", var, field),
        };
        self.line(&format!("{{ {}let _tk· = {}; {}.{} = {}; }}", head, take, var, field, val));
        true
    }

    /// Whether a record's every field has a value to leave behind where the
    /// record is taken out of its place for a moment (`crow_default`): none
    /// is a function, nor a record with one.
    fn record_leaves_default(&self, name: &str, seen: &mut BTreeSet<String>) -> bool {
        if !seen.insert(name.to_string()) {
            return true;
        }
        let Some(s) = self.part.structs.iter().find(|s| s.name == name) else { return false };
        let fields: Vec<Ty> = s.fields.iter().map(|(_, t)| t.clone()).collect();
        fields.iter().all(|t| self.leaves_default(t, seen))
    }

    fn leaves_default(&self, t: &Ty, seen: &mut BTreeSet<String>) -> bool {
        match t {
            Ty::Record(r) => self.record_leaves_default(r, seen),
            Ty::Result(inner) | Ty::List(inner) => self.leaves_default(inner, seen),
            Ty::Map(_, v) => self.leaves_default(v, seen),
            other => !other.default_rust_value().contains("panic!"),
        }
    }

    fn emit_return(&mut self, e: &Expr) {
        if let Some(lines) = self.reactive_epilogue.clone().filter(|_| self.returns_unit) {
            let text = self.expr(e);
            self.line(&format!("let _ = {};", text));
            for l in &lines {
                self.line(l);
            }
            self.line("return;");
            return;
        }
        // (a call after which the program does not go on — `halt[…]` as a
        // body's last line — is made, and nothing is answered: the
        // function's type is never reached)
        if crate::ir::ends_program(e) && !self.returns_unit {
            let text = self.expr(e);
            self.line(&format!("{};", text));
            self.line("unreachable!(\"the program ended\");");
            return;
        }
        let mut text = self.owned_expr(e);
        let mut ety = self.tt(e);
        // (a traced copy's answer of a list or a record that carries a
        // derivative, in its traced form: emit_rs/traced.rs)
        if self.emitting_traced
            && self.traced_answers.contains(&self.cur_fn)
            && !self.carries(e)
            && let Some(ret) = self.cur_ret.clone()
        {
            text = self.traced_form(&text, &ret);
        }
        // (a view's node returned by a function that answers markup is its
        // HTML, as one held where markup is held: `return cell[s]` of a
        // view had handed the node where text was answered, and the
        // program did not build; Rosetta Code, CSV to HTML translation)
        if !self.in_view() && self.makes_node(e) && self.cur_ret.as_ref().is_some_and(|t| matches!(t.payload(), Ty::Markup | Ty::Str)) {
            text = format!("({}).to_html()", text);
            ety = Ty::Markup;
        }
        // a record returned where the function answers a record or none (a
        // tree's child, 0 where there is none): wrapped, as a constructor
        // wraps it into such a field; 0 is none
        let wrapped = |target: &Ty, text: String, ety: &Ty| -> String {
            if matches!(target, Ty::OptRecord(_)) {
                if matches!(Emitter::raw(e), Expr::Const(Const::Int(0), _)) {
                    return "None".to_string();
                }
                if matches!(ety, Ty::Record(_)) {
                    return format!("Some(crow_runtime::link::new({}))", text);
                }
            }
            text
        };
        if self.returns_unit {
            self.line(&format!("let _ = {};", text));
            self.line("return;");
        } else if let Some(target @ Ty::OptRecord(_)) = self.cur_ret.clone() {
            let text = wrapped(&target, text, &ety);
            self.hand_back(&text);
        } else if let Some(Ty::Result(inner)) = self.cur_ret.clone() {
            let text = wrapped(&inner, text, &ety);
            let ety = if matches!(inner.as_ref(), Ty::OptRecord(_)) && matches!(ety, Ty::Record(_)) { inner.as_ref().clone() } else { ety };
            if !matches!(ety, Ty::Result(_)) {
                // a function answering a value JSON can hold (a frame's cell
                // in one branch, an error in another) given text or a
                // number: held as JSON, as the interpreter holds a cell
                let text = if matches!(inner.as_ref(), Ty::Json) && matches!(ety, Ty::Str | Ty::Markup | Ty::Int | Ty::Float | Ty::Bool) {
                    self.needs_serde_json = true;
                    format!("serde_json::json!(({}))", text)
                } else {
                    text
                };
                let text = self.payload_form(&text, &inner);
                self.hand_back(&format!("CrowResult {{ ok: true, value: {}, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}", text));
            } else if let Ty::Result(got) = &ety {
                let known = |t: &Ty| !matches!(t, Ty::Unknown);
                // (two types the program holds as one Rust type — frames of
                // other columns, tensors whose shapes are known differently
                // — pass as they are, the value with them: only a failure
                // can pass between two Rust types, so the form below hands
                // on the failure and a placeholder. A matrix returned on one
                // path and a tensor of no stated rank on another had been
                // told apart here, and the function answered an empty
                // tensor in the value's place, compiled: parity 539)
                let one_type = self.held_type(got) == self.held_type(&inner);
                if known(got) && known(&inner) && got.as_ref() != inner.as_ref() && !one_type {
                    let default = self.payload_default(&inner);
                    self.hand_back(&format!(
                        "{{ let _r· = {}; CrowResult {{ ok: _r·.ok, value: {}, reason: _r·.reason.clone(), kind: _r·.kind.clone(), trace: _r·.trace.clone(), captured: 0.0 }} }}",
                        text, default
                    ));
                } else {
                    let text = self.result_form(&text, &inner);
                    self.hand_back(&text);
                }
            }
        } else if self.view_mark {
            self.line(&format!("return state.view_end(__view, {}, state.tables_drawn());", text));
        } else {
            self.hand_back(&text);
        }
    }

    /// What a loop walks, and each item's type: a tensor's rows or its
    /// numbers (ints where it holds ints), a parsed JSON value's items (the
    /// runtime's, walked as the interpreter walks the value it parsed to),
    /// a list itself.
    pub(crate) fn loop_items(&mut self, iter_str: String, it: &Ty, iter: &Expr) -> (String, Ty) {
        if let Ty::Column(cell) = iter.ty().payload().clone() {
            return self.column_items(&iter_str, &cell);
        }
        match it {
            // rows or numbers as the type decided, through the runtime's one
            // walk (crow_runtime::core): a value of another rank stops
            Ty::Tensor(inner, dims) => {
                let elem = crate::type_infer::TypeContext::tensor_item(inner, dims);
                self.needs_crow_runtime = true;
                let line = self.line_now();
                let walked = if matches!(elem, Ty::Tensor(..)) {
                    format!("crow_runtime::core::walk_rows(&({})).unwrap_or_else(|e| crow_stop({}, e))", iter_str, line)
                } else if matches!(elem, Ty::Int) {
                    format!("crow_runtime::core::walk_numbers(&({})).unwrap_or_else(|e| crow_stop({}, e)).iter().map(|&v| v as i64).collect::<Vec<i64>>()", iter_str, line)
                } else {
                    format!("crow_runtime::core::walk_numbers(&({})).unwrap_or_else(|e| crow_stop({}, e))", iter_str, line)
                };
                (walked, elem)
            }
            Ty::Json => {
                self.needs_crow_runtime = true;
                self.needs_serde_json = true;
                (format!("crow_runtime::json::items(&({})).unwrap_or_else(|e| crow_stop({}, e))", iter_str, self.line_now()), Ty::Json)
            }
            Ty::List(inner) => (iter_str, inner.as_ref().clone()),
            _ => (iter_str, Ty::Unknown),
        }
    }

    /// A frame's column walked cell by cell, as the interpreter walks it:
    /// each cell as its column's type holds it, and where the column can
    /// have missing cells, each a result — a missing one an error of reason
    /// `missing`, as an index reads it. (A loop over a column did not build
    /// compiled.) The column is borrowed: a parameter walked and read again
    /// after had been moved by the walk (parity 321).
    fn column_items(&mut self, iter_str: &str, cell: &Ty) -> (String, Ty) {
        let cell_ty = as_inferred(cell);
        let getter = Self::cell_getter(&Self::inner(&cell_ty));
        let walked = if matches!(cell_ty, Ty::Result(_)) {
            format!("{{ let _c· = &({}); (0.._c·.len()).map(|_i·| {{ let _ok· = _c·.valid[_i·]; let _why· = if _ok· {{ String::new() }} else {{ \"missing\".to_string() }}; CrowResult {{ ok: _ok·, value: _c·.{}(_i·), reason: _why·.clone(), kind: _why·, trace: vec![], captured: 0.0 }} }}).collect::<Vec<_>>() }}", iter_str, getter)
        } else {
            format!("{{ let _c· = &({}); (0.._c·.len()).map(|_i·| _c·.{}(_i·)).collect::<Vec<_>>() }}", iter_str, getter)
        };
        (walked, cell_ty)
    }

    fn emit_for(&mut self, var: &str, iter: &Expr, body: &[Stmt], parallel: bool) {
        // (a body that writes the loop's variable writes its own copy of
        // the round's item, bound anew each round as the spec's Scope has
        // it: `for i in range[3]` / `i = i * 10` had not built, E0384 —
        // Rosetta Code, Euclid–Mullin sequence)
        let written = Self::mutated_in(body).contains(var);
        let rebound = |e: &mut Self, copy: bool| {
            if written {
                e.line(&format!("let mut {} = {}{};", var, var, if copy { "" } else { ".clone()" }));
            }
        };
        // `for i in range[n]` and `range[a, b]`: a counted loop, no list
        // built — the compiled fannkuch spent two thirds of its time building
        // one per permutation (a stepped range keeps its list)
        if let Expr::Call { target: crate::ir::Target::Row(row), args, ty, .. } = iter
            && matches!(row.id, "core.range_to" | "core.range_from")
            && !ty.is_result()
        {
            let (lo, hi) = match args.as_slice() {
                [n] => ("0_i64".to_string(), format!("({}) as i64", self.expr(n))),
                [a, b] => (format!("({}) as i64", self.expr(a)), format!("({}) as i64", self.expr(b))),
                _ => unreachable!("a range row takes one or two bounds"),
            };
            let use_par = parallel && !self.emitting_traced;
            self.push_scope();
            if use_par {
                self.needs_rayon = true;
                self.needs_crow_runtime = true;
                self.line(&format!("crow_runtime::cores::run(|| ({}..{}).into_par_iter().for_each(|{}| {{", lo, hi, var));
                self.indent += 1;
                self.declare(var, Ty::Int);
                rebound(self, true);
                self.closure_depth += 1;
                self.emit_block(body);
                self.closure_depth -= 1;
                self.indent -= 1;
                self.line("}));");
            } else {
                self.line(&format!("for {} in {}..{} {{", var, lo, hi));
                self.indent += 1;
                self.declare(var, Ty::Int);
                rebound(self, true);
                self.emit_block(body);
                self.indent -= 1;
                self.line("}");
            }
            self.pop_scope();
            return;
        }
        let iter_str = self.expr(iter);
        let iter_ty = self.tt(iter);
        let (actual, elem) = self.loop_items(iter_str, &iter_ty, iter);
        // (a body that assigns what the loop walks walks the value as the
        // loop began, as the interpreter does: lent to the loop, the list
        // could not be assigned in it, E0506 — `for w in ws` / `ws =
        // grow[ws, w]`; Rosetta Code, Universal lambda machine)
        let mut root = iter;
        while let Expr::Field { base, .. } | Expr::Index { base, .. } | Expr::Convert { expr: base, .. } = root {
            root = base;
        }
        let actual = match root {
            Expr::Local(v, _) if Self::mutated_in(body).contains(v) => format!("({}).clone()", actual),
            _ => actual,
        };
        // (a traced copy's number or tensor is a traced value, which is no
        // Copy: the item is the body's own clone — `for &p in parts` of a
        // collecting loop's traced numbers did not build)
        let traced_item = self.emitting_traced && (matches!(elem, Ty::Float | Ty::Tensor(..)) || (self.carries(iter) && self.held_traced(&elem)));
        let is_copy = Self::is_copy_type(&elem) && !traced_item;
        // in parallel as the lowering decided, on the cores `cpu[…]` allows
        // where the loop starts (a traced copy runs its loops in order: one
        // tape records the run)
        let use_par = parallel && !self.emitting_traced;
        // an item of text, or a parsed value, is the loop's own, as the body
        // reads it (a borrowed one compared with a cell's text did not build)
        let text = matches!(elem, Ty::Str | Ty::Markup | Ty::Json) || traced_item;
        self.push_scope();
        if use_par {
            self.needs_rayon = true;
            let param = if is_copy { format!("|&{}|", var) } else { format!("|{}|", var) };
            let each = if text { ".cloned()" } else { "" };
            self.needs_crow_runtime = true;
            self.line(&format!("crow_runtime::cores::run(|| {}.par_iter(){}.for_each({} {{", actual, each, param));
            self.indent += 1;
            if is_copy || text || written {
                rebound(self, is_copy || text);
                self.declare(var, elem);
            } else {
                self.declare_borrowed(var, elem);
            }
            self.closure_depth += 1;
            self.emit_block(body);
            self.closure_depth -= 1;
            self.indent -= 1;
            self.line("}));");
        } else {
            let param = if is_copy { format!("&{}", var) } else { var.to_string() };
            let each = if text { ".cloned()" } else { "" };
            self.line(&format!("for {} in {}.iter(){} {{", param, before_brace(actual), each));
            self.indent += 1;
            if is_copy || text || written {
                rebound(self, is_copy || text);
                self.declare(var, elem);
            } else {
                self.declare_borrowed(var, elem);
            }
            self.emit_block(body);
            self.indent -= 1;
            self.line("}");
        }
        self.pop_scope();
    }
}

/// A printed value that stands before a block (`if … {`, `while … {`, `for
/// x in … {`): where it holds a brace of its own it goes in parentheses,
/// since Rust ends the value at a record written down and takes the
/// record's fields for the block. (`if d eq Day[2002, 7, 3]` had not built:
/// Finch's market package; parity 636.)
fn before_brace(text: String) -> String {
    if text.contains('{') { format!("({})", text) } else { text }
}

/// A plain value as a value that can fail and did not: what a place
/// whose values can fail holds of it.
fn ok_of(val: &str) -> String {
    format!("CrowResult {{ ok: true, value: ({}), reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}", val)
}

/// A tuple of `items` that prints with `Debug`, for a view's key: Rust
/// prints a tuple of at most twelve, so a longer one is nested in tuples of
/// twelve (`((a, …, l), (m, …))`). One of twelve or fewer is written as it
/// always was (`(a, b,)`).
fn debug_tuple(items: &[String]) -> String {
    if items.len() <= 12 {
        return format!("({})", items.iter().map(|i| format!("{},", i)).collect::<Vec<_>>().join(" "));
    }
    let groups: Vec<String> = items.chunks(12).map(debug_tuple).collect();
    debug_tuple(&groups)
}
