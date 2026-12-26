//! Builtins and module functions: each prints as the runtime call (or the
//! Rust) the generated programs have always used.

use super::program::fn_named;
use super::*;

/// The moment a reader stamps its answer with.
const STAMP: &str = "std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)";

/// What a statement is handed: its parameters' texts, the names they are
/// held by where one of them can fail, and the names of those that can.
#[derive(Default)]
struct DbParams {
    texts: String,
    bound: String,
    fallible: Vec<String>,
}

impl Emitter {
    fn lit_str(e: &Expr) -> Option<&str> {
        match Emitter::raw(e) {
            Expr::Const(Const::Str(s), _) => Some(s),
            _ => None,
        }
    }

    fn is_empty_list(e: &Expr) -> bool {
        matches!(Emitter::raw(e), Expr::ListLit(items, _) if items.is_empty())
    }

    fn pred_takes_ref(&self, pred: &Expr) -> bool {
        if let Some(f) = fn_named(pred) {
            if let Some(sig) = self.fns.get(f) {
                if let Some((p, _)) = sig.params.first() {
                    return self.by_ref_params.get(f).map_or(false, |s| s.contains(p));
                }
            }
        }
        false
    }

    /// The cast an item takes to reach a predicate's parameter: an int list's
    /// item into a float parameter, a tensor's number (a float) into an int
    /// one — as the interpreter hands a function value its argument, an int
    /// to a float parameter a float (compiled, `any[[1.5], big]` beside
    /// `any[[1], big]` did not build).
    fn pred_cast(&self, pred: &Expr, items: &Ty) -> &'static str {
        let param = fn_named(pred).and_then(|f| self.fns.get(f)).and_then(|sig| sig.params.first()).map(|(_, t)| t.clone());
        match (items, param) {
            (Ty::Tensor(..), Some(Ty::Int)) => " as i64",
            (Ty::Tensor(..), Some(Ty::Float)) => "",
            (Ty::Tensor(inner, _), _) if matches!(inner.as_ref(), Ty::Int) => " as i64",
            (Ty::List(inner), Some(Ty::Float)) if matches!(inner.as_ref(), Ty::Int) => " as f64",
            _ => "",
        }
    }

    /// The item a predicate handed to `any`, `all` or `find` is given, from
    /// the walked value's item `x`: a predicate taking a growing int (a list
    /// of growing ints is walked with it elsewhere) is given a vector's
    /// number, or a 64-bit int, as one; any other takes `x` with its cast.
    fn pred_item(&self, pred: &Expr, items: &Ty, x: &str) -> Option<String> {
        let big = fn_named(pred).and_then(|f| self.fns.get(f)).and_then(|sig| sig.params.first()).is_some_and(|(_, t)| matches!(t, Ty::Big));
        match items {
            Ty::Tensor(..) if big => Some(format!("crow_runtime::int::Int::from({} as i64)", x)),
            Ty::List(inner) if big && matches!(inner.as_ref(), Ty::Int) => Some(format!("crow_runtime::int::Int::from({})", x)),
            _ => None,
        }
    }


    /// SQL parameters: each element of a literal list binds as its own
    /// value; a fallible element reports itself before the statement runs.
    /// (Each element is read where it lies, so one the call bound before
    /// its checks is read by that name: a copy is not found among them.)
    /// Where one can fail, each is computed once, from the left, and held
    /// by the names in `bound`, which the checks and the statement read: a
    /// parameter that calls a function had called it once for its check,
    /// once more for its value and again for each piece of its failure.
    fn db_params(&mut self, params: &[Expr]) -> DbParams {
        let mut given = DbParams::default();
        let mut texts = Vec::new();
        let elems: Vec<&Expr> = params
            .iter()
            .flat_map(|p| match Emitter::raw(p) {
                Expr::ListLit(items, _) => items.iter().map(Emitter::raw).collect::<Vec<_>>(),
                other => vec![other],
            })
            .collect();
        let list_of_failing = |t: &Ty| matches!(t, Ty::List(item) if item.is_result());
        let fails = elems.iter().any(|e| {
            let t = self.tt(e);
            matches!(t, Ty::Result(_)) || list_of_failing(&t)
        });
        for (i, e) in elems.into_iter().enumerate() {
            if Self::is_empty_list(e) {
                texts.push("serde_json::Value::Array(vec![])".to_string());
                continue;
            }
            let mut s = self.expr(e);
            let t = self.tt(e);
            let (f, inner) = match t {
                Ty::Result(i) => (true, *i),
                o => (false, o),
            };
            if fails {
                given.bound.push_str(&format!("let _param{}· = &({}); ", i, s));
                s = format!("_param{}·", i);
            }
            let value = if f { format!("({}).value", s) } else { format!("({})", s) };
            // a list parameter whose items can fail (`IN ?` given `[[1.5,
            // px]]`): each item's payload bound, the first that failed the
            // statement's answer (it had not built: a value that can fail is
            // no JSON)
            let items_fail = match &inner {
                Ty::List(item) if item.is_result() => Some(item.payload().clone()),
                _ => None,
            };
            texts.push(if matches!(inner, Ty::Tensor(..)) {
                format!("serde_json::json!({}.to_vec().iter().map(|&_f·| if _f·.is_finite() && _f· == (_f· as i64) as f64 {{ serde_json::json!(_f· as i64) }} else {{ serde_json::json!(_f·) }}).collect::<Vec<_>>())", value)
            } else if items_fail.is_some() {
                format!("serde_json::Value::Array({}.iter().map(|_x·| serde_json::json!(_x·.value)).collect())", value)
            } else {
                format!("serde_json::json!({})", value)
            });
            if f {
                given.fallible.push(s.clone());
            }
            if let Some(item) = items_fail {
                given.bound.push_str(&format!(
                    "let _items{}· = ({}).iter().find(|_x·| !_x·.ok).cloned().unwrap_or_else(|| CrowResult {{ ok: true, value: {}, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}); ",
                    i,
                    value,
                    item.default_rust_value()
                ));
                given.fallible.push(format!("_items{}·", i));
            }
        }
        given.texts = texts.join(", ");
        given
    }

    /// A statement given a parameter that failed answers the failure, as
    /// any call does; in a handler, one held to its commit (a write) stops
    /// the handler instead (spec, A handler is a transaction) — a read had
    /// stopped it too, where the interpreter answered the failure.
    fn db_guard(&self, fallible: &[String], err_value: &str, body: String, held: bool) -> String {
        let stop_as = (held && self.reactive_epilogue.is_some()).then(|| self.shown_fn_name());
        let mut out = body;
        for f in fallible.iter().rev() {
            out = match &stop_as {
                Some(who) => format!("{{ if !({f}).ok {{ state.stop(format!(\"{who} stopped: {{}}\", ({f}).reason)); {leave} }} else {out} }}", f = f, who = who, leave = self.leave(), out = out),
                None => format!(
                    "{{ if !({f}).ok {{ CrowResult {{ ok: false, value: {ev}, reason: ({f}).reason.clone(), kind: ({f}).kind.clone(), trace: ({f}).trace.clone(), captured: 0.0 }} }} else {out} }}",
                    f = f,
                    ev = err_value,
                    out = out
                ),
            };
        }
        out
    }

    fn db_query(&mut self, name: &str, conn: &str, sql: &str, params: &[Expr]) -> String {
        self.needs_serde_json = true;
        let given = self.db_params(params);
        // (a list the program holds is the parameters, as one written in
        // the call is: it had been bound as a single one)
        let bound = match params {
            [list] if !matches!(Emitter::raw(list), Expr::ListLit(..)) => format!("match {} {{ serde_json::Value::Array(_v·) => _v·, _v· => vec![_v·] }}", given.texts),
            _ => format!("[{}]", given.texts),
        };
        // (the connection and the statement are computed before what is
        // handed with them)
        let (opened, conn, sql) = if given.bound.is_empty() {
            (String::new(), conn.to_string(), sql.to_string())
        } else {
            (format!("let _conn· = &({}); let _sql· = &({}); {}", conn, sql, given.bound), "_conn·".to_string(), "_sql·".to_string())
        };
        let body = format!(
            "{{ match {}.query(&{}, &{}) {{ Ok(_f·) => CrowResult {{ ok: true, value: _f·, reason: String::new(), kind: String::new(), trace: vec![], captured: {} }}, Err(_e·) => CrowResult {{ ok: false, value: crow_runtime::frame::CrowFrame::new(vec![], vec![], vec![]), reason: _e·, kind: \"db\".to_string(), trace: vec![], captured: 0.0 }} }} }}",
            conn, sql, bound, STAMP
        );
        let run = self.db_guard(&given.fallible, "crow_runtime::frame::CrowFrame::new(vec![], vec![], vec![])", body, crate::table::held(name));
        if opened.is_empty() { run } else { format!("{{ {}{} }}", opened, run) }
    }

    /// `connect[url]`, with a pool, and with the statements the lowering
    /// found declaring tables on the connection (spec, db, The schema a
    /// program declares): one call in both modes, which checks the database
    /// holds them, and a connection that fails stops the program with its
    /// reason, as the interpreter stops.
    fn db_connect(&mut self, args: &[Expr], a: &[String]) -> String {
        let pool = match a.get(1) {
            Some(n) => format!("Some({} as usize)", n),
            None => "None".to_string(),
        };
        let declared: Vec<String> = match args.get(2) {
            Some(Expr::ListLit(items, _)) => items.iter().filter_map(|i| if let Expr::Const(Const::Str(s), _) = i { Some(format!("{:?}", s)) } else { None }).collect(),
            _ => Vec::new(),
        };
        format!(
            "crow_db::schema::connect(&{}, {}, &[{}]).unwrap_or_else(|e| crow_runtime::stops::halt({}, &e))",
            a.first().cloned().unwrap_or_default(),
            pool,
            declared.join(", "),
            self.line_now()
        )
    }

    /// `insert[conn, table, frame]`: the count of rows written, or the
    /// database's refusal as an error value of kind 'db', as the
    /// interpreter answers (it had been unwrapped: a constraint the rows
    /// broke panicked the program).
    fn db_insert(&self, conn: &str, table: &str, frame: &str) -> String {
        format!(
            "{{ match {}.insert(&{}, &{}) {{ Ok(_n·) => CrowResult {{ ok: true, value: _n·, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}, Err(_e·) => CrowResult {{ ok: false, value: 0_i64, reason: _e·, kind: \"db\".to_string(), trace: vec![], captured: 0.0 }} }} }}",
            conn, table, frame
        )
    }

    /// `describe[conn, sql]`: the columns a statement answers, as a frame
    /// of name and kind; what the compiler asks at build time, asked by
    /// the program as it runs.
    fn db_describe(&mut self, conn: &str, sql: &str) -> String {
        format!(
            "{{ match {}.describe(&{}) {{ Ok(_c·) => CrowResult {{ ok: true, value: crow_db::driven::describe_frame(&_c·), reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}, Err(_e·) => CrowResult {{ ok: false, value: crow_runtime::frame::CrowFrame::new(vec![], vec![], vec![]), reason: _e·, kind: \"db\".to_string(), trace: vec![], captured: 0.0 }} }} }}",
            conn, sql
        )
    }

    /// `transact[conn, f]`: `f`'s value, committed — or the error that
    /// rolled the transaction back: `f`'s own when it failed, the server's
    /// when the commit was refused (crow_db::DbHandle::transact; the
    /// interpreter's transact answers the same).
    fn db_transact(&mut self, conn: &str, f: &str) -> String {
        let ret = self.fns.get(f).map(|x| x.ret.clone()).unwrap_or(Ty::Unknown);
        let fallible = matches!(ret, Ty::Result(_));
        let default = Self::inner(&as_inferred(&ret)).default_rust_value();
        let failed = format!("CrowResult {{ ok: false, value: {}, reason: __e, kind: \"db\".to_string(), trace: vec![], captured: 0.0 }}", default);
        let (judged, kept, refused) = if fallible {
            ("let __failed = !__v.ok; let __why = __v.reason.clone();", "__v", "if !__v.ok { __v } else { CrowResult { ok: false, value: __v.value, reason: format!(\"transaction rolled back: {}\", __e), kind: \"db\".to_string(), trace: vec![], captured: 0.0 } }")
        } else {
            ("let __failed = false; let __why = String::new();", "CrowResult { ok: true, value: __v, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }", "CrowResult { ok: false, value: __v, reason: format!(\"transaction rolled back: {}\", __e), kind: \"db\".to_string(), trace: vec![], captured: 0.0 }")
        };
        format!(
            "{{ let __kept = std::cell::RefCell::new(None); let __done = {conn}.transact(&|_tx·| {{ let __v = {f}(_tx·); {judged} *__kept.borrow_mut() = Some(__v); if __failed {{ Err(__why) }} else {{ Ok(()) }} }}); match (__done, __kept.into_inner()) {{ (Ok(()), Some(__v)) => {kept}, (Err(__e), Some(__v)) => {refused}, (Err(__e), None) => {{ let __e = format!(\"transaction rolled back: {{}}\", __e); {failed} }}, (Ok(()), None) => {{ let __e = \"transaction rolled back: the function never ran\".to_string(); {failed} }} }} }}"
        )
    }

    /// A module function by the registry: `math.zeros`, `frame.load`.
    /// An argument a collection keeps (a pushed value, a map's key or
    /// value): a variable read is cloned, so the variable stays usable and a
    /// loop's borrowed variable becomes a value of its own.
    pub(crate) fn kept(arg: &Expr, printed: &str) -> String {
        if Emitter::place_read(arg) {
            format!("({}).clone()", printed)
        } else {
            printed.to_string()
        }
    }

    fn registry_call(&mut self, name: &str, args: &[Expr], arg_strs: &[String]) -> String {
        let mut arg_types: Vec<Ty> = args.iter().map(|x| self.tt(x)).collect();
        let mut strs = arg_strs.to_vec();
        // a view's tree handed to a module function is its markup
        for (i, a) in args.iter().enumerate() {
            if let Expr::Call { target: Target::User(v), .. } = a {
                if self.views.contains(v) {
                    strs[i] = format!("({}).to_html()", strs[i]);
                    arg_types[i] = Ty::Str;
                }
            }
        }
        // (a frame's column handed where numbers are taken arrives converted
        // by the lowering, the same way in both modes; handed to `with` it
        // is the column, its missing cells kept)
        self.needs_crow_runtime = true;
        let emitted = match &self.pinned_module {
            Some(m) => self.registry.emit_rust_in(m, name, &strs, &arg_types),
            None => self.registry.emit_rust(name, &strs, &arg_types),
        };
        // a module stops on the line its call is on (modules::STOP_LINE)
        emitted.map(|code| code.replace(crate::modules::STOP_LINE, &self.line_now())).unwrap_or_else(|e| format!("compile_error!({:?})", e))
    }

    pub(crate) fn module_call(&mut self, m: &str, f: &str, args: &[Expr], arg_strs: &[String], whole: &Expr) -> String {
        if m == "db" && self.needs_crow_db {
            match f {
                "connect" => return self.db_connect(args, arg_strs),
                "query" | "__query_write" if arg_strs.len() >= 2 => return self.db_query(f, &arg_strs[0], &arg_strs[1], &args[2..]),
                "describe" if arg_strs.len() == 2 => return self.db_describe(&arg_strs[0], &arg_strs[1]),
                "insert" if arg_strs.len() == 3 => return self.db_insert(&arg_strs[0], &arg_strs[1], &arg_strs[2]),
                "transact" if arg_strs.len() == 2 => return self.db_transact(&arg_strs[0], &arg_strs[1]),
                _ => {}
            }
        }
        if m == "web" && self.needs_crow_web {
            match f {
                "new" => return "CrowApp::new()".to_string(),
                _ => {}
            }
        }
        // ui.input[type = 'text', input = handler]: the element, written
        // through its module
        if m == "ui" && f == "input" && self.needs_ui {
            let pairs: Vec<(String, Expr)> = match args.first().map(Emitter::raw) {
                Some(Expr::MapLit(pairs, _)) => pairs.clone(),
                _ => Vec::new(),
            };
            return self.tree(f, &pairs, &[], &[]);
        }
        if self.registry.is_loaded(m) && self.registry.has_function(f) {
            let saved = self.pinned_module.replace(m.to_string());
            let out = self.registry_call(f, args, arg_strs);
            self.pinned_module = saved;
            return out;
        }
        // a bare builtin reached through its module's name
        match self.builtin(f, args, arg_strs, whole) {
            Some(s) => s,
            None => format!("{}_{}({})", m.replace('.', "_"), f, arg_strs.join(", ")),
        }
    }

    // ── the builtins ────────────────────────────────────────────────

    pub(crate) fn builtin(&mut self, name: &str, args: &[Expr], a: &[String], whole: &Expr) -> Option<String> {
        let n = a.len();
        let ty0 = args.first().map(|x| self.tt(x)).unwrap_or(Ty::Unknown);
        let in0 = Self::inner(&ty0);
        match name {
            "grad" if n == 1 => {
                if let Some(fname) = fn_named(&args[0]) {
                    if let Some(sig) = self.fns.get(fname).cloned() {
                        let ps: Vec<String> = sig.params.iter().map(|(p, _)| p.clone()).collect();
                        // over tensors: the function's traced copy run on
                        // leaves, its number differentiated backwards
                        if self.traced_functions.contains(fname) {
                            self.needs_crow_runtime = true;
                            // the leaves are the tensor parameters; one of
                            // another kind beside them is a constant of the
                            // run, handed to the traced copy as it is (a
                            // number as a traced constant), as the
                            // interpreter hands it
                            let tensor = |t: &Ty| matches!(as_inferred(t), Ty::Tensor(..));
                            let cps: Vec<String> = sig
                                .params
                                .iter()
                                .map(|(p, t)| if tensor(t) { format!("{}: crow_runtime::tensor::CrowTensor", p) } else { format!("{}: {}", p, as_inferred(t).to_rust_type()) })
                                .collect();
                            let leaves: Vec<String> = sig.params.iter().filter(|(_, t)| tensor(t)).map(|(p, _)| p.clone()).collect();
                            let mut k = 0;
                            let passed: Vec<String> = sig
                                .params
                                .iter()
                                .map(|(p, t)| {
                                    if tensor(t) {
                                        k += 1;
                                        format!("_l·[{}].clone()", k - 1)
                                    } else if matches!(as_inferred(t), Ty::Float) {
                                        format!("crow_runtime::autograd::Traced::number({})", p)
                                    } else {
                                        p.clone()
                                    }
                                })
                                .collect();
                            let (ret, pick) = if leaves.len() == 1 { ("crow_runtime::tensor::CrowTensor", "[0].clone()") } else { ("Vec<crow_runtime::tensor::CrowTensor>", "") };
                            let call = format!("{}({})", crate::ir::traced_name(&Self::rust_fn_name(fname)), passed.join(", "));
                            // (a function that can fail answers its failure,
                            // which stops the program in the interpreter's
                            // words: parity 519)
                            let answered = if matches!(as_inferred(&sig.ret), Ty::Result(_)) {
                                format!("{{ let _r· = {}; if _r·.ok {{ Ok(_r·.value) }} else {{ Err(format!(\"grad[{}][]: the function answered an error — {{}}\", _r·.reason)) }} }}", call, fname)
                            } else {
                                format!("Ok({})", call)
                            };
                            return Some(format!(
                                "|{}| -> {} {{ crow_runtime::autograd::gradient(&[{}], |_l·| {}).unwrap_or_else(|e| crow_stop({}, e)){} }}",
                                cps.join(", "), ret, leaves.join(", "), answered, self.line_now(), pick
                            ));
                        }
                        let dual = crate::ir::dual_name(&Self::rust_fn_name(fname));
                        if ps.len() == 1 {
                            return Some(format!("|{p}: f64| -> f64 {{ {df}(CrowDual::new({p}, 1.0)).dual }}", p = ps[0], df = dual));
                        }
                        let cps: Vec<String> = ps.iter().map(|p| format!("{}: f64", p)).collect();
                        let mut parts = Vec::new();
                        for i in 0..ps.len() {
                            let cargs: Vec<String> = (0..ps.len()).map(|j| format!("CrowDual::new({}, {})", ps[j], if j == i { "1.0" } else { "0.0" })).collect();
                            parts.push(format!("{}({}).dual", dual, cargs.join(", ")));
                        }
                        return Some(format!("|{}| -> Vec<f64> {{ vec![{}] }}", cps.join(", "), parts.join(", ")));
                    }
                }
            }
            _ => {}
        }

        // module functions: the module a bare name reaches is the one the
        // arguments' kinds pick, by the one rule inference and the lowering
        // decide by (table::module_of_bare); none is the core's form below.
        // A select in a page is the widget, an element in a view the
        // element, and a message the session's to hold: their arms below,
        // not a module's row
        let kinds: Vec<crate::table::Arg> = args.iter().map(|x| self.held_kind(x)).collect();
        let providers = self.registry.providers_of(name);
        // (the lowering's rule, `is_ui_control`: a select of a frame is
        // frame's, and a standard module's body imports no ui, nor a
        // part's whose file does not — Magpie's `select[whole, names]` had
        // printed the dropdown in a page)
        let frame_select_widget = name == "select"
            && self.needs_ui
            && crate::ops::tree::is_control_call(name, n)
            && providers.contains(&"frame")
            && self.reads_ui_names
            && crate::lower::is_ui_control(name, matches!(in0, Ty::Frame(_)));
        let element_in_view = self.in_view() && crate::lower::UI_ELEMENTS.contains(&name);
        if !frame_select_widget && !element_in_view && name != "mail" {
            if let Some(m) = crate::table::module_of_bare(name, &providers, &kinds, &|m| self.registry.is_loaded(m)) {
                let saved = self.pinned_module.replace(m);
                let out = self.registry_call(name, args, a);
                self.pinned_module = saved;
                return Some(out);
            }
        }

        Some(match name {
            // math on the dual numbers a function grad differentiates, each
            // the derivative's own form (a plain number's is its row)
            "abs" if n == 1 => format!("({}).abs()", a[0]),
            "sqrt" if n == 1 => format!("({}).sqrt()", a[0]),
            "floor" | "ceil" | "round" if n == 1 => format!("({}).{}()", a[0], name),
            "captured" if n == 1 => {
                self.needs_crow_runtime = true;
                if matches!(ty0, Ty::Result(_)) {
                    format!(
                        "{{ let _v· = &({}); if !_v·.ok {{ CrowResult {{ ok: false, value: crow_runtime::moments::Moment::default(), reason: _v·.reason.clone(), kind: _v·.kind.clone(), trace: _v·.trace.clone(), captured: 0.0 }} }} else if _v·.captured > 0.0 {{ CrowResult {{ ok: true, value: crow_runtime::moments::Moment::of_seconds(_v·.captured), reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }} }} else {{ CrowResult {{ ok: false, value: crow_runtime::moments::Moment::default(), reason: \"this value was computed here, not read from outside - it has no capture moment\".to_string(), kind: \"no_capture\".to_string(), trace: vec![], captured: 0.0 }} }} }}",
                        a[0]
                    )
                } else {
                    format!(
                        "{{ let _ = {}; CrowResult {{ ok: false, value: crow_runtime::moments::Moment::default(), reason: \"this value was computed here, not read from outside - it has no capture moment\".to_string(), kind: \"no_capture\".to_string(), trace: vec![], captured: 0.0 }} }}",
                        a[0]
                    )
                }
            }
            // the command line and the terminal
            "seed" if n == 1 => {
                self.needs_crow_runtime = true;
                format!("crow_runtime::core::seed(({}) as i64)", a[0])
            }
            // revise[name, default, f, …]: f run under the name's lock with
            // the record held and the rest; what it answers held, nothing
            // changed where its answer failed (crow_runtime::memory)
            _ if n >= 3 && crate::table::revises(name) => {
                let fname = match fn_named(&args[2]) {
                    Some(f) => f.to_string(),
                    None => return Some("compile_error!(\"revise[] takes a function\")".to_string()),
                };
                self.needs_crow_runtime = true;
                let fails = self.fns.get(&fname).is_some_and(|f| matches!(f.ret, Ty::Result(_)));
                let default = Self::kept(&args[1], &a[1]);
                // (the name, the record and the rest are computed from the
                // left, before the lock is taken: the rest had been first)
                let mut captures = String::new();
                let mut first = (format!("&*({})", a[0]), default);
                if n > 3 {
                    captures = format!("let _name· = {}; let _default· = {}; ", first.0, first.1);
                    first = ("_name·".to_string(), "_default·".to_string());
                }
                let mut handed = vec!["_held·".to_string()];
                for (i, x) in a.iter().enumerate().skip(3) {
                    captures.push_str(&format!("let __r{} = ({}).clone(); ", i, x));
                    handed.push(format!("__r{}", i));
                }
                let call = format!("{}({})", Self::rust_fn_name(&fname), handed.join(", "));
                let kept = if fails {
                    format!("let _r· = {}; let _keep· = if _r·.ok {{ Some(_r·.value.clone()) }} else {{ None }}; (_keep·, _r·)", call)
                } else {
                    format!("let _v· = {}; (Some(_v·.clone()), _v·)", call)
                };
                format!(
                    "{{ {}crow_runtime::memory::revise({}, {}, {}, |_held·| {{ {} }}).unwrap_or_else(|e| crow_stop({}, e)) }}",
                    captures,
                    first.0,
                    first.1,
                    fails,
                    kept,
                    self.line_now()
                )
            }
            "later" if n >= 1 => {
                let fname = match fn_named(&args[0]) {
                    Some(f) => f.to_string(),
                    None => return Some(format!("compile_error!(\"later[] takes a function\")")),
                };
                // (a standard module's function writes none of the page's
                // facts — it sees none — so it runs as a script's work does,
                // even asked from a page: Magpie's flush)
                if self.in_live() && !crate::modules::is_crow_fn(&fname) {
                    // (what it answers goes to nobody)
                    let rust = Self::rust_fn_name(&fname);
                    let answers = self.reactive_event_handlers.contains(&fname) && self.fns.get(&fname).is_some_and(|f| self.handler_answers(f));
                    let run = if answers { format!("|state: &mut CrowLiveState| {{ let _ = {}(state); }}", rust) } else { rust };
                    return Some(format!("{{ let _ = state.spawn_later(\"{}\", {}); }}", fname, run));
                }
                self.needs_later = true;
                self.needs_crow_runtime = true;
                let mut captures = String::new();
                let mut params = Vec::new();
                for (i, x) in a.iter().skip(1).enumerate() {
                    captures.push_str(&format!("let __l{} = ({}).clone(); ", i, x));
                    params.push(format!("__l{}", i));
                }
                format!("{{ {}let _ = crow_runtime::later::spawn(\"{}\", move || {{ let _ = {}({}); }}); }}", captures, fname, Self::rust_fn_name(&fname), params.join(", "))
            }
            "sign_in" if n == 1 => {
                let stop = self.stop_check();
                format!("{{ state.sign_in(&{}); {} }}", a[0], stop)
            }
            "sign_out" if n == 0 => "{ state.sign_out(); }".to_string(),
            "download" if n == 2 => {
                let stop = self.stop_check();
                match in0 {
                    Ty::Frame(_) => format!("{{ match ({}).to_csv() {{ Ok(_t·) => state.download(&{}, _t·.into_bytes()), Err(_e·) => state.stop(format!(\"download: {{}}\", _e·)) }} {} }}", a[0], a[1], stop),
                    Ty::Map(..) => format!(
                        "{{ match ({}).get(\"path\").map(|_p·| std::fs::read(_p·)) {{ Some(Ok(_b·)) => state.download(&{}, _b·), Some(Err(_e·)) => state.stop(format!(\"download: {{}}\", _e·)), None => state.stop(\"download: a file to hand on is a picked file, with a path\".to_string()) }} {} }}",
                        a[0], a[1], stop
                    ),
                    _ => format!("{{ state.download(&{}, format!(\"{{}}\", {}).into_bytes()); }}", a[1], a[0]),
                }
            }
            // mail[mailer, to, subject, body]: for a session, held to its
            // commit (or sent at once when the answer is used, `r = mail[…]`);
            // elsewhere sent at once. Either way a CrowResult<bool>.
            "mail" if n == 4 => {
                let tr = self.trace_format_expr();
                let mail = format!("crow_web::live::SentMail {{ to: format!(\"{{}}\", {}), subject: format!(\"{{}}\", {}), body: format!(\"{{}}\", {}) }}", a[1], a[2], a[3]);
                // the row written in Crow (src/modules/mail.co), handed the
                // mailer and the message: whether the server took it, or why
                // not — its reason names the message already
                let sent = |mailer: &str, to: &str, subject: &str, body: &str| {
                    format!("{{ let _r· = {}({}, {}, {}, {}); if _r·.ok {{ Ok(()) }} else {{ Err(_r·.reason) }} }}", crate::modules::inlined_name("_web_mail", "mail"), mailer, to, subject, body)
                };
                let answer = |call: &str| {
                    format!(
                        "match {} {{ Ok(()) => CrowResult {{ ok: true, value: true, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}, Err(_e·) => CrowResult {{ ok: false, value: false, reason: _e·, kind: \"mail\".to_string(), trace: vec![{}], captured: 0.0 }} }}",
                        call, tr
                    )
                };
                if self.reactive_event_handlers.contains(&self.cur_fn) {
                    let send = format!(
                        "{{ let _m· = {}; let _s· = _mail·.clone(); let _f·: crow_web::live::MailSender = std::sync::Arc::new(move || {}); _f· }}",
                        a[0],
                        sent("_m·.clone()", "_s·.to.clone()", "_s·.subject.clone()", "_s·.body.clone()")
                    );
                    if matches!(whole, Expr::Effect { answered: true, .. }) {
                        format!("{{ let _mail· = {}; let _send· = {}; {} }}", mail, send, answer("state.mail_now(_mail·, _send·)"))
                    } else {
                        format!("{{ let _mail· = {}; let _send· = {}; state.mail(_mail·, _send·); CrowResult {{ ok: true, value: true, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }} }}", mail, send)
                    }
                } else {
                    // (a script sends at once, through no session; under the
                    // test harness's control nothing is sent)
                    let call = format!(
                        "(if std::env::var(\"CROW_TEST_CONTROL\").is_ok() {{ Ok(()) }} else {{ {} }})",
                        sent(&a[0], &format!("format!(\"{{}}\", {})", a[1]), &format!("format!(\"{{}}\", {})", a[2]), &format!("format!(\"{{}}\", {})", a[3]))
                    );
                    answer(&call)
                }
            }
            "__reader" => {
                if self.in_live() {
                    "state.reader()".to_string()
                } else {
                    "std::collections::BTreeMap::<String, String>::new()".to_string()
                }
            }
            "notice" if n == 1 => format!("{{ state.notice(({}).to_string()); }}", a[0]),
            "__notice_text" | "__notice_at" => {
                let part = if name == "__notice_text" { "0" } else { "1" };
                if self.in_live() {
                    format!("state.notice_record().{}", part)
                } else if part == "0" {
                    "String::new()".to_string()
                } else {
                    "0.0_f64".to_string()
                }
            }
            // a function value compared with a function written: by name
            // where the value is a group's (text), by address where it is a
            // function value
            "__same_fn" if n == 2 => match self.tt(&args[0]) {
                Ty::Fns(_) => format!("({}.as_str() == {}.as_str())", a[0], a[1]),
                _ => format!("(({}) as usize == ({}) as usize)", a[0], a[1]),
            },
            "running" if n == 1 => {
                let fname = match fn_named(&args[0]).map(|s| s.to_string()).or_else(|| if let Expr::Derived(d, _) = Emitter::raw(&args[0]) { Some(d.clone()) } else { None }) {
                    Some(f) => f,
                    None => return None,
                };
                if self.derive_fns.contains(&fname) {
                    format!("state.derive_running(\"{}\")", fname)
                } else if self.in_live() {
                    format!("state.later_running(\"{}\")", fname)
                } else {
                    self.needs_later = true;
                    self.needs_crow_runtime = true;
                    format!("crow_runtime::later::running(\"{}\")", fname)
                }
            }
            // a comparison that fails reports both sides, in the runtime's
            // words, as the interpreter does (compiled, it had said only
            // "assertion failed"): each side is read once
            "assert" if n == 1 && matches!(&args[0], Expr::Binary { op, ty: Ty::Bool, .. } if matches!(op.as_str(), "eq" | "ne" | "gt" | "lt" | "gte" | "lte")) => {
                let Expr::Binary { op, l, r, .. } = &args[0] else { unreachable!() };
                self.needs_crow_runtime = true;
                // (each side the assert's own: a local's list or text had
                // been moved into it, and read again after the assert the
                // program did not build, E0382; parity 630)
                let (ls, rs) = (self.owned_expr(l), self.owned_expr(r));
                self.push_scope();
                self.declare("_al·", self.tt(l));
                self.declare("_ar·", self.tt(r));
                let cond = self.binary(op, &Expr::Local("_al·".to_string(), l.ty()), &Expr::Local("_ar·".to_string(), r.ty()));
                self.pop_scope();
                format!(
                    "{{ let _al· = {}; let _ar· = {}; if !({}) {{ crow_stop({}, crow_runtime::display::assert_failed(\"{}\", &crow_runtime::display::shown(&_al·), &crow_runtime::display::shown(&_ar·))); }} }}",
                    ls, rs, cond, self.line_now(), op
                )
            }
            "assert" if n == 1 || n == 2 => {
                let cond = match &ty0 {
                    Ty::Bool => a[0].clone(),
                    Ty::Result(_) => format!("{{ let _a· = &({}); if !_a·.ok {{ crow_stop({}, format!(\"cannot branch on an error value — {{}}\", _a·.reason)); }} _a·.value }}", a[0], self.line_now()),
                    Ty::Int => format!("({}) != 0", a[0]),
                    Ty::Str => format!("!({}).is_empty()", a[0]),
                    _ => format!("({}) != 0", a[0]),
                };
                // a failed assert stops with the interpreter's words, not
                // the Rust expression it was printed as
                if n == 2 {
                    format!("if !({}) {{ crow_stop({}, format!(\"assertion failed: {{}}\", {})); }}", cond, self.line_now(), a[1])
                } else {
                    format!("if !({}) {{ crow_stop({}, \"assertion failed\".to_string()); }}", cond, self.line_now())
                }
            }
            "error" if n == 1 || n == 2 => {
                let tr = self.trace_format_expr();
                let kind = if n == 2 { format!("{}.to_string()", a[1]) } else { "String::new()".to_string() };
                // the value an error never has, of the type it is used as (a
                // `return` of it to a function of another type rewraps it)
                let default = Self::inner(&self.tt(whole)).default_rust_value();
                format!("CrowResult {{ ok: false, value: {}, reason: {}.to_string(), kind: {}, trace: vec![{}], captured: 0.0 }}", default, a[0], kind, tr)
            }
            "type" if n == 1 => {
                // the words the interpreter's values say, a value that can
                // fail by the value it holds (compiled, a list, a map, a
                // record, a frame or a JSON value had been "unknown")
                // a record by the name it was declared by (a module's `Day`)
                let shown: std::collections::BTreeMap<String, String> = self.structs.iter().map(|(n, d)| (n.clone(), d.shown.clone())).collect();
                fn word(t: &Ty, v: &str, shown: &std::collections::BTreeMap<String, String>) -> String {
                    match t {
                        Ty::Int | Ty::Big => "\"int\"".to_string(),
                        Ty::Decimal => "\"decimal\"".to_string(),
                        Ty::Fraction => "\"fraction\"".to_string(),
                        Ty::Float => "\"float\"".to_string(),
                        Ty::Moment => "\"moment\"".to_string(),
                        Ty::Str | Ty::Markup => "\"str\"".to_string(),
                        Ty::Bool => "\"bool\"".to_string(),
                        // a frame's column is the list of its cells there
                        Ty::List(_) | Ty::Tensor(..) | Ty::Column(_) => "\"array\"".to_string(),
                        Ty::Sparse => "\"sparse\"".to_string(),
                        Ty::Bytes => "\"bytes\"".to_string(),

                        Ty::Map(..) => "\"map\"".to_string(),
                        Ty::Fn(_, _) => "\"fn\"".to_string(),
                        Ty::Unit => "\"none\"".to_string(),
                        Ty::Frame(_) => "\"frame\"".to_string(),
                        // a handle, as the interpreter's value names it
                        Ty::Handle(h) => format!("\"{}\"", h.name),
                        // the runtime's records are the interpreter's maps
                        Ty::Record(nm) if matches!(nm.as_str(), "CrowShell" | "CrowFindResult" | "CrowReply" | "CrowAnswer") => "\"map\"".to_string(),
                        Ty::Record(nm) => format!("\"{}\"", shown.get(nm).unwrap_or(nm)),
                        // a record or none: none is the 0 it is written as
                        // (compiled, `type[t.left]` had said "unknown", and
                        // of none had stopped)
                        Ty::OptRecord(nm) => format!("(if ({}).is_some() {{ \"{}\" }} else {{ \"int\" }})", v, shown.get(nm).unwrap_or(nm)),
                        Ty::Json => format!("crow_runtime::json::type_word(&({}))", v),
                        Ty::Result(inner) => format!("{{ let _v· = &({}); if _v·.ok {{ {} }} else {{ \"error\" }} }}", v, word(inner, "_v·.value", shown)),
                        _ => "\"unknown\"".to_string(),
                    }
                }
                self.needs_crow_runtime = true;
                // (the value is read first, as every argument is: a stop
                // inside it — an index outside its list — stops here too,
                // as it does interpreted; the word had been decided without
                // reading it)
                format!("{{ let _t· = &({}); ({}).to_string() }}", a[0], word(&ty0, "(*_t·)", &shown))
            }
            // `json[map]`, a web response (use web): `json[text]` is its row;
            // a frame answers as its records, the runtime's one form
            "json" if n == 1 && matches!(in0, Ty::Frame(_)) => {
                self.needs_crow_runtime = true;
                format!("CrowResponse::json(crow_runtime::frame::records(&{}))", a[0])
            }
            // (any other value as `encode` writes it — the interpreter's one
            // JSON rule: a failed value `null`, an int past 64 bits its
            // digits as text)
            "json" if n == 1 => {
                self.needs_serde_json = true;
                self.needs_crow_runtime = true;
                format!("CrowResponse::json(crow_runtime::json::ToJson::to_json(&{}))", a[0])
            }
            // search: a parallel early exit
            "any" | "all" if n == 2 => {
                self.needs_rayon = true;
                if matches!(in0, Ty::Tensor(..)) {
                    let item = self.pred_item(&args[1], &in0, "_x·").unwrap_or_else(|| format!("_x·{}", self.pred_cast(&args[1], &in0)));
                    return Some(Self::on_cores(format!("{}.to_vec().par_iter().{}(|&_x·| {}({}))", a[0], name, a[1], item), true));
                }
                let call = match self.pred_cast(&args[1], &in0) {
                    _ if self.pred_item(&args[1], &in0, "*_x·").is_some() => format!("({})", self.pred_item(&args[1], &in0, "*_x·").unwrap_or_default()),
                    "" if self.pred_takes_ref(&args[1]) => "(_x·)".to_string(),
                    "" => "(_x·.clone())".to_string(),
                    cast => format!("(*_x·{})", cast),
                };
                Self::on_cores(format!("{}.par_iter().{}(|_x·| {}{})", a[0], name, a[1], call), true)
            }
            "find" if n == 2 && matches!(in0, Ty::List(_) | Ty::Tensor(..)) => {
                self.needs_rayon = true;
                let el = match &in0 {
                    Ty::List(i) | Ty::Tensor(i, _) => i.as_ref().clone(),
                    _ => Ty::Unknown,
                };
                let default = el.default_rust_value();
                if matches!(in0, Ty::Tensor(..)) {
                    let cast = if matches!(el, Ty::Int) { " as i64" } else { "" };
                    let item = self.pred_item(&args[1], &in0, "_x·").unwrap_or_else(|| format!("_x·{}", self.pred_cast(&args[1], &in0)));
                    return Some(format!(
                        "{{ match crow_runtime::cores::run(|| {}.to_vec().par_iter().copied().find_first(|&_x·| {}({}))) {{ Some(_v·) => CrowResult {{ ok: true, value: _v·{}, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}, None => CrowResult {{ ok: false, value: {}, reason: \"no match\".to_string(), kind: \"find\".to_string(), trace: vec![], captured: 0.0 }} }} }}",
                        a[0], a[1], item, cast, default
                    ));
                }
                let call = match self.pred_cast(&args[1], &in0) {
                    _ if self.pred_item(&args[1], &in0, "**_x·").is_some() => format!("({})", self.pred_item(&args[1], &in0, "**_x·").unwrap_or_default()),
                    "" if self.pred_takes_ref(&args[1]) => "(*_x·)".to_string(),
                    "" => "((*_x·).clone())".to_string(),
                    cast => format!("(**_x·{})", cast),
                };
                format!(
                    "{{ match crow_runtime::cores::run(|| {}.par_iter().find_first(|_x·| {}{}).cloned()) {{ Some(_v·) => CrowResult {{ ok: true, value: _v·, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}, None => CrowResult {{ ok: false, value: {}, reason: \"no match\".to_string(), kind: \"find\".to_string(), trace: vec![], captured: 0.0 }} }} }}",
                    a[0], a[1], call, default
                )
            }
            // regular expressions
            "find" if n == 2 => {
                self.needs_crow_runtime = true;
                self.needs_find_struct = true;
                let tr = self.trace_format_expr();
                format!(
                    "{{ match crow_runtime::text::find(&*{}, &*{}) {{ Ok(Some(_g·)) => CrowResult {{ ok: true, value: CrowFindResult {{ groups: _g· }}, reason: String::new(), kind: String::new(), trace: vec![], captured: 0.0 }}, Ok(None) => CrowResult {{ ok: false, value: CrowFindResult {{ groups: Vec::new() }}, reason: \"no match\".to_string(), kind: String::new(), trace: vec![{}], captured: 0.0 }}, Err(e) => CrowResult {{ ok: false, value: CrowFindResult {{ groups: Vec::new() }}, reason: e, kind: \"regex\".to_string(), trace: vec![{}], captured: 0.0 }} }} }}",
                    a[0], a[1], tr, tr
                )
            }
            _ => return self.web_builtin(name, args, a).or_else(|| self.ui_builtin(name, args, a)),
        })
    }

    /// A route's handler as the server takes it, named: one whose value can
    /// fail answers its failure as the interpreter's route does (500, with
    /// its name and the reason), where it had not built; the server answers
    /// a stop the same way.
    fn route_handler(&self, arg: &Expr, text: &str) -> String {
        let name = fn_named(arg).unwrap_or(text);
        let quick = fn_named(arg).is_some_and(|f| crate::ir::quick_fns(self.part.fns.iter()).contains(f));
        // a handler that can write a table lands its writes as it ends, its
        // stop too (`__CrowWrites`, emit_main)
        let writes = if self.needs_crow_db && !quick { "let _w· = __CrowWrites; " } else { "" };
        let answer = match fn_named(arg) {
            Some(f) if self.fns.get(f).is_some_and(|sig| sig.ret.is_result()) => format!(
                "move |__req: crow_web::core::CrowRequest| {{ {}let _r· = {}(__req); if _r·.ok {{ _r·.value }} else {{ crow_web::server::route_stopped(\"{}\", &_r·.reason) }} }}",
                writes,
                Self::rust_fn_name(f),
                f
            ),
            Some(f) if !writes.is_empty() => format!("move |__req: crow_web::core::CrowRequest| {{ {}{}(__req) }}", writes, Self::rust_fn_name(f)),
            _ => text.to_string(),
        };
        format!("crow_web::server::CrowHandler::{}(\"{}\", {})", if quick { "quick" } else { "new" }, name, answer)
    }

    /// The web module's builtins, the databases', and the page's.
    fn web_builtin(&mut self, name: &str, args: &[Expr], a: &[String]) -> Option<String> {
        let n = a.len();
        let web = self.needs_crow_web;
        let db = self.needs_crow_db;
        Some(match name {
            // (a function's route is queued for main's app: registers_later)
            "route" if web && (2..=4).contains(&n) && !self.cur_fn.is_empty() => {
                let held = Self::held_for_later(args, a);
                let cur = std::mem::take(&mut self.cur_fn);
                let route = self.web_builtin(name, args, &held);
                self.cur_fn = cur;
                // (its value, as a route's is: an app, here one of its own)
                let queued = self.later(args, a, &route?);
                format!("{{ {} CrowApp::new() }}", queued)
            }
            "route" if web && n == 2 => format!("__crow_app = __crow_app.route(&{}, {})", a[0], self.route_handler(&args[1], &a[1])),
            "route" if web && n == 3 => format!("__crow_app = __crow_app.route_method(&{}, &{}, {})", a[0], a[1], self.route_handler(&args[2], &a[2])),
            // route[path, method, handler, limit]: a limit a minute per client
            "route" if web && n == 4 => format!("__crow_app = __crow_app.route_limited(&{}, &{}, {}, ({}).max(0) as u64)", a[0], a[1], self.route_handler(&args[2], &a[2]), a[3]),
            "serve" if web && n == 1 => format!("{{ {} __crow_app.serve({} as u16).await.unwrap() }}", self.landed(), a[0]),
            // the server's options are both modes' (crow_web): the uploads'
            // megabytes bound every route's body, the CORS origins and the
            // files directory are the app's
            "serve" if web && n == 11 => {
                let server = format!(
                    "crow_web::server::configure_uploads({} as i64); {} __crow_app.cors_origins(&({})[..]).files_from(&{}).serve({} as u16).await.unwrap()",
                    a[8],
                    self.landed(),
                    a[9],
                    a[10],
                    a[0]
                );
                if self.has_page_routes {
                    format!(
                        "{{ crow_web::live::configure({} as i64, {} as i64); crow_web::live::configure_look(&{}, &{}, &{}, {}); crow_web::live::configure_keep({}); crow_web::live::files::configure_uploads({} as i64); {} }}",
                        a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], server
                    )
                } else {
                    format!("{{ {} }}", server)
                }
            }
            // (a status HTTP has not stops the handler, as the interpreter's
            // does: `as u16` had answered 65736 as 200)
            "respond" if web && n == 2 => format!("CrowResponse::respond(crow_web::core::response::status_at(({}) as i64, {}), {})", a[0], self.line_now(), a[1]),
            "redirect" if web && n == 1 => format!("CrowResponse::redirect({})", a[0]),
            "html" if web && n == 1 => format!("CrowResponse::html({})", a[0]),
            "text" if web && n == 1 => format!("CrowResponse::text({})", a[0]),
            // as Arrow by crow_web, as the interpreter's is (msgpack is a row
            // written in Crow, src/modules/web.co)
            "arrow" if web && n == 1 => {
                self.note_feature("arrow");
                format!("CrowResponse::arrow_of(&{})", a[0])
            }
            "bytes" if web && n == 1 => format!("CrowResponse::binary(200, {}.into_bytes(), \"application/octet-stream\")", a[0]),
            // stream[feed, a, …]: feed[put, a, …] runs when the response is
            // sent, the arguments taken by value where the call is; a feed
            // whose value fails answers the reason, which crow_web logs
            "stream" if web && n >= 1 => {
                let fname = match fn_named(&args[0]) {
                    Some(f) => f.to_string(),
                    None => return Some("compile_error!(\"stream[] takes a function\")".to_string()),
                };
                let mut captures = String::new();
                let mut params = vec!["put".to_string()];
                for (i, x) in a.iter().skip(1).enumerate() {
                    captures.push_str(&format!("let __s{} = ({}).clone(); ", i, x));
                    params.push(format!("__s{}", i));
                }
                let call = format!("{}({})", Self::rust_fn_name(&fname), params.join(", "));
                let run = if self.fns.get(&fname).is_some_and(|f| f.ret.is_result()) {
                    format!("let _r· = {}; if _r·.ok {{ Ok(()) }} else {{ Err(_r·.reason) }}", call)
                } else {
                    format!("let _ = {}; Ok(())", call)
                };
                format!("{{ {}CrowResponse::stream(\"{}\", move |put| {{ {} }}) }}", captures, fname, run)
            }
            // a connection is the database's alone, whatever else the
            // program uses: a web program's URL built at run time
            // (`connect[env['DATABASE_URL']]`) had compiled to a call to
            // nothing, from when web's socket client was `connect` too
            "connect" if db => self.db_connect(args, a),
            "query" | "__query_write" if db && n >= 2 => self.db_query(name, &a[0], &a[1], &args[2..]),
            "describe" if db && n == 2 => self.db_describe(&a[0], &a[1]),
            "insert" if db && n == 3 => self.db_insert(&a[0], &a[1], &a[2]),
            "transact" if db && n == 2 => self.db_transact(&a[0], &a[1]),
            "page" if web && (2..=4).contains(&n) && !self.cur_fn.is_empty() => {
                let held = Self::held_for_later(args, a);
                let page = self.page_route(args, &held);
                // (its value, as a page's is: a text, here an empty one)
                let queued = self.later(args, a, &page);
                format!("{{ {} String::new() }}", queued)
            }
            "page" if web && (2..=4).contains(&n) => self.page_route(args, a),
            "fetch" if n == 1 => format!("{{ __crow_state.register_fetch(\"_anon\", &{}, Vec::new()); serde_json::Value::Null }}", a[0]),
            "poll" if n == 2 => format!("{{ __crow_state.register_poll(\"_anon\", &{}, {} as u64, Vec::new()); serde_json::Value::Null }}", a[0], a[1]),
            _ => return None,
        })
    }

    /// A registration's arguments as the queued closure holds them: each
    /// evaluated where the function calls it (`_l0·`, …), the closure
    /// taking a copy when it runs; a function named is named as it is.
    fn held_for_later(args: &[Expr], a: &[String]) -> Vec<String> {
        a.iter().enumerate().map(|(i, x)| if Self::named_as_is(args.get(i)) { x.clone() } else { format!("_l{}·.clone()", i) }).collect()
    }

    /// An argument a queued registration names as it is, unevaluated: a
    /// function, or a page's `url = […]`, which the registration reads
    /// as it is compiled (bound, an empty one had no type: E0282).
    fn named_as_is(arg: Option<&Expr>) -> bool {
        arg.is_some_and(|e| fn_named(e).is_some() || matches!(Emitter::raw(e), Expr::ListLit(..)))
    }

    /// A page or a route a function registers (`fn pages[]` calling
    /// `page[…]`): main holds the app and the state, so the registration
    /// is queued with its arguments as they are now, and main lands the
    /// queue on its app before it serves (`landed`). It had named main's
    /// own `__crow_state` and `__crow_app` inside the function, and the
    /// program did not build (E0425, Myna's pages).
    fn later(&self, args: &[Expr], a: &[String], registered: &str) -> String {
        let bound: Vec<String> = a.iter().enumerate().filter(|(i, _)| !Self::named_as_is(args.get(*i))).map(|(i, x)| format!("let _l{}· = {};", i, x)).collect();
        let state = if self.has_page_routes || self.app_state { "__crow_state: &CrowLiveState, " } else { "_: &(), " };
        format!(
            "{{ {} __crow_later(Box::new(move |{}mut __crow_app: CrowApp| -> CrowApp {{ {}; __crow_app }})); }}",
            bound.join(" "),
            state,
            registered
        )
    }

    /// Main's app with what the program's functions queued for it landed
    /// on it, as a statement before it serves; nothing where no function
    /// registers one.
    pub(crate) fn landed(&self) -> String {
        if !self.registers_later {
            return String::new();
        }
        let state = if self.has_page_routes || self.app_state { "&__crow_state" } else { "&()" };
        format!("__crow_app = __crow_landed(__crow_app, {});", state)
    }

    /// `page[path, view]`, with its handlers and the facts in its address:
    /// those its path's `:name` segments name, and its `url` facts.
    fn page_route(&mut self, args: &[Expr], a: &[String]) -> String {
        let handle_all = if self.reactive_event_handlers.is_empty() {
            "|_: &mut CrowLiveState, _: &str, _: Option<&str>| {}".to_string()
        } else {
            "__crow_handle".to_string()
        };
        let mut pairs = Vec::new();
        if let Some(path) = Self::lit_str(&args[0]) {
            for name in crow_web::core::path::params(path) {
                match self.url_fact(&name) {
                    Some(fact) => pairs.push(format!("(\"{}\", \"{}\")", name, fact)),
                    None => return format!("compile_error!(\"page['{}', …]: ':{}' names no fact\")", path, name),
                }
            }
        }
        let listed = matches!(args.get(2).map(Emitter::raw), Some(Expr::ListLit(..)));
        if let Some(Expr::ListLit(names, _)) = args.get(2).map(Emitter::raw) {
            for n in names {
                let Some(written) = Self::lit_str(n) else {
                    return "compile_error!(\"page[…, url = …] takes fact names as text: url = ['day', 'sym']\")".to_string();
                };
                match self.url_fact(written) {
                    Some(fact) => pairs.push(format!("(\"{}\", \"{}\")", written.rsplit('.').next().unwrap_or(written), fact)),
                    None => return format!("compile_error!(\"page[…, url = …]: no reactive fact named '{}'\")", written),
                }
            }
        }
        let handle = if a.len() == 3 && !listed { a[2].clone() } else { handle_all };
        let with_url = if pairs.is_empty() { String::new() } else { format!(".with_url(vec![{}])", pairs.join(", ")) };
        // init = f: the session opening the page runs f first, dispatched
        // by its name as an event is
        let with_init = match args.get(3).and_then(fn_named) {
            Some(f) => format!(".with_init(\"{}\")", f),
            None => String::new(),
        };
        // the program's bindings, which a values turn sets (ui.rs, emit_values)
        let with_values = if !self.part.bindings.is_empty() && self.needs_ui { ".with_values(std::sync::Arc::new(__CrowValues))" } else { "" };
        format!(
            "{{ let _ws_path· = format!(\"/_ws{{}}\", {}); let _lv· = CrowLiveView::new(&_ws_path·, __crow_state.clone(), {}, {}){}{}{}; let _lr· = _lv·.into_router(&{}); __crow_app = __crow_app.merge(_lr·); }}",
            a[0], a[1], handle, with_url, with_init, with_values, a[0]
        )
    }

    /// The fact a `page[…, url = …]` name means: its name, or a part's fact
    /// by its path, however deep the part.
    fn url_fact(&self, written: &str) -> Option<String> {
        crate::derive::address_fact(written, self.reactive_vars.keys())
    }
}
