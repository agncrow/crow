/// Automatic verification for Crow programs.
/// Implements `crow check` — purity detection, static checks,
/// edge case generation, and regression snapshots.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::ast::*;
use crate::type_infer::{Ty, FnSig, TypeContext};
use crate::value::{CrowValue, Value};

// --- Impure builtins ---
/// The builtins a pure function cannot call: an effect of any kind, or a
/// builtin answering by the run (the table's `impure`: each row says) —
/// `name` as `reached` noted it, a module's with its module. A program's own
/// function is none, whatever a module the program does not use calls one
/// of its own: a program's `link` had been taken for the file layer's, and
/// every function that calls it left out of the probes, its crash unsaid.
fn impure_builtin(name: &str, ctx: &TypeContext) -> bool {
    !ctx.functions.contains_key(name) && crate::table::impure(name.rsplit('.').next().unwrap_or(name))
}


// --- Issue types ---

#[derive(Debug, Clone)]
pub enum Issue {
    UnusedVariable { func: String, var: String, line: usize },
    UnreachableCode { func: String, line: usize, detail: String },
    UndefinedVariable { func: String, var: String, line: usize },
    EdgeCaseCrash { func: String, input_desc: String, error: String },
    RegressionChange { func: String, input_desc: String, was: String, now: String },
    /// An event handler reaches a builtin that waits: the session's other
    /// clicks wait until it ends. (A view that waits, reads a file or
    /// queries is refused by the compiler before the checker runs.)
    BlockingInHandler { handler: String, builtin: String, path: Vec<String>, line: usize },
    /// A view/handler reads a variable captured from the database at startup —
    /// every render serves launch-time data, forever.
    StaleSnapshot { view: String, var: String, source_line: usize, line: usize },
    /// A while+sleep poll loop reads a query result captured before the loop —
    /// every iteration decides on launch-time data.
    StaleLoopRead { var: String, source_line: usize, line: usize },
    /// A truth in a test block failed (or its body errored).
    TestFailure { block: String, line: usize, detail: String },
    /// css/app.css overrides a --crow-* token that doesn't exist.
    UnknownStyleToken { name: String, suggestion: String },
    /// The app baseline moved: a declaration's derived behaviour or
    /// composition differs from what was accepted (app-baseline-design.md).
    BaselineChange { key: String, file: String, was: String, now: String, reach: Vec<String>, expected: bool },
    /// A kernel rule over the wiring: a modal nobody can close, a control
    /// that does nothing, a handler nobody can reach.
    UiRule { subject: String, file: String, detail: String, fix: String },
    /// A value read from the outside world flows into a decision with no
    /// freshness guard — the stale-data class.
    UnguardedStaleness { var: String, root: String, read_line: usize, decision_line: usize },
    /// Layer-0 contract: a pure fn returned different results for the same
    /// input — hidden state or an impure builtin the classifier missed.
    Nondeterministic { func: String, input_desc: String },
}

impl Issue {
    pub fn summary(&self) -> String {
        match self {
            Issue::UnusedVariable { func, var, .. } =>
                format!("{} has unused variable '{}'", func, var),
            Issue::UnreachableCode { func, detail, .. } =>
                format!("{} has unreachable code — {}", func, detail),
            Issue::UndefinedVariable { func, var, .. } =>
                format!("{} uses undefined variable '{}'", func, var),
            Issue::EdgeCaseCrash { func, input_desc, error } =>
                format!("{} crashes on {} — {}", func, input_desc, error),
            Issue::RegressionChange { func, input_desc, was, now } =>
                format!("{} behavior changed: {} was {}, now {}", func, input_desc, was, now),
            Issue::BaselineChange { key, file, was, now, expected, .. } => {
                if now.is_empty() {
                    return format!("{} was removed (it was in {})", key, file);
                }
                let scope = if *expected { "in what you edited" } else { "reached from elsewhere" };
                let lines = crate::baseline::compact_diff(was, now);
                let shown: Vec<String> = lines.iter().take(8).map(|l| format!("          {}", l)).collect();
                let more = if lines.len() > 8 { format!("\n          … {} more", lines.len() - 8) } else { String::new() };
                format!("{} changed ({}, {}):\n{}{}", key, file, scope, shown.join("\n"), more)
            }
            Issue::UiRule { subject, file, detail, .. } =>
                format!("{} ({}): {}", subject, file, detail),
            Issue::BlockingInHandler { handler, builtin, path, .. } =>
                format!(
                    "'{}' holds the session's other clicks until it ends — {}[] blocks it ({})",
                    handler, builtin, path.join(" → ")
                ),
            Issue::StaleSnapshot { view, var, source_line, .. } =>
                format!(
                    "'{}' serves launch-time data — '{}' was queried once at startup (line {}) and never refreshed",
                    view, var, source_line
                ),
            Issue::StaleLoopRead { var, source_line, .. } =>
                format!(
                    "the poll loop decides on launch-time data — '{}' was queried once (line {}) and read every iteration",
                    var, source_line
                ),
            Issue::TestFailure { block, detail, .. } =>
                format!("{} — {}", block, detail),
            Issue::UnknownStyleToken { name, suggestion } => {
                if suggestion.is_empty() {
                    format!("css/app.css overrides '{}', which is not a style token", name)
                } else {
                    format!("css/app.css overrides '{}', which is not a style token — did you mean '{}'?", name, suggestion)
                }
            }
            Issue::UnguardedStaleness { var, root, read_line, .. } => {
                if var == root {
                    format!(
                        "'{}' was read from outside (line {}) and decides this branch — nothing checks how old it is",
                        var, read_line
                    )
                } else {
                    format!(
                        "'{}' comes from '{}', read from outside (line {}), and decides this branch — nothing checks how old it is",
                        var, root, read_line
                    )
                }
            }
            Issue::Nondeterministic { func, input_desc } =>
                format!(
                    "'{}' is pure but returned different results for the same input ({}) — hidden state or an impure call the classifier missed",
                    func, input_desc
                ),
        }
    }

    pub fn line(&self) -> usize {
        match self {
            Issue::UnusedVariable { line, .. } => *line,
            Issue::UnreachableCode { line, .. } => *line,
            Issue::UndefinedVariable { line, .. } => *line,
            Issue::EdgeCaseCrash { .. } => 0,
            Issue::RegressionChange { .. } => 0,
            Issue::BaselineChange { .. } | Issue::UiRule { .. } => 0,
            Issue::BlockingInHandler { line, .. } => *line,
            Issue::StaleSnapshot { line, .. } => *line,
            Issue::StaleLoopRead { line, .. } => *line,
            Issue::TestFailure { line, .. } => *line,
            Issue::UnknownStyleToken { .. } => 0,
            Issue::UnguardedStaleness { decision_line, .. } => *decision_line,
            Issue::Nondeterministic { .. } => 0,
        }
    }

    /// Get the function name this issue belongs to.
    #[allow(dead_code)]
    pub fn func(&self) -> &str {
        match self {
            Issue::UnusedVariable { func, .. } => func,
            Issue::UnreachableCode { func, .. } => func,
            Issue::UndefinedVariable { func, .. } => func,
            Issue::BlockingInHandler { handler, .. } => handler,
            Issue::StaleSnapshot { view, .. } => view,
            Issue::StaleLoopRead { .. } => "<top-level>",
            Issue::TestFailure { block, .. } => block,
            Issue::UnknownStyleToken { .. } => "<css/app.css>",
            Issue::UnguardedStaleness { .. } => "<top-level>",
            Issue::Nondeterministic { func, .. } => func,
            Issue::EdgeCaseCrash { func, .. } => func,
            Issue::RegressionChange { func, .. } => func,
            Issue::BaselineChange { key, .. } => key.split(' ').nth(1).unwrap_or(key.as_str()),
            Issue::UiRule { subject, .. } => subject,
        }
    }

    /// A finding whose cure the language has as a form is an error, not a
    /// warning: a launch-time snapshot in the render path is what `derive`
    /// exists for, and `d` in the check loop applies it (crow-check.md,
    /// tier 2).
    pub fn is_error(&self) -> bool {
        matches!(self, Issue::StaleSnapshot { .. })
    }

    /// Get a "try" command the user can paste, if applicable.
    pub fn try_input(&self) -> Option<String> {
        match self {
            Issue::EdgeCaseCrash { input_desc, .. } => Some(input_desc.clone()),
            Issue::RegressionChange { input_desc, .. } => Some(input_desc.clone()),
            _ => None,
        }
    }

    /// Suggest a fix for this issue.
    pub fn suggest(&self) -> String {
        match self {
            Issue::BaselineChange { now, reach, .. } => {
                let pages: Vec<&String> = reach.iter().filter(|r| r.starts_with("page ")).collect();
                let views = reach.len() - pages.len();
                let mut named: Vec<String> = pages.iter().map(|p| p.to_string()).collect();
                if views > 0 && views <= 4 { named.extend(reach.iter().filter(|r| !r.starts_with("page ")).cloned()); }
                else if views > 4 { named.push(format!("{} views", views)); }
                let where_ = if named.is_empty() { String::new() } else { format!(" — reaches {}", named.join(", ")) };
                if now.is_empty() { "accept with a to drop it from the baseline, or restore it".to_string() }
                else { format!("if intended, accept with a and the baseline moves; otherwise fix the cause{}", where_) }
            }
            Issue::UiRule { fix, .. } => fix.clone(),
            // (a name beginning with `_` is one the check asks nothing of; a
            // bare `_` is no name: the parser takes it nowhere)
            Issue::UnusedVariable { var, line, .. } =>
                if *line == 0 {
                    format!("remove parameter '{}', or name it '_{}' where its callers hand it anyway", var, var)
                } else {
                    format!(
                        "remove '{}' and what makes it, or name it '_{}' to keep a value nobody reads on purpose — a call that can fail, left alone on its line, hands its failure on, and the top level halts on it",
                        var, var
                    )
                },
            Issue::UnreachableCode { .. } =>
                "remove the dead code or move it before the return".to_string(),
            Issue::BlockingInHandler { builtin, path, .. } =>
                if path.len() >= 3 {
                    format!(
                        "schedule it off the loop: later[{}] — the work runs in the background and its state writes re-render every client",
                        path[1]
                    )
                } else {
                    format!(
                        "extract the {}[] work into a fn and schedule it with later[fn] — results land in state, every client stays live",
                        builtin
                    )
                },
            Issue::StaleSnapshot { var, .. } =>
                format!(
                    "make '{}' a derivation: `derive {}` with the query as its body is read like a fact and recomputed when a fact it reads or a table this program writes changes — press d to rewrite",
                    var, var
                ),
            Issue::StaleLoopRead { var, .. } =>
                format!("re-query '{}' inside the loop so each poll sees the current database", var),
            Issue::TestFailure { .. } =>
                "fix the code — or the truth, if the decision changed".to_string(),
            Issue::UnknownStyleToken { .. } =>
                "a typo'd token renders fine with the default value — silently unthemed. Fix the name; the blessed list is in style-module-design.md".to_string(),
            Issue::UnguardedStaleness { root, .. } =>
                format!(
                    "guard the read: if now[] - captured[{}] gt 10.0 → refuse. Data captured at one moment and trusted at another is the stale-data class",
                    root
                ),
            Issue::Nondeterministic { .. } =>
                "find the hidden state: shell/time/rand reached through a path the purity scan missed".to_string(),
            Issue::UndefinedVariable { var, .. } =>
                format!("'{}' is not defined — check for typos or add an assignment", var),
            Issue::EdgeCaseCrash { error, .. } => {
                if error.contains("overflow") {
                    "add a bounds check or use saturating arithmetic".to_string()
                } else if error.contains("out of range") || error.contains("index") {
                    "check length before indexing, e.g. if len[lst] > 0".to_string()
                } else if error.contains("divide by zero") || error.contains("division by zero") {
                    "check for zero before dividing, e.g. if b != 0".to_string()
                } else {
                    "add a guard to handle this edge case".to_string()
                }
            }
            Issue::RegressionChange { was, now, .. } =>
                format!("was {} — verify the new result {} is correct, then press 'a' to accept", was, now),
        }
    }
}

// --- Test blocks (the `test` keyword): authored truths and laws ---

#[derive(Default, Clone, Copy)]
pub struct TestCounts {
    pub blocks: usize,
    pub truths: usize,
    pub laws: usize,
    pub inputs_run: usize,
}

/// How many assertions a test block reaches: the `assert` calls in its
/// body (a bare truth is lowered as one) and in every function it calls,
/// transitively.
fn asserts_reached(program: &crate::ir::Program, test: &crate::ir::Test) -> usize {
    use crate::ir::{Expr, Target};
    let fns: std::collections::HashMap<&str, &crate::ir::Fn> = program.parts.iter().flat_map(|p| p.fns.iter()).map(|f| (f.name.as_str(), f)).collect();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut todo: Vec<&[crate::ir::Stmt]> = vec![&test.body];
    let mut count = 0;
    while let Some(body) = todo.pop() {
        let mut called = Vec::new();
        crate::ir::visit_block(body, &mut |e| {
            if let Expr::Call { target, .. } = e {
                match target {
                    Target::Runtime(n) if n == "assert" => count += 1,
                    Target::User(n) => called.push(n.clone()),
                    _ => {}
                }
            }
        });
        for n in called {
            if seen.insert(n.clone()) {
                if let Some(f) = fns.get(n.as_str()) {
                    todo.push(&f.body);
                }
            }
        }
    }
    count
}

/// Execute every test block: attached (unnamed — the fn above's examples and
/// laws) and named (standalone scenarios). Params are generated inputs,
/// boundaries first; bodies run in the interpreter against declarations only
/// (the verification boundary: tests see what callers see). The lowering
/// types the params by their use and lowers each bare boolean line as an
/// assertion, so a failed truth reports its operands; each block is lowered
/// once and run for each of its inputs.
pub fn run_test_blocks(stmts: &[Stmt]) -> (Vec<Issue>, TestCounts) {
    let mut issues = Vec::new();
    let mut counts = TestCounts::default();

    // Collect blocks with attachment labels.
    struct Block {
        label: String,
        params: Vec<String>,
        body: Vec<Stmt>,
        line: usize,
    }
    let mut blocks = Vec::new();
    let mut line = 0usize;
    let mut last_fn: Option<String> = None;
    for s in stmts {
        match s {
            Stmt::Line(n) => line = *n,
            Stmt::FnDecl { name, .. } => last_fn = Some(name.clone()),
            Stmt::TestBlock { name, params, body } => {
                let label = match name {
                    Some(n) => format!("test {}", n),
                    None => format!(
                        "{} tests",
                        last_fn.clone().unwrap_or_else(|| "<top-level>".into())
                    ),
                };
                blocks.push(Block {
                    label,
                    params: params.clone(),
                    body: body.clone(),
                    line,
                });
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        return (issues, counts);
    }
    counts.blocks = blocks.len();

    let decls = declarations(stmts);
    let left_out = left_out_of(stmts, &decls);

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));

    for block in &blocks {
        // the block lowered with the declarations, once: its inputs typed by
        // their use and its bare boolean lines asserted (lower_ir's
        // lower_test); what the lowering refuses is the block's failure
        let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::ir_interp::prepare_test(&decls, &left_out, &block.label, &block.params, &block.body)));
        let (program, pctx) = match prepared {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                issues.push(Issue::TestFailure { block: block.label.clone(), line: block.line, detail: e });
                continue;
            }
            Err(_) => {
                issues.push(Issue::TestFailure { block: block.label.clone(), line: block.line, detail: "panicked".into() });
                continue;
            }
        };
        let Some(test) = program.parts.iter().flat_map(|p| p.tests.iter()).last() else {
            continue;
        };
        counts.truths += test.truths;
        let sig = FnSig {
            params: test.params.iter().map(|(p, t)| (p.clone(), crate::lower_ir::as_inferred(t))).collect(),
            return_type: Ty::Unit,
            body: Vec::new(),
        };

        // Input tuples: none → run once; params → generated, boundaries first.
        let combos: Vec<Vec<CrowValue>> = if block.params.is_empty() {
            vec![Vec::new()]
        } else {
            if !can_generate_edge_cases(&sig)
                || sig
                    .params
                    .iter()
                    .any(|(_, ty)| matches!(ty, Ty::Unknown))
            {
                issues.push(Issue::TestFailure {
                    block: block.label.clone(),
                    line: block.line,
                    detail: "cannot generate inputs for these param types yet — give the params simpler types or drop them".into(),
                });
                continue;
            }
            counts.laws += 1;
            generate_input_combos(&sig)
        };
        // the block's lines, and those that read its generated inputs: a
        // failure at one of its other lines is an example's, the same at
        // every input, and names none
        let (law_lines, block_lines) = law_lines(&block.body, &block.params);
        // a block that reaches no assertion — no bare truth, no assert[],
        // in its body or in a function it calls — cannot fail, and is a
        // failure itself (a block whose one truth was never a truth had
        // passed for weeks; a law whose truths stood under its
        // precondition had asserted nothing at all)
        if asserts_reached(&program, test) == 0 {
            issues.push(Issue::TestFailure {
                block: block.label.clone(),
                line: block.line,
                detail: "asserts nothing: no bare truth and no assert[…] is reached by the block or the functions it calls".into(),
            });
            continue;
        }

        'combos: for combo in &combos {
            counts.inputs_run += 1;
            // a replay runs each test as the recording ran it: its draws
            // seeded afresh, as a rehearsal's are
            let replaying = crow_runtime::fixtures::replaying().is_some();
            if replaying {
                crow_runtime::rng::set_seed(0);
                let _ = crow_runtime::fixtures::take_misses();
            }
            // the declarations run first; one that fails (a database that is
            // down, a top-level query that errors) is the finding, named as
            // such — not the "undefined variable" every later test would see
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let inputs: Vec<(String, CrowValue)> = block.params.iter().cloned().zip(combo.iter().cloned()).collect();
                crate::ir_interp::run_prepared_test(&program, &pctx, &inputs)
            }));
            let failure = match result {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some("panicked".to_string()),
            };
            if let Some(msg) = failure {
                let at = if block.params.is_empty() || !reads_inputs(&msg, &law_lines, &block_lines) {
                    String::new()
                } else {
                    let vals: Vec<String> = block
                        .params
                        .iter()
                        .zip(combo.iter())
                        .map(|(p, v)| format!("{} = {}", p, v.value))
                        .collect();
                    format!("  (at {})", vals.join(", "))
                };
                // what the replay could not answer, which is likely why
                let missed: String = if replaying {
                    crow_runtime::fixtures::take_misses()
                        .iter()
                        .map(|m| format!("\n     {}", m))
                        .collect()
                } else {
                    String::new()
                };
                issues.push(Issue::TestFailure {
                    block: block.label.clone(),
                    line: block.line,
                    detail: format!("{}{}{}", msg, at, missed),
                });
                break 'combos; // one failure per block keeps reports readable
            }
        }
    }

    std::panic::set_hook(prev_hook);
    (issues, counts)
}

/// The lines of a test block that read its generated inputs — a law's —
/// and all its lines: a statement that reads an input, or a name made
/// from one, or that stands under a condition or a loop that does. A
/// truth that reads none is an example, true or false at every input
/// alike (`fee[100.0] eq 1.0` failing had been reported "at n = 0").
fn law_lines(body: &[Stmt], params: &[String]) -> (BTreeSet<usize>, BTreeSet<usize>) {
    fn reads_any(e: &Expr, names: &BTreeSet<String>) -> bool {
        let mut reads = BTreeSet::new();
        collect_reads_from_expr(e, &mut reads);
        reads.iter().any(|r| names.contains(r))
    }
    // the names an input flows into — by a value, or under a decision
    // the input makes — to a fixed point
    fn taint(body: &[Stmt], tainted: &mut BTreeSet<String>, under: bool) {
        for s in body {
            match s {
                Stmt::Assign { name, value } => {
                    if under || reads_any(value, tainted) {
                        tainted.insert(name.clone());
                    }
                }
                Stmt::MultiAssign { names, values } => {
                    if under || values.iter().any(|v| reads_any(v, tainted)) {
                        tainted.extend(names.iter().cloned());
                    }
                }
                Stmt::FieldAssign { object: Expr::Ident(n), value, .. } => {
                    if under || reads_any(value, tainted) {
                        tainted.insert(n.clone());
                    }
                }
                Stmt::IndexAssign { object: Expr::Ident(n), index, value } => {
                    if under || reads_any(index, tainted) || reads_any(value, tainted) {
                        tainted.insert(n.clone());
                    }
                }
                Stmt::For { var, iter, body } => {
                    let t = under || reads_any(iter, tainted);
                    if t {
                        tainted.insert(var.clone());
                    }
                    taint(body, tainted, t);
                }
                Stmt::While { condition, body } => taint(body, tainted, under || reads_any(condition, tainted)),
                Stmt::If { condition, then_body, else_body } => {
                    let t = under || reads_any(condition, tainted);
                    taint(then_body, tainted, t);
                    if let Some(eb) = else_body {
                        taint(eb, tainted, t);
                    }
                }
                _ => {}
            }
        }
    }
    fn mark(body: &[Stmt], tainted: &BTreeSet<String>, under: bool, line: &mut usize, laws: &mut BTreeSet<usize>, lines: &mut BTreeSet<usize>) {
        for s in body {
            match s {
                Stmt::Line(n) => {
                    *line = *n;
                    lines.insert(*n);
                }
                Stmt::If { condition, then_body, else_body } => {
                    let t = under || reads_any(condition, tainted);
                    if t {
                        laws.insert(*line);
                    }
                    mark(then_body, tainted, t, line, laws, lines);
                    if let Some(eb) = else_body {
                        mark(eb, tainted, t, line, laws, lines);
                    }
                }
                Stmt::While { condition: head, body } | Stmt::For { iter: head, body, .. } => {
                    let t = under || reads_any(head, tainted);
                    if t {
                        laws.insert(*line);
                    }
                    mark(body, tainted, t, line, laws, lines);
                }
                other => {
                    let mut reads = BTreeSet::new();
                    collect_reads_from_stmt(other, &mut reads);
                    if under || reads.iter().any(|r| tainted.contains(r)) {
                        laws.insert(*line);
                    }
                }
            }
        }
    }
    let mut tainted: BTreeSet<String> = params.iter().cloned().collect();
    loop {
        let before = tainted.len();
        taint(body, &mut tainted, false);
        if tainted.len() == before {
            break;
        }
    }
    let (mut laws, mut lines) = (BTreeSet::new(), BTreeSet::new());
    mark(body, &tainted, false, &mut 0, &mut laws, &mut lines);
    (laws, lines)
}

/// Whether a block's failure is named with its generated inputs: one at a
/// line that reads them (a law's), or one the block's lines do not place —
/// a stop inside a function it called, which an input may have reached. A
/// declaration that failed before the block ran, or a truth of the block
/// that reads no input, failed the same at every input.
fn reads_inputs(msg: &str, laws: &BTreeSet<usize>, lines: &BTreeSet<usize>) -> bool {
    if msg.starts_with("a declaration failed") {
        return false;
    }
    let line = msg.strip_prefix("line ").and_then(|r| r.split(':').next()).and_then(|n| n.trim().parse::<usize>().ok());
    line.is_none_or(|l| laws.contains(&l) || !lines.contains(&l))
}

// --- Layer 0: determinism contract ---

/// A pure fn must return identical results for identical inputs. This can
/// only fail when the purity classification or the runtime is wrong — which
/// is exactly why it's checked: it audits the machinery, free.
/// (The error-propagation contract is runtime-enforced in the interpreter,
/// so probing it here is vacuous — it becomes meaningful as a compiled-mode
/// contract, queued with the compiled test-runner milestone.)
pub fn run_determinism_probe(
    stmts: &[Stmt],
    pure_fns: &BTreeSet<String>,
    recursive_fns: &BTreeSet<String>,
) -> Vec<Issue> {
    let mut issues = Vec::new();
    // the program lowered once, as the edge cases' is; every probe runs on
    // a fresh walker
    let Some((program, registry)) = probe_program(stmts) else { return issues };
    for name in pure_fns {
        if recursive_fns.contains(name) {
            continue;
        }
        let Some(sig) = lowered_signature(&program, name) else { continue };
        if !can_generate_edge_cases(&sig)
            || sig.params.iter().any(|(_, ty)| matches!(ty, Ty::Unknown))
        {
            continue;
        }
        for combo in generate_input_combos(&sig).iter().take(2) {
            let mut it = crate::ir_interp::IrInterp::new(&registry, "check");
            it.load(&program);
            let a = it.call(name, combo.clone());
            let b = it.call(name, combo.clone());
            let (Ok(a), Ok(b)) = (a, b) else { continue };
            let (da, db) = (format!("{}", a.value), format!("{}", b.value));
            if da != db {
                issues.push(Issue::Nondeterministic {
                    func: name.clone(),
                    input_desc: format!("{} → {} then {}", format_call(name, combo), da, db),
                });
                break;
            }
        }
    }
    issues
}

// --- Blocking-in-a-handler analysis ---

/// For each event handler, a call path to a builtin that waits (the row's
/// `waits` kind: `sleep`, `input`, `shell`, a socket's `recv`): a handler
/// holds the session's other clicks until it ends (the asyncio-event-loop
/// bug class: slow work run directly on the loop). A view is no root: the
/// compiler refuses a view, or a function a view calls, that waits, reads
/// a file or queries, before the checker runs.
pub fn find_blocking_in_handlers(
    ctx: &TypeContext,
    fn_lines: &BTreeMap<String, usize>,
) -> Vec<Issue> {
    let mut call_graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, sig) in &ctx.functions {
        let mut callees = BTreeSet::new();
        collect_callees_from_stmts(&sig.body, &mut callees);
        call_graph.insert(name.clone(), callees);
    }

    // Fns scheduled via later[] are the sanctioned home for slow work —
    // they run off the loop, so they are never blocking roots even when
    // they are also referenced as handlers.
    let mut later_targets: BTreeSet<String> = BTreeSet::new();
    for sig in ctx.functions.values() {
        collect_later_target_names(&sig.body, &mut later_targets);
    }

    let roots: BTreeSet<&String> = ctx
        .view_handlers
        .iter()
        .filter(|r| !later_targets.contains(*r))
        .collect();
    let mut issues = Vec::new();
    for root in roots {
        let mut path = vec![root.clone()];
        let mut visited = BTreeSet::new();
        if let Some((builtin, chain)) =
            reach_blocking(root, &call_graph, &mut path, &mut visited)
        {
            issues.push(Issue::BlockingInHandler {
                handler: root.clone(),
                builtin,
                path: chain,
                line: fn_lines.get(root).copied().unwrap_or(0),
            });
        }
    }
    issues
}

/// Fn names appearing as later[f]/running[f] targets anywhere in a body.
fn collect_later_target_names(body: &[Stmt], out: &mut BTreeSet<String>) {
    fn walk(e: &Expr, out: &mut BTreeSet<String>) {
        if let Expr::Call { callee, args } = e {
            for target in crate::lower::deferred_targets(callee, args) {
                out.insert(target.to_string());
            }
            walk(callee, out);
            for a in args {
                walk(a, out);
            }
        } else if let Expr::BinOp { left, right, .. } = e {
            walk(left, out);
            walk(right, out);
        } else if let Expr::UnaryOp { expr, .. } = e {
            walk(expr, out);
        } else if let Expr::FieldAccess { object, .. } = e {
            walk(object, out);
        } else if let Expr::Array(items) = e {
            for i in items {
                walk(i, out);
            }
        } else if let Expr::Named { value, .. } = e {
            walk(value, out);
        }
    }
    for stmt in body {
        match stmt {
            Stmt::Assign { value, .. } => walk(value, out),
            Stmt::ExprStmt(e) => walk(e, out),
            Stmt::Return(Some(e)) => walk(e, out),
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                walk(condition, out);
                collect_later_target_names(then_body, out);
                if let Some(eb) = else_body {
                    collect_later_target_names(eb, out);
                }
            }
            Stmt::For { body, .. } | Stmt::While { body, .. } => {
                collect_later_target_names(body, out);
            }
            _ => {}
        }
    }
}

fn reach_blocking(
    fn_name: &str,
    call_graph: &BTreeMap<String, BTreeSet<String>>,
    path: &mut Vec<String>,
    visited: &mut BTreeSet<String>,
) -> Option<(String, Vec<String>)> {
    if !visited.insert(fn_name.to_string()) {
        return None;
    }
    let callees = call_graph.get(fn_name)?;
    for c in callees {
        if crate::table::waits(c) {
            let mut chain = path.clone();
            chain.push(c.clone());
            return Some((c.clone(), chain));
        }
    }
    for c in callees {
        if call_graph.contains_key(c) {
            path.push(c.clone());
            if let Some(found) = reach_blocking(c, call_graph, path, visited) {
                return Some(found);
            }
            path.pop();
        }
    }
    None
}

// --- Stale-snapshot analysis ---

/// Top-level variables holding query results are a snapshot of the database
/// at launch. A view or handler that reads one serves that snapshot forever —
/// the "stale coverage / stale prints" class. Refreshing the variable in any
/// handler clears the hazard; the blessed idiom is querying inside the view.
pub fn find_stale_snapshots(
    ctx: &TypeContext,
    top_level_stmts: &[Stmt],
    fn_lines: &BTreeMap<String, usize>,
) -> Vec<Issue> {
    // 1. Startup snapshots: top-level `x = …query[…]…`.
    let mut snapshots: BTreeMap<String, usize> = BTreeMap::new();
    let mut line = 0usize;
    for stmt in top_level_stmts {
        match stmt {
            Stmt::Line(n) => line = *n,
            Stmt::Assign { name, value } if expr_calls_query(value) => {
                snapshots.insert(name.clone(), line);
            }
            _ => {}
        }
    }
    if snapshots.is_empty() {
        return Vec::new();
    }

    // 2. A handler that re-queries the variable keeps it fresh — not a hazard.
    for handler in &ctx.view_handlers {
        if let Some(sig) = ctx.functions.get(handler) {
            let mut refreshed = BTreeSet::new();
            collect_query_assigns(&sig.body, &mut refreshed);
            for name in refreshed {
                snapshots.remove(&name);
            }
        }
    }

    // 3. Views/handlers reading a snapshot serve launch-time data. A view
    // registered in page[] is also collected as a handler — one root, one
    // finding.
    let mut issues = Vec::new();
    let roots: BTreeSet<&String> = ctx.views.iter().chain(ctx.view_handlers.iter()).collect();
    for root in roots {
        let Some(sig) = ctx.functions.get(root) else { continue };
        let mut reads = BTreeSet::new();
        collect_reads_from_stmts(&sig.body, &mut reads);
        for (var, source_line) in &snapshots {
            if reads.contains(var) {
                issues.push(Issue::StaleSnapshot {
                    view: root.clone(),
                    var: var.clone(),
                    source_line: *source_line,
                    line: fn_lines.get(root).copied().unwrap_or(0),
                });
            }
        }
    }
    issues
}

fn expr_calls_query(e: &Expr) -> bool {
    match e {
        Expr::Call { callee, args } => {
            let is_query = match callee.as_ref() {
                Expr::Ident(n) => n == "query",
                Expr::FieldAccess { object, field } => {
                    matches!(object.as_ref(), Expr::Ident(m) if m == "db") && field == "query"
                }
                _ => false,
            };
            is_query
                || args.iter().any(expr_calls_query)
                || expr_calls_query(callee)
        }
        Expr::BinOp { left, right, .. } => expr_calls_query(left) || expr_calls_query(right),
        Expr::UnaryOp { expr, .. } => expr_calls_query(expr),
        Expr::FieldAccess { object, .. } => expr_calls_query(object),
        Expr::Array(items) => items.iter().any(expr_calls_query),
        Expr::Named { value, .. } => expr_calls_query(value),
        _ => false,
    }
}

fn collect_query_assigns(body: &[Stmt], out: &mut BTreeSet<String>) {
    for stmt in body {
        match stmt {
            Stmt::Assign { name, value } if expr_calls_query(value) => {
                out.insert(name.clone());
            }
            Stmt::If {
                then_body,
                else_body,
                ..
            } => {
                collect_query_assigns(then_body, out);
                if let Some(eb) = else_body {
                    collect_query_assigns(eb, out);
                }
            }
            Stmt::For { body, .. } | Stmt::While { body, .. } => {
                collect_query_assigns(body, out);
            }
            _ => {}
        }
    }
}

// --- Style-token check: css/app.css may override --crow-* tokens; a
// typo'd token fails silently (everything renders, slightly wrong), so
// unknown names get a did-you-mean. ---

pub const STYLE_TOKENS: &[&str] = &[
    "--crow-bg", "--crow-surface", "--crow-text", "--crow-muted",
    "--crow-border", "--crow-accent", "--crow-up", "--crow-down",
    "--crow-series-2", "--crow-series-3", "--crow-series-4", "--crow-series-5", "--crow-series-6",
];

pub fn check_style_tokens(css_path: &str) -> Vec<(String, String)> {
    let Ok(css) = std::fs::read_to_string(css_path) else {
        return vec![];
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let bytes = css.as_bytes();
    let mut i = 0;
    while let Some(pos) = css[i..].find("--crow-") {
        let start = i + pos;
        let mut end = start;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-')
        {
            end += 1;
        }
        let name = &css[start..end];
        i = end;
        if STYLE_TOKENS.contains(&name) || !seen.insert(name.to_string()) {
            continue;
        }
        let suggestion = STYLE_TOKENS
            .iter()
            .min_by_key(|t| crate::db_check::catalog::levenshtein(name, t))
            .filter(|t| crate::db_check::catalog::levenshtein(name, t) <= 3)
            .map(|t| t.to_string())
            .unwrap_or_default();
        out.push((name.to_string(), suggestion));
    }
    out
}

// --- Unguarded-staleness analysis (F-2's static half) ---

/// A value read from the outside world (query, read, fetch…) that flows —
/// directly or through computation — into a decision, with no freshness
/// guard anywhere. This is the propagation the runtime deliberately does
/// not carry: capture lives on the read, the checker traces the flow.
pub fn find_unguarded_staleness(stmts: &[Stmt]) -> Vec<Issue> {
    // (the readers are the table's — a second list here had lacked env,
    // shell and request)
    fn calls_reader(e: &Expr) -> bool {
        match e {
            Expr::Call { callee, args } => {
                let named = match callee.as_ref() {
                    Expr::Ident(n) => crate::table::stamps(n),
                    Expr::FieldAccess { field, .. } => crate::table::stamps(field),
                    _ => false,
                };
                named || args.iter().any(calls_reader)
            }
            Expr::BinOp { left, right, .. } => calls_reader(left) || calls_reader(right),
            Expr::FieldAccess { object, .. } => calls_reader(object),
            _ => false,
        }
    }

    // Guarded once anywhere in the file = guarded (conservative: one guard
    // is evidence the author is thinking about freshness).
    let mut guarded: BTreeSet<String> = BTreeSet::new();
    fn collect_guards(stmts: &[Stmt], out: &mut BTreeSet<String>) {
        fn walk(e: &Expr, out: &mut BTreeSet<String>) {
            if let Expr::Call { callee, args } = e {
                if matches!(callee.as_ref(), Expr::Ident(n) if n == "captured") {
                    if let Some(Expr::Ident(v)) = args.first() {
                        out.insert(v.clone());
                    }
                }
                for a in args {
                    walk(a, out);
                }
            } else if let Expr::BinOp { left, right, .. } = e {
                walk(left, out);
                walk(right, out);
            } else if let Expr::UnaryOp { expr, .. } = e {
                walk(expr, out);
            } else if let Expr::FieldAccess { object, .. } = e {
                walk(object, out);
            }
        }
        for st in stmts {
            match st {
                Stmt::Assign { value, .. } => walk(value, out),
                Stmt::ExprStmt(e) | Stmt::Return(Some(e)) => walk(e, out),
                Stmt::If { condition, then_body, else_body, .. } => {
                    walk(condition, out);
                    collect_guards(then_body, out);
                    if let Some(eb) = else_body {
                        collect_guards(eb, out);
                    }
                }
                Stmt::For { body, .. } | Stmt::While { body, .. } => collect_guards(body, out),
                Stmt::FnDecl { body, .. } => collect_guards(body, out),
                _ => {}
            }
        }
    }
    collect_guards(stmts, &mut guarded);

    // Reader-derived variables, and the decisions that use them.
    // name → (line of the read, root reader variable)
    let mut derived: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut issues = Vec::new();
    let mut line = 0usize;
    let mut reported: BTreeSet<String> = BTreeSet::new();
    fn scan(
        stmts: &[Stmt],
        line: &mut usize,
        derived: &mut BTreeMap<String, (usize, String)>,
        guarded: &BTreeSet<String>,
        reported: &mut BTreeSet<String>,
        issues: &mut Vec<Issue>,
    ) {
        for st in stmts {
            match st {
                Stmt::Line(n) => *line = *n,
                Stmt::Assign { name, value } => {
                    if calls_reader(value) {
                        derived.insert(name.clone(), (*line, name.clone()));
                    } else {
                        // Flows onward: a value computed from a reader value
                        // is still reader-derived (what the runtime drops).
                        let mut reads = BTreeSet::new();
                        collect_reads_from_stmts(
                            std::slice::from_ref(&Stmt::ExprStmt(value.clone())),
                            &mut reads,
                        );
                        if let Some(src) = reads.iter().find_map(|r| derived.get(r).cloned()) {
                            derived.insert(name.clone(), src);
                        }
                    }
                }
                Stmt::If { condition, then_body, else_body, .. } => {
                    let mut reads = BTreeSet::new();
                    collect_reads_from_stmts(
                        std::slice::from_ref(&Stmt::ExprStmt(condition.clone())),
                        &mut reads,
                    );
                    for r in &reads {
                        if let Some((read_line, root)) = derived.get(r) {
                            // A guard anywhere on the root read covers every
                            // value derived from it.
                            if !guarded.contains(r)
                                && !guarded.contains(root)
                                && reported.insert(root.clone())
                            {
                                issues.push(Issue::UnguardedStaleness {
                                    var: r.clone(),
                                    root: root.clone(),
                                    read_line: *read_line,
                                    decision_line: *line,
                                });
                            }
                        }
                    }
                    scan(then_body, line, derived, guarded, reported, issues);
                    if let Some(eb) = else_body {
                        scan(eb, line, derived, guarded, reported, issues);
                    }
                }
                Stmt::For { body, .. } | Stmt::While { body, .. } => {
                    scan(body, line, derived, guarded, reported, issues)
                }
                _ => {}
            }
        }
    }
    scan(stmts, &mut line, &mut derived, &guarded, &mut reported, &mut issues);
    issues
}

// --- Stale-loop-read analysis ---

/// A top-level `while` loop that sleeps is a poll loop. Reading a query
/// result captured before the loop means every iteration decides on
/// launch-time data (the stale-prints class).
pub fn find_stale_loop_reads(top_level_stmts: &[Stmt]) -> Vec<Issue> {
    // Startup snapshots, as in find_stale_snapshots.
    let mut snapshots: BTreeMap<String, usize> = BTreeMap::new();
    let mut line = 0usize;
    let mut issues = Vec::new();
    for stmt in top_level_stmts {
        match stmt {
            Stmt::Line(n) => line = *n,
            Stmt::Assign { name, value } if expr_calls_query(value) => {
                snapshots.insert(name.clone(), line);
            }
            Stmt::While { body, .. } => {
                let mut callees = BTreeSet::new();
                collect_callees_from_stmts(body, &mut callees);
                if !callees.contains("sleep") {
                    continue; // not a poll loop
                }
                let mut refreshed = BTreeSet::new();
                collect_query_assigns(body, &mut refreshed);
                let mut reads = BTreeSet::new();
                collect_reads_from_stmts(body, &mut reads);
                for (var, source_line) in &snapshots {
                    if reads.contains(var) && !refreshed.contains(var) {
                        issues.push(Issue::StaleLoopRead {
                            var: var.clone(),
                            source_line: *source_line,
                            line,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    issues
}

// --- Purity analysis ---

/// Returns the set of function names that are pure.
/// Functions that read reactive state: views, handlers and derivations,
/// and every function they call — the closure the validator exempts from
/// function-scope isolation. Their fact reads are not undefined names,
/// their fact writes are the point, and they are exercised by rendering,
/// never by synthetic inputs.
pub fn reactive_readers(ctx: &TypeContext) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = ctx.views.iter()
        .chain(ctx.view_handlers.iter())
        .chain(ctx.derives.iter())
        .cloned()
        .collect();
    let fns: BTreeMap<String, Vec<Stmt>> = ctx.functions.iter().map(|(n, s)| (n.clone(), s.body.clone())).collect();
    for root in out.clone() {
        if let Some(body) = fns.get(&root) {
            out.extend(crate::derive::called_fns(body, &fns));
        }
    }
    // a specialisation of a reactive function (`jump·1`, typed for one
    // call site) is the same function
    let clones: Vec<String> = fns.keys()
        .filter(|n| crate::ir::is_copy(n) && out.contains(crate::ir::copy_base(n)))
        .cloned()
        .collect();
    out.extend(clones);
    out
}

/// The names a body reaches: every function and builtin it calls, where a
/// string writes the call too (`'gone: `rm[path]`'`); a module's called by
/// the module's name (`db.connect[…]`), by its own; and a function of the
/// program handed as a value to what calls it (`any[xs, noisy]`). The
/// probes run what reaches nothing outside the program, on inputs of their
/// own making: a call missed here is one they make. (`crow check` had
/// opened a database at `connect['a']`, written files named after the
/// inputs, and ended without a word where a string held `exit[code]`.)
fn reached(body: &[Stmt], ctx: &TypeContext, out: &mut BTreeSet<String>) {
    let module = |m: &str| ctx.bare_modules.contains(m) || ctx.module_aliases.contains_key(m) || ctx.registry.is_loaded(m);
    each_expr_and_piece(body, &mut |e| match e {
        Expr::Ident(n) if ctx.functions.contains_key(n) => {
            out.insert(n.clone());
        }
        Expr::Call { callee, args } => match callee.as_ref() {
            Expr::Ident(n) => {
                out.insert(n.clone());
                // a password hash is salted with fresh random bytes, so
                // `hash[x, 'password']` — or an algorithm only named at run
                // time — draws as rand does
                if n == "hash" && !matches!(args.get(1), Some(Expr::Str(a)) if a != "password") {
                    out.insert("rand".to_string());
                }
            }
            Expr::FieldAccess { object, field } => {
                if let Expr::Ident(m) = object.as_ref()
                    && module(m)
                {
                    out.insert(format!("{}.{}", m, field));
                }
            }
            _ => {}
        },
        _ => {}
    });
}

/// Every expression of the statements (`type_infer::each_expr`), and those
/// in the pieces of their texts: what `'gone: `rm[path]`'` writes is called
/// as any call is.
fn each_expr_and_piece(body: &[Stmt], f: &mut dyn FnMut(&Expr)) {
    let mut pieces: Vec<Stmt> = Vec::new();
    crate::type_infer::each_expr(body, None, &mut |e, _| {
        if let Expr::Str(s) = e {
            pieces.extend(crate::derive::interpolation_exprs(s).into_iter().map(Stmt::ExprStmt));
        }
        f(e);
    });
    if !pieces.is_empty() {
        each_expr_and_piece(&pieces, f);
    }
}

/// Each function's `reached`, by its name.
fn reach_graph(ctx: &TypeContext) -> BTreeMap<String, BTreeSet<String>> {
    ctx.functions
        .iter()
        .map(|(name, sig)| {
            let mut names = BTreeSet::new();
            reached(&sig.body, ctx, &mut names);
            (name.clone(), names)
        })
        .collect()
}

pub fn find_pure_functions(ctx: &TypeContext) -> BTreeSet<String> {
    let mut impure: BTreeSet<String> = BTreeSet::new();
    let call_graph = reach_graph(ctx);
    for (name, callees) in &call_graph {
        for c in callees {
            if impure_builtin(c, ctx) {
                impure.insert(name.clone());
                break;
            }
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for (name, callees) in &call_graph {
            if impure.contains(name) { continue; }
            for c in callees {
                if impure.contains(c) {
                    impure.insert(name.clone());
                    changed = true;
                    break;
                }
            }
        }
    }
    let all: BTreeSet<String> = ctx.functions.keys().cloned().collect();
    all.difference(&impure).cloned().collect()
}

/// Detect functions that are recursive (directly or indirectly via the call graph).
pub fn find_recursive_functions(ctx: &TypeContext) -> BTreeSet<String> {
    let call_graph = reach_graph(ctx);
    let mut recursive = BTreeSet::new();
    for name in ctx.functions.keys() {
        if is_reachable(name, name, &call_graph, &mut BTreeSet::new()) {
            recursive.insert(name.clone());
        }
    }
    recursive
}

/// Check if `target` is reachable from `current` in the call graph.
fn is_reachable(
    target: &str,
    current: &str,
    graph: &BTreeMap<String, BTreeSet<String>>,
    visited: &mut BTreeSet<String>,
) -> bool {
    if !visited.insert(current.to_string()) { return false; }
    if let Some(callees) = graph.get(current) {
        for callee in callees {
            if callee == target { return true; }
            if is_reachable(target, callee, graph, visited) { return true; }
        }
    }
    false
}

fn collect_callees_from_stmts(stmts: &[Stmt], callees: &mut BTreeSet<String>) {
    for stmt in stmts { collect_callees_from_stmt(stmt, callees); }
}

fn collect_callees_from_stmt(stmt: &Stmt, callees: &mut BTreeSet<String>) {
    match stmt {
        Stmt::Assign { value, .. } => collect_callees_from_expr(value, callees),
        Stmt::MultiAssign { values, .. } => {
            for v in values { collect_callees_from_expr(v, callees); }
        }
        Stmt::FnDecl { body, .. } => collect_callees_from_stmts(body, callees),
        Stmt::Return(Some(e)) => collect_callees_from_expr(e, callees),
        Stmt::Return(None) | Stmt::Break | Stmt::Continue => {}
        Stmt::ExprStmt(e) => collect_callees_from_expr(e, callees),
        Stmt::If { condition, then_body, else_body } => {
            collect_callees_from_expr(condition, callees);
            collect_callees_from_stmts(then_body, callees);
            if let Some(eb) = else_body { collect_callees_from_stmts(eb, callees); }
        }
        Stmt::For { iter, body, .. } => {
            collect_callees_from_expr(iter, callees);
            collect_callees_from_stmts(body, callees);
        }
        Stmt::While { condition, body } => {
            collect_callees_from_expr(condition, callees);
            collect_callees_from_stmts(body, callees);
        }
        Stmt::FieldAssign { object, value, .. } => {
            collect_callees_from_expr(object, callees);
            collect_callees_from_expr(value, callees);
        }
        Stmt::IndexAssign { object, index, value } => {
            collect_callees_from_expr(object, callees);
            collect_callees_from_expr(index, callees);
            collect_callees_from_expr(value, callees);
        }
        _ => {}
    }
}

fn collect_callees_from_expr(expr: &Expr, callees: &mut BTreeSet<String>) {
    match expr {
        Expr::Call { callee, args } => {
            if let Expr::Ident(name) = callee.as_ref() {
                callees.insert(name.clone());
            }
            collect_callees_from_expr(callee, callees);
            for a in args { collect_callees_from_expr(a, callees); }
        }
        // (a call a string writes, and one a named argument is given)
        Expr::Str(s) if s.contains('`') => {
            for e in crate::derive::interpolation_exprs(s) { collect_callees_from_expr(&e, callees); }
        }
        Expr::Named { value, .. } => collect_callees_from_expr(value, callees),
        Expr::BinOp { left, right, .. } => {
            collect_callees_from_expr(left, callees);
            collect_callees_from_expr(right, callees);
        }
        Expr::UnaryOp { expr: e, .. } => collect_callees_from_expr(e, callees),
        Expr::FieldAccess { object, .. } => collect_callees_from_expr(object, callees),
        Expr::Array(items) => { for i in items { collect_callees_from_expr(i, callees); } }
        Expr::Map(pairs) => {
            for (k, v) in pairs {
                collect_callees_from_expr(k, callees);
                collect_callees_from_expr(v, callees);
            }
        }
        Expr::ForExpr { iter, body, .. } => {
            collect_callees_from_expr(iter, callees);
            collect_callees_from_stmts(body, callees);
        }
        _ => {}
    }
}

// --- Static checks ---

/// Find unused variables within a function body. A name beginning with
/// `_` is kept unread on purpose (`_kept = rm[tmp]` holds a failure it
/// ignores; spec, a value that can fail, dropped by its line).
fn find_unused_vars_in_fn(
    name: &str, params: &[String], body: &[Stmt], extra_reads: &BTreeSet<String>,
) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut assigned: Vec<(String, usize)> = Vec::new();
    let mut read: BTreeSet<String> = extra_reads.clone();
    collect_reads_from_stmts(body, &mut read);
    for p in params {
        if !read.contains(p) && !p.starts_with('_') {
            issues.push(Issue::UnusedVariable {
                func: name.to_string(), var: p.clone(), line: 0,
            });
        }
    }
    collect_assigns_from_stmts(body, &mut assigned);
    for (var, line) in &assigned {
        if !read.contains(var) && !var.starts_with('_') {
            issues.push(Issue::UnusedVariable {
                func: name.to_string(), var: var.clone(), line: *line,
            });
        }
    }
    issues
}

fn collect_reads_from_stmts(stmts: &[Stmt], reads: &mut BTreeSet<String>) {
    for s in stmts { collect_reads_from_stmt(s, reads); }
}

fn collect_reads_from_stmt(stmt: &Stmt, reads: &mut BTreeSet<String>) {
    match stmt {
        Stmt::Assign { value, .. } => collect_reads_from_expr(value, reads),
        Stmt::MultiAssign { values, .. } => {
            for v in values { collect_reads_from_expr(v, reads); }
        }
        Stmt::FnDecl { body, .. } => collect_reads_from_stmts(body, reads),
        Stmt::Return(Some(e)) => collect_reads_from_expr(e, reads),
        Stmt::ExprStmt(e) => collect_reads_from_expr(e, reads),
        Stmt::If { condition, then_body, else_body } => {
            collect_reads_from_expr(condition, reads);
            collect_reads_from_stmts(then_body, reads);
            if let Some(eb) = else_body { collect_reads_from_stmts(eb, reads); }
        }
        Stmt::For { iter, body, .. } => {
            collect_reads_from_expr(iter, reads);
            collect_reads_from_stmts(body, reads);
        }
        Stmt::While { condition, body } => {
            collect_reads_from_expr(condition, reads);
            collect_reads_from_stmts(body, reads);
        }
        Stmt::FieldAssign { object, value, .. } => {
            collect_reads_from_expr(object, reads);
            collect_reads_from_expr(value, reads);
        }
        Stmt::IndexAssign { object, index, value } => {
            collect_reads_from_expr(object, reads);
            collect_reads_from_expr(index, reads);
            collect_reads_from_expr(value, reads);
        }
        _ => {}
    }
}

fn collect_reads_from_expr(expr: &Expr, reads: &mut BTreeSet<String>) {
    match expr {
        Expr::Ident(name) => { reads.insert(name.clone()); }
        Expr::Str(s) => {
            // Extract reads from string interpolation: '{x.ok}' reads x
            for name in crate::parallel::str_interpolation_reads(s) {
                reads.insert(name);
            }
        }
        Expr::BinOp { left, right, .. } => {
            collect_reads_from_expr(left, reads);
            collect_reads_from_expr(right, reads);
        }
        Expr::UnaryOp { expr: e, .. } => collect_reads_from_expr(e, reads),
        Expr::Call { callee, args } => {
            collect_reads_from_expr(callee, reads);
            for a in args { collect_reads_from_expr(a, reads); }
        }
        Expr::FieldAccess { object, .. } => collect_reads_from_expr(object, reads),
        Expr::Array(items) => { for i in items { collect_reads_from_expr(i, reads); } }
        Expr::Map(pairs) => {
            for (k, v) in pairs {
                collect_reads_from_expr(k, reads);
                collect_reads_from_expr(v, reads);
            }
        }
        Expr::ForExpr { iter, body, .. } => {
            collect_reads_from_expr(iter, reads);
            collect_reads_from_stmts(body, reads);
        }
        // a named argument reads its value: disabled = starting, open = ending
        Expr::Named { value, .. } => collect_reads_from_expr(value, reads),
        _ => {}
    }
}

fn collect_assigns_from_stmts(stmts: &[Stmt], assigns: &mut Vec<(String, usize)>) {
    let mut current_line = 0;
    for s in stmts {
        if let Stmt::Line(n) = s { current_line = *n; }
        if let Stmt::Assign { name, .. } = s { assigns.push((name.clone(), current_line)); }
        if let Stmt::MultiAssign { names, .. } = s {
            for n in names { assigns.push((n.clone(), current_line)); }
        }
    }
}

/// Find unreachable code after return statements.
fn find_unreachable_code(name: &str, body: &[Stmt]) -> Vec<Issue> {
    let mut issues = Vec::new();
    check_unreachable(name, body, &mut issues);
    issues
}

fn check_unreachable(name: &str, stmts: &[Stmt], issues: &mut Vec<Issue>) {
    let mut current_line = 0;
    let mut seen_return = false;
    for stmt in stmts {
        if let Stmt::Line(n) = stmt { current_line = *n; continue; }
        if seen_return {
            if matches!(stmt, Stmt::Line(_)) { continue; }
            issues.push(Issue::UnreachableCode {
                func: name.to_string(), line: current_line,
                detail: "code after return can never execute".to_string(),
            });
            return;
        }
        if matches!(stmt, Stmt::Return(_)) { seen_return = true; }
        match stmt {
            Stmt::If { then_body, else_body, .. } => {
                check_unreachable(name, then_body, issues);
                if let Some(eb) = else_body { check_unreachable(name, eb, issues); }
            }
            Stmt::For { body, .. } | Stmt::While { body, .. } => {
                check_unreachable(name, body, issues);
            }
            _ => {}
        }
    }
}

/// Find undefined variable references in a function body.
/// A variable is undefined if it is read but not a parameter, not assigned before use,
/// not a builtin, and not a user-defined function or struct name.
/// A program's declarations — the boundary tests and probes see: its
/// functions, structs, imports and derivations, and the top-level values
/// that are declarations too (a literal default, a connection, a mailer);
/// never top-level code, which could do something.
/// The program's top-level values its declarations leave out: what a test
/// cannot see, named in the refusal of a test that reads one.
pub(crate) fn left_out_of(stmts: &[Stmt], decls: &[Stmt]) -> BTreeSet<String> {
    let kept: BTreeSet<&str> = decls.iter().filter_map(|s| if let Stmt::Assign { name, .. } = s { Some(name.as_str()) } else { None }).collect();
    stmts.iter().filter_map(|s| if let Stmt::Assign { name, .. } = s { Some(name) } else { None }).filter(|n| !kept.contains(n.as_str())).cloned().collect()
}

pub(crate) fn declarations(stmts: &[Stmt]) -> Vec<Stmt> {
    declarations_from(stmts).into_iter().map(|(_, s)| s).collect()
}

/// Which top-level statements `declarations` keeps, by index into `stmts`
/// — decided over the whole program, as a computed fact's keeping reads
/// the program's functions, its `use` lines and the facts kept before it.
/// The compiled test program (`crow test --compiled`) keeps these: asked
/// one statement at a time, a computed fact had found no function, no
/// `use ui` and no fact before it, and was dropped there though the
/// interpreted test kept it (`undefined variable 'd'`).
pub(crate) fn declared_indices(stmts: &[Stmt]) -> BTreeSet<usize> {
    declarations_from(stmts).into_iter().map(|(i, _)| i).collect()
}

fn declarations_from(stmts: &[Stmt]) -> Vec<(usize, Stmt)> {
    // Declarations only — the boundary: tests see what callers see. Literal
    // top-level assigns ride along: they are reactive-state defaults, which
    // app[]-harness scenarios read and handlers write.
    fn is_literal(e: &Expr) -> bool {
        match e {
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) => true,
            // a negative number is a literal too (`low = -1.0`): a fact
            // with one had been left out of what the harness sets, and a
            // derivation reading it found no such name
            Expr::UnaryOp { op: UnaryOp::Neg, expr } => matches!(expr.as_ref(), Expr::Int(_) | Expr::Float(_)),
            Expr::Array(items) => items.iter().all(is_literal),
            // a default built from literals by a constructor — map[...] (a
            // set[] chain after lowering), frame.new[] (a chain of column
            // writes after lowering), and a
            // moment of literals (`moment[0.0]`, `moment['2026-01-01']`,
            // `moment[2026, 7, 14, tz = …]`) — is a literal too
            Expr::Call { callee, args } => {
                let name = match callee.as_ref() {
                    Expr::Ident(n) => n.as_str(),
                    Expr::FieldAccess { object, field } if matches!(object.as_ref(), Expr::Ident(m) if m == "frame") => field.as_str(),
                    _ => return false,
                };
                matches!(name, "map" | "set" | "new" | "__set_col" | "moment") && args.iter().all(is_literal)
            }
            // `map[launch = 'VWAP Launch']` as it is written, before its
            // named arguments become a set[] chain
            Expr::Named { value, .. } => is_literal(value),
            _ => false,
        }
    }
    // A connection is a declaration of a resource, not a computation: a
    // handler or a derivation that reads through it needs it to exist for
    // app[] to run at all, exactly as it does for the served page. A
    // mailer is one too: making it sends nothing.
    fn is_connect(e: &Expr) -> bool {
        match e {
            Expr::Call { callee, .. } => match callee.as_ref() {
                Expr::Ident(n) => n == "connect" || n == "smtp",
                Expr::FieldAccess { object, field } => field == "connect" && matches!(object.as_ref(), Expr::Ident(m) if m == "db"),
                _ => false,
            },
            _ => false,
        }
    }
    // In a program that holds state (a ui program, or a web program that
    // derives), a fact's value computed from what reads alone — another
    // fact, an item of a map, a function of the program's (`a = pick[m,
    // 'x', '5']`) — is its declaration too, as the served page runs it:
    // every session starts from it (spec, A fact gets one value at the top
    // level). A script's computed values stay top-level code. Left out, a handler that wrote the fact found no such
    // name in a test's session (`undefined variable 'a'`), though the
    // served page had it; finchdash's guardrails, filled from what the
    // project keeps. One that reaches further — writes a file or a table,
    // asks the network, says something — is top-level code, and a test
    // still never runs it; nor one that reads a value left out.
    let fns: BTreeMap<&str, &[Stmt]> = stmts.iter().filter_map(|s| if let Stmt::FnDecl { name, body, .. } = s { Some((name.as_str(), body.as_slice())) } else { None }).collect();
    let top: BTreeSet<&str> = stmts
        .iter()
        .flat_map(|s| match s {
            Stmt::Assign { name, .. } => std::slice::from_ref(name),
            Stmt::MultiAssign { names, .. } => names.as_slice(),
            _ => &[],
        })
        .map(|n| n.as_str())
        .collect();
    let uses = |m: &dyn Fn(&str) -> bool| stmts.iter().any(|s| matches!(s, Stmt::Use { path, .. } if m(path)));
    let holds_state = uses(&|p| p == "ui" || p == "web.ui") || (uses(&|p| p == "web" || p.starts_with("web.")) && stmts.iter().any(|s| matches!(s, Stmt::Derive { .. })));
    let mut kept: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for (i, s) in stmts.iter().enumerate() {
        let keep = match s {
            Stmt::FnDecl { .. } | Stmt::StructDecl { .. } | Stmt::Use { .. } => true,
            // a derivation is a declaration: what a value is, from what
            Stmt::Derive { .. } => true,
            Stmt::Assign { name, value } => {
                let declared = !reads_left_out(value, &top, &kept);
                let mut pieces = false;
                each_expr_and_piece(&[Stmt::ExprStmt(value.clone())], &mut |e| pieces |= matches!(e, Expr::Str(s) if s.contains('`')));
                // (a text with pieces of code is computed as its pieces
                // are, however plain it looks: one that writes a file, or
                // reads a value left out, is left out as a call is)
                let keep = (is_literal(value) && !pieces) || (declared && (is_connect(value) || ((is_literal(value) || holds_state) && reads_only(value, &fns))));
                if keep {
                    kept.insert(name.clone());
                }
                keep
            }
            // a page's init is a handler a test's session runs (`app[view,
            // init = f]`), as the served page's does: the page is kept for
            // that wiring — its path and view, its init, not its address's
            // facts, which a test sets itself — and registering it serves
            // nothing in a test. Left out, an init a test did not name was
            // a function writing facts it cannot see.
            Stmt::ExprStmt(Expr::Call { callee, args }) if matches!(callee.as_ref(), Expr::Ident(n) if n == "page") => {
                if let Some(init) = args.iter().find(|a| matches!(a, Expr::Named { name, .. } if name == "init")) {
                    let positional: Vec<Expr> = args.iter().take_while(|a| !matches!(a, Expr::Named { .. })).take(2).cloned().collect();
                    let mut kept_args = positional;
                    kept_args.extend(args.iter().filter(|a| matches!(a, Expr::Named { name, .. } if name == "view" || name == "path")).cloned());
                    kept_args.push(init.clone());
                    out.push((i, Stmt::ExprStmt(Expr::Call { callee: callee.clone(), args: kept_args })));
                }
                false
            }
            _ => false,
        };
        if keep {
            out.push((i, s.clone()));
        }
    }
    out
}

/// Whether a top-level value reads one the declarations leave out: a name
/// the top level sets that is not among those `kept` before it.
fn reads_left_out(value: &Expr, top: &BTreeSet<&str>, kept: &BTreeSet<String>) -> bool {
    let mut left = false;
    each_expr_and_piece(&[Stmt::ExprStmt(value.clone())], &mut |e| left |= matches!(e, Expr::Ident(n) if top.contains(n.as_str()) && !kept.contains(n)));
    left
}

/// Whether a top-level value reaches nothing but reads, through the
/// functions of the program it calls or hands on, at any depth.
fn reads_only(value: &Expr, fns: &BTreeMap<&str, &[Stmt]>) -> bool {
    use crate::effects::Effect;
    // (a request is a read as often as not — Magpie reads a folder served
    // over HTTP with one — and the served page makes it as it starts; what
    // the process holds is the program's own, a cache a read keeps)
    let reads = |kinds: Vec<Effect>| kinds.iter().all(|k| matches!(k, Effect::Files | Effect::DbRead | Effect::Network | Effect::Clock | Effect::Random | Effect::Process | Effect::Memory | Effect::MemoryWrite));
    let mut ok = true;
    let mut todo: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let look = |stmts: &[Stmt], ok: &mut bool, todo: &mut Vec<String>| {
        each_expr_and_piece(stmts, &mut |e| match e {
            // (called, or handed to what calls it: `any[rows, big]`)
            Expr::Ident(n) if fns.contains_key(n.as_str()) => todo.push(n.clone()),
            Expr::Call { callee, .. } => match callee.as_ref() {
                Expr::Ident(n) if fns.contains_key(n.as_str()) => {}
                // (a row, or an item of a value: `m[k]` is written as a call)
                Expr::Ident(n) => *ok &= reads(crate::table::effects_of(n)),
                Expr::FieldAccess { object, field } => match object.as_ref() {
                    Expr::Ident(m) if fns.contains_key(format!("{}.{}", m, field).as_str()) => todo.push(format!("{}.{}", m, field)),
                    // (a module's row, or one it lacks; else an item of a
                    // value's field, `s.settings[k]`: a part's function
                    // is called by its whole name)
                    Expr::Ident(m) if crate::table::ROWS.iter().any(|r| r.module == m.as_str()) => *ok &= crate::table::rows_named_in(m, field).next().is_some() && reads(crate::table::effects_of_in(m, field)),
                    _ => {}
                },
                // (an item of what an expression answers)
                _ => {}
            },
            _ => {}
        });
    };
    look(&[Stmt::ExprStmt(value.clone())], &mut ok, &mut todo);
    while ok {
        let Some(f) = todo.pop() else { break };
        if !seen.insert(f.clone()) {
            continue;
        }
        if let Some(body) = fns.get(f.as_str()) {
            look(body, &mut ok, &mut todo);
        }
    }
    ok
}

/// Full stdlib export vocabulary, built once — keeps the undefined-variable
/// check in agreement with what the registry actually provides (db, frame,
/// web, …) instead of the frozen BUILTINS list.
fn stdlib_names() -> &'static BTreeSet<String> {
    static NAMES: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: BTreeSet<String> = crate::modules::ModuleRegistry::with_stdlib().all_function_names().into_iter().map(|s| s.to_string()).collect();
        names.extend(crate::modules::every_module_function());
        // every module's constants, as the lowering counts them defined
        // beside its functions (`const_names`): `nan`, `inf`, `pi` and `e`
        // read under `use math` had each been reported as an undefined
        // variable, though both modes and every build run them (Myna's
        // room, Kite's candles)
        names.extend(crate::modules::every_module_constant());
        // every module's rows, an internal one's included: a package may
        // import `sys`, which the registry leaves out of what it offers a
        // program (Magpie's `frame_of_json` and `byte` had been reported as
        // undefined variables by every `crow check` of a program using it)
        names.extend(crate::table::ROWS.iter().map(|r| r.name).filter(|n| !n.starts_with("__")).map(str::to_string));
        names
    })
}

fn find_undefined_vars_in_fn(
    name: &str, params: &[String], body: &[Stmt], ctx: &TypeContext, top_names: &BTreeSet<String>,
) -> Vec<Issue> {
    let mut defined: BTreeSet<String> = BTreeSet::new();
    // Parameters are defined
    for p in params { defined.insert(p.clone()); }
    // Builtins are defined — the static list plus everything the module
    // registry provides (db/web/frame/... exports) and, in views/handlers,
    // the HTML element vocabulary.
    for b in crate::lower_ir::BUILTINS.iter() { defined.insert(b.to_string()); }
    for b in stdlib_names() { defined.insert(b.clone()); }
    if reactive_readers(ctx).contains(name) {
        // the signed-in reader, where the gate lets a web program read it
        if ctx.bare_modules.iter().any(|m| m == "web" || m.starts_with("web.")) {
            defined.insert("reader".to_string());
        }
        for el in crate::lower::UI_ELEMENTS {
            defined.insert(el.to_string());
        }
        // Live elements the Rust backend handles outside the core list.
        for live in ["field", "slider", "checkbox", "toggle", "radio", "tabs", "select", "progress", "icon"] {
            defined.insert(live.to_string());
        }
        defined.insert("chart".to_string());
        // Reactive state is the sanctioned channel: views and handlers read
        // top-level variables (the function-scope isolation exemption).
        for v in ctx.vars.keys() {
            defined.insert(v.clone());
        }
        // (a top-level assignment is one whatever inference made of its
        // value: a map literal of several entries had no entry in `vars`,
        // and a handler reading it was told it used an undefined name)
        for v in top_names {
            defined.insert(v.clone());
        }
    }
    // Imported module prefixes and aliases are readable names (db.connect)
    for m in &ctx.bare_modules { defined.insert(m.clone()); }
    for a in ctx.module_aliases.keys() { defined.insert(a.clone()); }
    // User-defined functions and structs are defined (global scope)
    for fname in ctx.functions.keys() { defined.insert(fname.clone()); }
    for sname in ctx.structs.keys() { defined.insert(sname.clone()); }
    // Boolean literals that parse as identifiers
    defined.insert("true".to_string());
    defined.insert("false".to_string());

    let mut issues = Vec::new();
    collect_undefined_in_stmts(name, body, &defined, &mut issues);
    issues
}

/// Walk statements, tracking local assignments and flagging undefined reads.
fn collect_undefined_in_stmts(
    func: &str, stmts: &[Stmt], outer_defined: &BTreeSet<String>, issues: &mut Vec<Issue>,
) {
    let mut defined = outer_defined.clone();
    let mut current_line = 0usize;
    for stmt in stmts {
        if let Stmt::Line(n) = stmt { current_line = *n; continue; }
        match stmt {
            Stmt::Assign { name, value, .. } => {
                // Check value for undefined reads before adding name to scope
                collect_undefined_in_expr(func, value, &defined, current_line, issues);
                defined.insert(name.clone());
            }
            Stmt::MultiAssign { names, values, .. } => {
                for v in values {
                    collect_undefined_in_expr(func, v, &defined, current_line, issues);
                }
                for n in names { defined.insert(n.clone()); }
            }
            Stmt::ExprStmt(e) => {
                collect_undefined_in_expr(func, e, &defined, current_line, issues);
            }
            Stmt::Return(Some(e)) => {
                collect_undefined_in_expr(func, e, &defined, current_line, issues);
            }
            Stmt::If { condition, then_body, else_body } => {
                collect_undefined_in_expr(func, condition, &defined, current_line, issues);
                collect_undefined_in_stmts(func, then_body, &defined, issues);
                if let Some(eb) = else_body {
                    collect_undefined_in_stmts(func, eb, &defined, issues);
                }
            }
            Stmt::For { var, iter, body, .. } => {
                collect_undefined_in_expr(func, iter, &defined, current_line, issues);
                let mut inner = defined.clone();
                inner.insert(var.clone());
                collect_undefined_in_stmts(func, body, &inner, issues);
            }
            Stmt::While { condition, body } => {
                collect_undefined_in_expr(func, condition, &defined, current_line, issues);
                collect_undefined_in_stmts(func, body, &defined, issues);
            }
            Stmt::IndexAssign { object, index, value } => {
                collect_undefined_in_expr(func, object, &defined, current_line, issues);
                collect_undefined_in_expr(func, index, &defined, current_line, issues);
                collect_undefined_in_expr(func, value, &defined, current_line, issues);
            }
            Stmt::FnDecl { .. } | Stmt::StructDecl { .. } => {
                // Already tracked globally via ctx
            }
            _ => {}
        }
    }
}

/// Check a single expression for undefined variable reads.
fn collect_undefined_in_expr(
    func: &str, expr: &Expr, defined: &BTreeSet<String>, line: usize, issues: &mut Vec<Issue>,
) {
    match expr {
        Expr::Ident(name) => {
            if !defined.contains(name) {
                issues.push(Issue::UndefinedVariable {
                    func: func.to_string(), var: name.clone(), line,
                });
            }
        }
        Expr::Str(s) => {
            for name in crate::parallel::str_interpolation_reads(s) {
                if !defined.contains(&name) {
                    issues.push(Issue::UndefinedVariable {
                        func: func.to_string(), var: name, line,
                    });
                }
            }
        }
        Expr::BinOp { left, right, .. } => {
            collect_undefined_in_expr(func, left, defined, line, issues);
            collect_undefined_in_expr(func, right, defined, line, issues);
        }
        Expr::UnaryOp { expr: e, .. } => {
            collect_undefined_in_expr(func, e, defined, line, issues);
        }
        Expr::Call { callee, args } => {
            collect_undefined_in_expr(func, callee, defined, line, issues);
            for a in args { collect_undefined_in_expr(func, a, defined, line, issues); }
        }
        Expr::FieldAccess { object, .. } => {
            collect_undefined_in_expr(func, object, defined, line, issues);
        }
        Expr::Array(items) => {
            for item in items { collect_undefined_in_expr(func, item, defined, line, issues); }
        }
        Expr::Map(entries) => {
            for (k, v) in entries {
                collect_undefined_in_expr(func, k, defined, line, issues);
                collect_undefined_in_expr(func, v, defined, line, issues);
            }
        }
        Expr::ForExpr { var, iter, body } => {
            collect_undefined_in_expr(func, iter, defined, line, issues);
            let mut inner = defined.clone();
            inner.insert(var.clone());
            collect_undefined_in_stmts(func, body, &inner, issues);
        }
        _ => {}
    }
}

/// Run all static checks on functions and top-level code.
pub fn run_static_checks(ctx: &TypeContext, top_level_stmts: &[Stmt]) -> Vec<Issue> {
    let mut issues = Vec::new();
    let reactive = reactive_readers(ctx);
    // a route calls its handler with the request whether or not the
    // handler reads it, so an unread request is no finding (removing it,
    // as the finding had advised, makes a handler no route can call)
    let route_handlers: BTreeSet<String> = top_level_stmts
        .iter()
        .filter_map(|s| match s {
            // (the handler is the last name after the path: a method's text
            // may come before it, and a limit after)
            Stmt::ExprStmt(Expr::Call { callee, args }) if matches!(callee.as_ref(), Expr::Ident(n) if n == "route") => {
                args.iter().skip(1).rev().find_map(|a| if let Expr::Ident(h) = a { Some(h.clone()) } else { None })
            }
            _ => None,
        })
        .collect();
    // the names the top level assigns: reactive state a view, a handler
    // or a derivation reads
    let top_names: BTreeSet<String> = top_level_stmts
        .iter()
        .filter_map(|s| match s {
            Stmt::Assign { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    // in a program that holds state, a function's assignment to a fact's
    // name writes the fact, whatever calls the function — the lowering's
    // rule (`is_fact`; spec, Function Scope)
    let holds_state = crate::lower_ir::program_holds_state(crate::lower_ir::imports_ui(top_level_stmts), ctx);
    // Check user-defined functions
    for (name, sig) in &ctx.functions {
        let param_names: Vec<String> = sig.params.iter().map(|(n, _)| n.clone()).collect();
        let checked_params: &[String] = if route_handlers.contains(name) { &[] } else { &param_names };
        // Views, handlers, derivations and their helpers write reactive
        // state, and in a program that holds state so does any function
        // assigning a fact; those assignments are the point of the fn,
        // never "unused locals". (Counted for the reactive ones alone, a
        // helper that only the top level calls to set a fact had been told
        // `say has unused variable 'status'`.)
        let state_writes: BTreeSet<String> =
            if reactive.contains(name) || holds_state {
                top_level_stmts
                    .iter()
                    .filter_map(|s| match s {
                        Stmt::Assign { name, .. } => Some(name.clone()),
                        _ => None,
                    })
                    .collect()
            } else {
                BTreeSet::new()
            };
        issues.extend(find_unused_vars_in_fn(name, checked_params, &sig.body, &state_writes));
        issues.extend(find_unreachable_code(name, &sig.body));
        issues.extend(find_undefined_vars_in_fn(name, &param_names, &sig.body, ctx, &top_names));
    }
    // Check top-level code
    let top_stmts: Vec<&Stmt> = top_level_stmts.iter()
        .filter(|s| !matches!(s, Stmt::FnDecl { .. } | Stmt::StructDecl { .. }))
        .collect();
    if !top_stmts.is_empty() {
        let top_owned: Vec<Stmt> = top_stmts.into_iter().cloned().collect();
        // Views, handlers and derivations read top-level reactive state —
        // their reads keep those variables "used".
        let mut view_reads: BTreeSet<String> = BTreeSet::new();
        for name in reactive.iter() {
            if let Some(sig) = ctx.functions.get(name) {
                collect_reads_from_stmts(&sig.body, &mut view_reads);
            }
        }
        issues.extend(find_unused_vars_in_fn("<top-level>", &[], &top_owned, &view_reads));
        issues.extend(find_unreachable_code("<top-level>", &top_owned));
        issues.extend(find_undefined_vars_in_fn("<top-level>", &[], &top_owned, ctx, &top_names));
    }
    issues
}

/// Build a map of function name → declaration line number by scanning for
/// Line markers preceding FnDecl statements.
pub fn find_fn_lines(stmts: &[Stmt]) -> BTreeMap<String, usize> {
    let mut map = BTreeMap::new();
    let mut last_line = 0usize;
    for stmt in stmts {
        match stmt {
            Stmt::Line(n) => { last_line = *n; }
            Stmt::FnDecl { name, .. } => {
                map.insert(name.clone(), last_line);
            }
            _ => {}
        }
    }
    map
}

// --- Edge case generation ---

/// Generate boundary values for a Ty: each held as the program holds a
/// value of the type, so a body lowered for it reads the value as it reads
/// its callers'.
fn boundary_values(ty: &Ty) -> Option<Vec<CrowValue>> {
    match ty {
        // (an int the width pass holds as a growing one is an int)
        Ty::Int | Ty::Big => Some(vec![
            CrowValue::ok(Value::Int(0)),
            CrowValue::ok(Value::Int(1)),
            CrowValue::ok(Value::Int(-1)),
            CrowValue::ok(Value::Int(i64::MAX)),
            CrowValue::ok(Value::Int(i64::MIN)),
        ]),
        Ty::Float => Some(vec![
            CrowValue::ok(Value::Float(0.0)),
            CrowValue::ok(Value::Float(1.0)),
            CrowValue::ok(Value::Float(-1.0)),
            CrowValue::ok(Value::Float(0.5)),
            CrowValue::ok(Value::Float(-0.5)),
        ]),
        Ty::Str => Some(vec![
            CrowValue::ok(Value::Str(String::new())),
            CrowValue::ok(Value::Str("a".into())),
            CrowValue::ok(Value::Str("hello".into())),
        ]),
        Ty::Bool => Some(vec![
            CrowValue::ok(Value::Bool(true)),
            CrowValue::ok(Value::Bool(false)),
        ]),
        Ty::List(inner) => {
            match inner.as_ref() {
                Ty::Int => Some(vec![
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![]))),
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![CrowValue::ok(Value::Int(0))]))),
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![
                        CrowValue::ok(Value::Int(1)),
                        CrowValue::ok(Value::Int(2)),
                        CrowValue::ok(Value::Int(3)),
                    ]))),
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![CrowValue::ok(Value::Int(1))]))),
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![
                        CrowValue::ok(Value::Int(-1)),
                        CrowValue::ok(Value::Int(0)),
                        CrowValue::ok(Value::Int(1)),
                    ]))),
                ]),
                Ty::Str => Some(vec![
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![]))),
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![CrowValue::ok(Value::Str(String::new()))]))),
                    CrowValue::ok(Value::Array(std::sync::Arc::new(vec![
                        CrowValue::ok(Value::Str("a".into())),
                        CrowValue::ok(Value::Str("b".into())),
                    ]))),
                ]),
                _ => None, // unsupported inner type
            }
        }
        Ty::Tensor(inner, _) => {
            // The same numbers as a list's, held as the program holds a
            // tensor (`ops::array_literal`: numbers as one, which an index
            // reads as an int or a float by the tensor's element): handed
            // as a list of ints, a float vector's items had been read as
            // ints, which met its floats unconverted — Lory's `_unit[[1, 2,
            // 3]]`, "an int met a float in 'div' without a conversion"
            match inner.as_ref() {
                Ty::Int | Ty::Float => [vec![], vec![0], vec![1, 2, 3], vec![1], vec![-1, 0, 1]]
                    .into_iter()
                    .map(|ns: Vec<i64>| crate::ops::array_literal(ns.into_iter().map(|n| CrowValue::ok(Value::Int(n))).collect()).ok())
                    .collect(),
                _ => None,
            }
        }
        _ => None, // map, struct, etc. — skip
    }
}

/// Check if all params of a function have supported types for edge case generation.
fn can_generate_edge_cases(sig: &FnSig) -> bool {
    sig.params.iter().all(|(_, ty)| {
        boundary_values(ty).is_some()
    })
}

/// Generate all combinations of boundary inputs for a function (capped at 50).
fn generate_input_combos(sig: &FnSig) -> Vec<Vec<CrowValue>> {
    // All params or none: silently dropping an ungeneratable param would
    // call the fn with the wrong arity and report phantom crashes.
    let mut param_values: Vec<Vec<CrowValue>> = Vec::new();
    for (_, ty) in &sig.params {
        match boundary_values(ty) {
            Some(vals) => param_values.push(vals),
            None => return vec![],
        }
    }

    if param_values.is_empty() { return vec![vec![]]; }

    let mut combos: Vec<Vec<CrowValue>> = vec![vec![]];
    for vals in &param_values {
        let mut new_combos = Vec::new();
        for combo in &combos {
            for v in vals {
                let mut c = combo.clone();
                c.push(v.clone());
                new_combos.push(c);
            }
        }
        combos = new_combos;
        // Cap the count, never the arity: breaking out mid-product would
        // emit short tuples and report phantom wrong-arity crashes.
        if combos.len() > 50 { combos.truncate(50); }
    }
    combos
}

/// Format a function call with arguments for display.
fn format_call(name: &str, args: &[CrowValue]) -> String {
    let arg_strs: Vec<String> = args.iter().map(|a| format!("{}", a)).collect();
    format!("{}[{}]", name, arg_strs.join(", "))
}

/// The program the probes call: the whole program, lowered as `crow run`
/// lowers it, and never run — a pure function reads no top-level name and
/// no fact, so it needs nothing the top level sets, and the top level's
/// code, which could do something, does not run. Every call in it types
/// what it calls, a test's and the top level's among them: lowered from
/// the declarations alone, a function only a test or the top level calls
/// had had no types, its body lowered with no conversion, and the probes'
/// ints met its floats (Lory's `nice[1]`, "an int met a float in 'pow'
/// without a conversion — a bug in Crow", every check).
fn probe_program(stmts: &[Stmt]) -> Option<(Arc<crate::ir::Program>, crate::modules::ModuleRegistry)> {
    crate::ir_interp::prepare(stmts, "check").ok().map(|(p, c)| (Arc::new(p), c.registry))
}

/// A function's parameters as the probed program lowered them, for the
/// values handed it: of these types, its body reads them as it reads its
/// callers'. (The checker's own inference, run without the lowering, can
/// type a parameter otherwise, and numbers a copy, `name__N`, by its own
/// order.)
fn lowered_signature(program: &crate::ir::Program, name: &str) -> Option<FnSig> {
    let f = program.parts.iter().flat_map(|p| p.fns.iter()).find(|f| f.name == name)?;
    Some(FnSig {
        params: f.params.iter().map(|(p, t)| (p.clone(), crate::lower_ir::as_inferred(t))).collect(),
        return_type: Ty::Unit,
        body: Vec::new(),
    })
}

/// Run edge case generation on pure functions.
/// Returns (issues, snapshots) where snapshots are input→output pairs.
pub fn run_edge_cases(
    stmts: &[Stmt],
    pure_fns: &BTreeSet<String>,
    recursive_fns: &BTreeSet<String>,
) -> (Vec<Issue>, BTreeMap<String, Vec<(String, String)>>) {
    let mut crash_seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut issues = Vec::new();
    let mut snapshots: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();

    // Suppress panic output during edge case testing
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));

    // the program lowered once, shared by every probe's thread
    let prepared = probe_program(stmts);

    for name in pure_fns {
        // Skip recursive functions — edge cases with boundary values cause stack overflow
        if recursive_fns.contains(name) { continue; }
        let Some(sig) = prepared.as_ref().and_then(|(program, _)| lowered_signature(program, name)) else { continue };
        if !can_generate_edge_cases(&sig) { continue; }
        if sig.params.iter().any(|(_, ty)| matches!(ty, Ty::Unknown)) { continue; }

        let combos = generate_input_combos(&sig);
        let mut fn_snapshots = Vec::new();

        for combo in &combos {
            let call_desc = format_call(name, combo);
            let fn_name = name.clone();
            let prepared_clone = prepared.clone();
            let combo_clone = combo.clone();

            // Run in a thread with timeout to handle infinite loops
            let cancel_flag = Arc::new(AtomicBool::new(false));
            let cancel_clone = cancel_flag.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let handle = std::thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let (program, registry) = prepared_clone.ok_or_else(|| "the program does not lower".to_string())?;
                    let mut it = crate::ir_interp::IrInterp::new(&registry, "check");
                    it.set_cancel_flag(cancel_clone);
                    it.load(&program);
                    it.call(&fn_name, combo_clone)
                }));
                let _ = tx.send(result);
            });

            match rx.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(Ok(Ok(val))) => {
                    let output = format!("{}", val);
                    fn_snapshots.push((call_desc, output));
                }
                Ok(Ok(Err(e))) => {
                    // One report per distinct failure — fifty combos hitting
                    // the same error is one finding, not fifty.
                    if crash_seen.insert((name.clone(), e.clone())) {
                        issues.push(Issue::EdgeCaseCrash {
                            func: name.clone(),
                            input_desc: call_desc,
                            error: e,
                        });
                    }
                }
                Ok(Err(panic_info)) => {
                    let msg = if let Some(s) = panic_info.downcast_ref::<String>() {
                        s.clone()
                    } else if let Some(s) = panic_info.downcast_ref::<&str>() {
                        s.to_string()
                    } else {
                        "panic during execution".to_string()
                    };
                    issues.push(Issue::EdgeCaseCrash {
                        func: name.clone(),
                        input_desc: call_desc,
                        error: msg,
                    });
                }
                Err(_) => {
                    // Timeout — signal the thread to stop, then wait briefly for cleanup
                    cancel_flag.store(true, Ordering::Relaxed);
                    issues.push(Issue::EdgeCaseCrash {
                        func: name.clone(),
                        input_desc: call_desc,
                        error: "timed out (possible infinite loop)".to_string(),
                    });
                    // Give the thread a moment to notice the cancel flag and exit
                    let _ = handle.join().ok();
                }
            }
        }

        if !fn_snapshots.is_empty() {
            snapshots.insert(name.clone(), fn_snapshots);
        }
    }

    // Restore the previous panic hook
    std::panic::set_hook(prev_hook);

    (issues, snapshots)
}

// --- Regression snapshots ---

const SNAPSHOT_DIR: &str = ".crow/snapshots";

/// A snapshot's text on its one line: a backslash, a line break and a
/// carriage return escaped (an answer holding a line break had been
/// written whole and read back as its first line, so a function answering
/// several lines was reported changed by every check after the first).
fn snap_escaped(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r")
}

/// The text a snapshot's line holds, its escapes read back.
fn snap_unescaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Where a function's snapshot is kept: under the file that declares it,
/// that file named as the baseline names an entry
/// (`.crow/snapshots/<file>/<function>.snap`: `packages/lory/gui.co`'s
/// `_fresh` in `packages-lory-gui/_fresh.snap`), so the functions of one
/// name in two files never meet. Kept under the function's name alone,
/// each file's `_fresh` had been compared with the one checked last in
/// the directory, and Lory's main.co, gui.co and plot.co, checked in
/// turn, had each reported "_fresh behavior changed".
///
/// Two functions of one file whose names differ in their capitals alone
/// are one file's name to a Mac's disk: `total` and `Total` had written
/// over each other, and a change in the one written first was never told.
/// A file that holds another's answers is left to it, and a number after
/// the name makes the next.
fn snapshot_path(store: &std::path::Path, file: &str, name: &str) -> std::path::PathBuf {
    let dir = store.join(crate::baseline::store_key(file));
    let called = format!("{}[", name);
    let mut path = dir.join(format!("{}.snap", name));
    let mut n = 1;
    while std::fs::read_to_string(&path).is_ok_and(|held| !held.starts_with(&called)) {
        n += 1;
        path = dir.join(format!("{}-{}.snap", name, n));
    }
    path
}

/// The snapshots kept of these functions, each by the file declaring it.
/// One the store kept under the function's name alone, as it did before
/// 2026-11-13 (`.crow/snapshots/<function>.snap`), is not read: it cannot
/// say which file's function it held.
fn load_snapshots_in(store: &std::path::Path, declared: &BTreeMap<String, String>) -> BTreeMap<String, Vec<(String, String)>> {
    let mut all = BTreeMap::new();
    for (name, file) in declared {
        let Ok(content) = std::fs::read_to_string(snapshot_path(store, file, name)) else { continue };
        let pairs = content
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .map(|(input, output)| (snap_unescaped(input), snap_unescaped(output)))
            .collect();
        all.insert(name.clone(), pairs);
    }
    all
}

/// Each function's answers written under the file declaring it, and the
/// file the store had kept under the function's name alone removed: it is
/// never read again.
fn save_snapshots_in(store: &std::path::Path, snapshots: &BTreeMap<String, Vec<(String, String)>>, declared: &BTreeMap<String, String>) {
    for (name, pairs) in snapshots {
        let Some(file) = declared.get(name) else { continue };
        let path = snapshot_path(store, file, name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let content: String = pairs.iter()
            .map(|(input, output)| format!("{} = {}", snap_escaped(input), snap_escaped(output)))
            .collect::<Vec<_>>()
            .join("\n");
        if std::fs::write(&path, content).is_ok() {
            let _ = std::fs::remove_file(store.join(format!("{}.snap", name)));
        }
    }
}

/// The project's store's snapshots of these functions.
fn load_snapshots(declared: &BTreeMap<String, String>) -> BTreeMap<String, Vec<(String, String)>> {
    load_snapshots_in(std::path::Path::new(SNAPSHOT_DIR), declared)
}

/// Save snapshots to the project's store.
fn save_snapshots(snapshots: &BTreeMap<String, Vec<(String, String)>>, declared: &BTreeMap<String, String>) {
    // the store is the project's, version-controlled; a unit test running
    // the check pipeline from the crate root must not write into it
    if cfg!(test) {
        return;
    }
    save_snapshots_in(std::path::Path::new(SNAPSHOT_DIR), snapshots, declared);
}

/// Compare new snapshots with existing ones, returning regression issues.
fn compare_snapshots(
    old: &BTreeMap<String, Vec<(String, String)>>,
    new: &BTreeMap<String, Vec<(String, String)>>,
) -> Vec<Issue> {
    let mut issues = Vec::new();
    for (name, old_pairs) in old {
        if let Some(new_pairs) = new.get(name) {
            let old_map: BTreeMap<&str, &str> = old_pairs.iter()
                .map(|(i, o)| (i.as_str(), o.as_str())).collect();
            let new_map: BTreeMap<&str, &str> = new_pairs.iter()
                .map(|(i, o)| (i.as_str(), o.as_str())).collect();
            for (input, old_output) in &old_map {
                if let Some(new_output) = new_map.get(input) {
                    if old_output != new_output {
                        issues.push(Issue::RegressionChange {
                            func: name.clone(),
                            input_desc: input.to_string(),
                            was: old_output.to_string(),
                            now: new_output.to_string(),
                        });
                    }
                }
            }
        }
    }
    issues
}

// --- Main check runner ---

/// Result of running `crow check`.
pub struct CheckResult {
    pub test_counts: TestCounts,
    pub pure_fns: BTreeSet<String>,
    pub impure_fns: BTreeSet<String>,
    pub issues: Vec<Issue>,
    pub total_functions: usize,
    pub edge_cases_generated: usize,
    pub snapshots_saved: usize,
    pub snapshots_unchanged: usize,
    /// Map of function name → declaration line number.
    pub fn_lines: BTreeMap<String, usize>,
    /// One line per derivation: what it reads and who holds it.
    pub derivations: Vec<String>,
    /// The app baseline: recorded on the first check, diffed after.
    pub baseline: Option<crate::baseline::Summary>,
    /// The derived artifacts, for `--show`.
    pub artifacts: Option<crate::baseline::Artifacts>,
}

/// One line per derivation — its read set, its tables and freshness, and
/// whether the app or each session holds it. The same analysis both
/// execution modes obey, shown so a reader can check it against the code.
pub fn describe_derivations(stmts: &[Stmt]) -> Vec<String> {
    let derive_names: BTreeSet<String> = stmts.iter()
        .filter_map(|s| if let Stmt::Derive { name, .. } = s { Some(name.clone()) } else { None })
        .collect();
    if derive_names.is_empty() {
        return Vec::new();
    }
    let bodies: BTreeMap<String, Vec<Stmt>> = stmts.iter()
        .filter_map(|s| if let Stmt::FnDecl { name, body, .. } = s { Some((name.clone(), body.clone())) } else { None })
        .collect();
    let params: BTreeMap<String, Vec<String>> = stmts.iter()
        .filter_map(|s| if let Stmt::FnDecl { name, params, .. } = s { Some((name.clone(), params.clone())) } else { None })
        .collect();
    let fresh_of: BTreeMap<String, f64> = stmts.iter()
        .filter_map(|s| if let Stmt::Derive { name, fresh, .. } = s { Some((name.clone(), *fresh)) } else { None })
        .collect();
    let sets = crate::derive::read_sets(stmts, &derive_names, &bodies, &params);
    sets.iter().map(|(name, rs)| {
        let mut parts: Vec<String> = Vec::new();
        let mut reads: Vec<String> = rs.facts.iter().chain(rs.derives.iter()).cloned().collect();
        if rs.now { reads.push("now[]".to_string()); }
        if rs.tables.contains(crow_runtime::io::FILES) { reads.push("files".to_string()); }
        if !reads.is_empty() { parts.push(format!("reads {}", reads.join(", "))); }
        if rs.tables.iter().any(|t| t != crow_runtime::io::FILES) {
            // a table it reads a slice of says which: `cards where board = board_id`
            let tables = rs
                .tables
                .iter()
                .filter(|t| *t != crow_runtime::io::FILES)
                .map(|t| match rs.keys.get(t) {
                    Some((column, fact)) => format!("{} where {} = {}", t, column, fact),
                    None => t.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let fresh = fresh_of.get(name).copied().unwrap_or(0.0);
            let how = if !rs.external { String::new() }
                else if fresh > 0.0 { format!(" (external, fresh {}s)", fresh) }
                else { " (external, every tick)".to_string() };
            parts.push(format!("tables {}{}", tables, how));
        }
        if parts.is_empty() { parts.push("reads nothing".to_string()); }
        let holder = match &rs.per_session {
            None => "held by the app".to_string(),
            Some(why) => format!("held by each session ({})", why),
        };
        format!("{}: {} — {}", name, parts.join(" · "), holder)
    }).collect()
}

/// Run the full check pipeline on parsed + type-inferred code.
/// `declared_in` names the file a function is declared in, by its path
/// from where the check runs, for the snapshot store; a function no file
/// declares (the REPL's) has its answers kept nowhere.
pub fn run_check(
    stmts: &[Stmt],
    ctx: &TypeContext,
    _verbose: bool,
    declared_in: &dyn Fn(&str) -> Option<String>,
) -> CheckResult {
    let all_fns: BTreeSet<String> = ctx.functions.keys().cloned().collect();
    let pure_fns = find_pure_functions(ctx);
    let impure_fns: BTreeSet<String> = all_fns.difference(&pure_fns).cloned().collect();
    let total_functions = all_fns.len();

    let mut issues = Vec::new();
    let fn_lines = find_fn_lines(stmts);

    // 1. Static checks (functions + top-level code)
    issues.extend(run_static_checks(ctx, stmts));

    // 1a2. Authored test blocks: truths, laws, scenarios.
    let (test_issues, test_counts) = run_test_blocks(stmts);
    issues.extend(test_issues);

    // 1a3. Layer-0 contract: determinism of pure fns — as the edge cases
    // below, never a view, a handler or a derivation (rendering a view reads
    // derivations, which ask the databases, twice per probe)
    let recursive_for_probe = find_recursive_functions(ctx);
    let reactive_for_probe = reactive_readers(ctx);
    let probed: BTreeSet<String> = pure_fns.iter().filter(|f| !reactive_for_probe.contains(*f)).cloned().collect();
    issues.extend(run_determinism_probe(stmts, &probed, &recursive_for_probe));

    // 1b. Handlers reaching builtins that wait hold the session's clicks.
    issues.extend(find_blocking_in_handlers(ctx, &fn_lines));

    // 1c. Views/handlers serving launch-time query snapshots.
    issues.extend(find_stale_snapshots(ctx, stmts, &fn_lines));

    // 1e. Poll loops deciding on pre-loop snapshots.
    issues.extend(find_stale_loop_reads(stmts));

    // 1e2. Derivations: what each reads and who holds it, for the report.
    let derivations = describe_derivations(stmts);

    // 1f. Outside-world data deciding a branch with no freshness guard.
    issues.extend(find_unguarded_staleness(stmts));

    // 1g. Style-token overrides that name no token.
    for (name, suggestion) in check_style_tokens("css/app.css") {
        issues.push(Issue::UnknownStyleToken { name, suggestion });
    }

    // 2. Edge case generation (pure, non-recursive functions only).
    // Views, handlers, derivations and the helpers they call are excluded:
    // they build UI trees / read and write reactive state, and are
    // exercised by rendering, not by synthetic inputs.
    let recursive_fns = find_recursive_functions(ctx);
    let reactive = reactive_readers(ctx);
    // (a dependency's functions are its package's to probe)
    let edge_candidates: BTreeSet<String> = pure_fns
        .iter()
        .filter(|f| !reactive.contains(*f) && !crate::from_dependency(f))
        .cloned()
        .collect();
    let (edge_issues, new_snapshots) = run_edge_cases(stmts, &edge_candidates, &recursive_fns);
    let edge_cases_generated = new_snapshots.values().map(|v| v.len()).sum::<usize>();
    issues.extend(edge_issues);

    // 3. Regression snapshots, each function's under its file
    let declared: BTreeMap<String, String> = new_snapshots.keys().filter_map(|name| declared_in(name).map(|file| (name.clone(), file))).collect();
    let old_snapshots = load_snapshots(&declared);
    let regression_issues = compare_snapshots(&old_snapshots, &new_snapshots);
    let snapshots_unchanged = new_snapshots.len().saturating_sub(
        regression_issues.iter()
            .map(|i| match i { Issue::RegressionChange { func, .. } => func.clone(), _ => String::new() })
            .collect::<BTreeSet<_>>()
            .len()
    );
    issues.extend(regression_issues);

    // Save new snapshots
    let snapshots_saved = declared.len();
    save_snapshots(&new_snapshots, &declared);

    CheckResult {
        test_counts,
        pure_fns,
        impure_fns,
        issues,
        total_functions,
        edge_cases_generated,
        snapshots_saved,
        snapshots_unchanged,
        fn_lines,
        derivations,
        baseline: None,
        artifacts: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::type_infer::TypeContext;

    /// A snapshot's answer holding a line break, a backslash or the
    /// separator survives the store's one line per answer: an answer of
    /// several lines had been read back as its first line, and reported
    /// changed by every check after the first (examples/agent's judge
    /// prompt, 27 findings on the second check).
    #[test]
    fn a_snapshot_survives_a_line_break() {
        for text in ["first\nsecond\nthird", "a backslash \\ and \\n written out", "x = y = z", "ends in a backslash \\", "\r\n windows", ""] {
            let line = format!("{} = {}", snap_escaped("two[]"), snap_escaped(text));
            assert!(!line[7..].contains('\n'), "{:?}", line);
            let (input, output) = line.split_once(" = ").unwrap();
            assert_eq!(snap_unescaped(input), "two[]");
            assert_eq!(snap_unescaped(output), text, "{:?}", line);
        }
    }

    /// Two files' functions of one name keep their answers apart, each under
    /// the file declaring it: kept under the name alone, Lory's main.co,
    /// gui.co and plot.co, checked in turn, had each met the `_fresh` checked
    /// before it and reported "_fresh behavior changed". The file a store
    /// kept as before (`<function>.snap`) is not read, and is gone once the
    /// function's answers are kept under its file; a changed answer of one
    /// file's own function is still found.
    #[test]
    fn two_files_functions_of_one_name_keep_their_answers_apart() {
        let store = std::env::temp_dir().join(format!("crow_snapshots_by_file_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store);
        std::fs::create_dir_all(&store).unwrap();
        let answers = |out: &str| BTreeMap::from([("_fresh".to_string(), vec![("_fresh[1]".to_string(), out.to_string())])]);
        let main = BTreeMap::from([("_fresh".to_string(), "packages/lory/main.co".to_string())]);
        let gui = BTreeMap::from([("_fresh".to_string(), "packages/lory/gui.co".to_string())]);
        // the store as an older crow left it: one `_fresh`, whichever file's was checked last
        std::fs::write(store.join("_fresh.snap"), "_fresh[1] = 9").unwrap();
        assert!(load_snapshots_in(&store, &main).is_empty(), "the old file is not read");
        save_snapshots_in(&store, &answers("1"), &main);
        assert!(!store.join("_fresh.snap").exists(), "the old file is removed once main.co's `_fresh` is kept");
        assert!(store.join("packages-lory-main").join("_fresh.snap").exists());
        // gui.co's `_fresh` answers otherwise, and meets nothing of main.co's
        let before = load_snapshots_in(&store, &gui);
        assert!(compare_snapshots(&before, &answers("2")).is_empty(), "{:?}", before);
        save_snapshots_in(&store, &answers("2"), &gui);
        assert!(store.join("packages-lory-gui").join("_fresh.snap").exists());
        // main.co checked again meets its own answer, and no other
        let before = load_snapshots_in(&store, &main);
        assert!(compare_snapshots(&before, &answers("1")).is_empty(), "{:?}", before);
        let changed = compare_snapshots(&before, &answers("5"));
        assert!(
            matches!(changed.as_slice(), [Issue::RegressionChange { func, was, now, .. }] if func == "_fresh" && was == "1" && now == "5"),
            "{:?}",
            changed.iter().map(|i| i.summary()).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&store);
    }

    /// In a program that holds state, a fact computed from what reads alone
    /// is declared for a test, as the served page declares it: through a
    /// function of the program's, another fact, an item of a map. One whose
    /// value writes — itself or through a function — stays top-level code,
    /// and so does one that reads a value left out. (A test had run only the
    /// literal facts: a handler writing a computed one found no such name,
    /// `undefined variable 'a'`; tests/computed_fact_harness.co.)
    #[test]
    fn a_fact_computed_from_reads_is_a_declaration_and_one_that_writes_is_not() {
        let src = "use web, ui\n\nfn pick[m, col, default]\n    if col in m\n        return m[col]\n    return default\n\nfn saved[]\n    w = write['x.txt', 'y']\n    return 1\n\nkept = map[x = '7']\na = pick[kept, 'x', '5']\nb = a\nc = kept['x']\nmade = write['y.txt', 'z']\nd = made\ne = saved[]\nf = upper['hi']\n";
        let stmts = crate::build(src).unwrap();
        let decls = declarations(&stmts);
        let left_out = left_out_of(&stmts, &decls);
        assert_eq!(left_out.iter().cloned().collect::<Vec<String>>(), vec!["d".to_string(), "e".to_string(), "made".to_string()]);
        // a script's computed value is top-level code, as it was
        let script = "f = upper['hi']\ng = 'hi'\n";
        let stmts = crate::build(script).unwrap();
        assert_eq!(left_out_of(&stmts, &declarations(&stmts)).into_iter().collect::<Vec<String>>(), vec!["f".to_string()]);
    }

    /// A text with pieces of code is computed as its pieces are, and a
    /// connection's address may be one: one that writes, itself or through a
    /// function called or handed on, never runs in a test (`told = 'x
    /// `saved[]`'` had written its file at every `crow test`), and one that
    /// reads a value left out is left out with it, where every test of the
    /// program had failed with "line 0: undefined variable 'xs'".
    #[test]
    fn a_text_or_a_connection_computed_at_the_top_is_kept_as_a_call_is() {
        let left = |src: &str| {
            let stmts = crate::build(src).unwrap();
            left_out_of(&stmts, &declarations(&stmts)).into_iter().collect::<Vec<String>>()
        };
        let saves = "fn saved[]\n    w = write['x.txt', 'y']\n    return 1\n\n";
        assert_eq!(left(&format!("{saves}name = 'crow'\ntold = 'x `saved[]`'\nhello = 'hello `name`'\nall = ['a', 'b `saved[]`']\n")), ["all", "told"]);
        assert_eq!(left("xs = range[0, 3]\na, b = 1, 2\ntold = 'n `len[xs]`'\nboth = 'n `a + b`'\nagain = 'x `told`'\n"), ["again", "both", "told", "xs"]);
        assert_eq!(left("use db\n\nplace = read['where.txt']\nname = 'app'\nbook = connect['sqlite://`place`']\nkept = connect['sqlite://`name`.db']\n"), ["book", "place"]);
        assert_eq!(left("use web, ui\n\nfn saves[x]\n    w = write['x.txt', 'y']\n    return x gt 1\nfn big[x]\n    return x gt 1\n\nhanded = any[[1, 2], saves]\nread_ = any[[1, 2], big]\ntold = 'x `any[[1, 2], saves]`'\n"), ["handed", "told"]);
    }

    /// A test reading a top-level value the declarations leave out (a
    /// value a call made) is refused at the lowering, saying what a test
    /// sees — the interpreter had stopped as the test ran, "undefined
    /// variable", and the reader went looking for a misspelling
    #[test]
    fn a_test_reading_what_top_level_code_computes_is_told_what_a_test_sees() {
        let src = "shout = upper['hello']\ngreeting = 'hello'\n\ntest the_greeting_is_known[]\n    assert[greeting eq 'hello']\n    assert[shout eq 'HELLO']\n";
        let stmts = crate::build(src).unwrap();
        let decls = declarations(&stmts);
        let left_out = left_out_of(&stmts, &decls);
        assert_eq!(left_out.iter().cloned().collect::<Vec<String>>(), vec!["shout".to_string()]);
        let body = stmts.iter().find_map(|s| if let Stmt::TestBlock { body, .. } = s { Some(body.clone()) } else { None }).unwrap();
        let err = crate::ir_interp::prepare_test(&decls, &left_out, "the_greeting_is_known", &[], &body).unwrap_err();
        assert!(err.contains("undefined variable 'shout' — a test sees the program's declarations"), "{}", err);
        assert!(err.contains("make the value inside the test"), "{}", err);
        // the literal value is a declaration, and the test sees it
        let fine = "greeting = 'hello'\n\ntest the_greeting_is_known[]\n    assert[greeting eq 'hello']\n";
        let stmts = crate::build(fine).unwrap();
        let decls = declarations(&stmts);
        assert!(left_out_of(&stmts, &decls).is_empty());
    }

    /// A map written as a literal is a declaration's first value, as a list
    /// of literals is: the probes see it (finch's `setup_names`, a map of
    /// names a handler reads, was left out and no probe of the program
    /// lowered — "the declarations do not lower")
    #[test]
    fn a_map_literal_is_a_declaration() {
        let src = "use web, ui\nnames = map[launch = 'VWAP Launch', burst = 'Burst']\nsaid = ''\nfn tell[code]\n    said = names[code]\nview render[]\n    return stack[p['`said`'], button['go', click = tell['launch']]]\npage['/', render]\n";
        let stmts = crate::build(src).unwrap();
        let decls = declarations(&stmts);
        assert!(decls.iter().any(|s| matches!(s, Stmt::Assign { name, .. } if name == "names")), "{:?}", decls);
        assert!(crate::ir_interp::prepare(&decls, "check").is_ok());
    }

    /// A handler reading a map literal the top level declares reads a
    /// defined name: `names = map[launch = 'VWAP Launch', …]` had no entry
    /// in the type context's vars, and finch's next_setup was told it used
    /// an undefined 'setup_names'
    #[test]
    fn a_handler_reads_a_top_level_map_literal() {
        let src = "use web, ui\n\ncount = 0\nnames = map[launch = 'VWAP Launch', burst = 'Burst']\nstatus = ''\n\nfn bump[]\n    count = count + 1\n    status = names['launch']\n\nview render[]\n    return stack[p['`count` `status`'], button['go', bump]]\n\npage['/', render]\nserve[3000]\n";
        let stmts = crate::build(src).unwrap();
        let mut ctx = TypeContext::new();
        ctx.infer_program(&stmts);
        let issues = run_static_checks(&ctx, &stmts);
        assert!(!issues.iter().any(|i| matches!(i, Issue::UndefinedVariable { .. })), "{:?}", issues);
    }

    /// A module's constant is a name its import makes, as its functions
    /// are: each of the four the spec lists (`pi`, `e`, `inf`, `nan`), read
    /// under `use math` in a function and at the top level, had been
    /// reported as an undefined variable by every `crow check`, though both
    /// modes run them (Myna's room and Kite's candles read `nan`, Lory's
    /// `cylinder` reads `pi`).
    fn reads_a_defined_constant(c: &str) {
        let src = format!("use math\nfn spread[a]\n    y = {c}\n    a + y\nlog[spread[1.0]]\nlog[{c} + 1.0]\n");
        let (stmts, ctx) = parse_and_infer(&src);
        let issues = run_static_checks(&ctx, &stmts);
        assert!(!issues.iter().any(|i| matches!(i, Issue::UndefinedVariable { .. })), "{}: {:?}", c, issues);
    }

    #[test]
    fn nan_is_a_defined_name() {
        reads_a_defined_constant("nan");
    }

    #[test]
    fn inf_is_a_defined_name() {
        reads_a_defined_constant("inf");
    }

    #[test]
    fn pi_is_a_defined_name() {
        reads_a_defined_constant("pi");
    }

    #[test]
    fn e_is_a_defined_name() {
        reads_a_defined_constant("e");
    }

    /// Every constant a module has is a defined name — the spec's four
    /// among them, and one added later with them — and a name nothing
    /// makes is still undefined.
    #[test]
    fn a_modules_constants_are_defined_names() {
        let constants = crate::modules::every_module_constant();
        for c in ["pi", "e", "inf", "nan"] {
            assert!(constants.iter().any(|k| k == c), "{} among {:?}", c, constants);
        }
        for c in &constants {
            reads_a_defined_constant(c);
        }
        let (stmts, ctx) = parse_and_infer("use math\nfn spread[a]\n    a + nann\nlog[spread[1.0]]\n");
        let issues = run_static_checks(&ctx, &stmts);
        assert!(issues.iter().any(|i| matches!(i, Issue::UndefinedVariable { var, .. } if var == "nann")), "{:?}", issues);
    }

    /// A fact declared with a negative number is a declaration: the
    /// harness had left `low = -1.0` out of what it set, and a derivation
    /// reading it was told the name was undefined
    #[test]
    fn a_negative_literal_is_a_declaration() {
        let src = "use web, ui\nlow = -1.0\nhigh = 2.0\nderive band\n    return [low, high]\nview render[]\n    return p['`band`']\npage['/', render]\n";
        let stmts = crate::build(src).unwrap();
        let decls = declarations(&stmts);
        assert!(decls.iter().any(|s| matches!(s, Stmt::Assign { name, .. } if name == "low")), "{:?}", decls);
        assert!(crate::ir_interp::prepare(&decls, "check").is_ok());
    }

    /// A failed truth names the generated inputs only when it reads them: an
    /// example (`fee[100.0] eq 1.0`, the book's ch09) had been reported
    /// `(at n = 0)`, the first input, which it never read; a law (`fee[n]
    /// gte 1.0`) names the input it failed at, and so does a truth under a
    /// precondition that reads one, or a truth reading a name made from one
    #[test]
    fn a_failure_names_the_inputs_only_where_the_truth_reads_them() {
        let detail = |src: &str| -> String {
            let stmts = crate::build(src).unwrap();
            let (issues, _) = run_test_blocks(&stmts);
            issues.iter().map(|i| i.summary()).collect::<Vec<_>>().join("\n")
        };
        let floorless = "fn fee[notional]\n    if notional lt 0\n        return error['negative notional', 'validation']\n    return notional * 0.001\ntest[n]\n    fee[50000.0] eq 50.0\n    fee[100.0] eq 1.0\n    fee[-5.0].kind eq 'validation'\n    if n gte 0.0\n        fee[n] gte 1.0\n";
        let said = detail(floorless);
        assert!(said.contains("line 7: assert failed") && !said.contains("(at n"), "{}", said);
        let unguarded = "fn fee[notional]\n    if notional lt 0\n        return error['negative notional', 'validation']\n    return max[1.0, notional * 0.001]\ntest[n]\n    fee[100.0] eq 1.0\n    fee[n] gte 1.0\n";
        let said = detail(unguarded);
        assert!(said.contains("line 7: ") && said.contains("(at n = -1)"), "{}", said);
        let made = "fn half[x]\n    return x / 2.0\ntest[n]\n    m = n * 2.0\n    if n gte 0.0\n        half[100.0] eq 49.0\n    half[m] eq n + 1.0\n";
        let said = detail(made);
        assert!(said.contains("line 6: ") && said.contains("(at n = 0)"), "a truth under a precondition that reads n: {}", said);
        let (laws, lines) = law_lines(&crate::build("test[n]\n    m = n * 2.0\n    k = 3\n    k eq 3\n    m gte 0.0\n").unwrap().iter().find_map(|s| if let Stmt::TestBlock { body, .. } = s { Some(body.clone()) } else { None }).unwrap(), &["n".to_string()]);
        assert_eq!((laws.into_iter().collect::<Vec<_>>(), lines.into_iter().collect::<Vec<_>>()), (vec![2, 5], vec![2, 3, 4, 5]));
    }

    #[test]
    fn later_is_the_sanctioned_blocking_boundary() {
        // A handler that reaches sleep[] directly is flagged; the same slow
        // work scheduled via later[] is the prescribed fix and must be clean.
        let src = "use web, ui\n\ncount = 0\n\nfn slow_work[]\n    sleep[2]\n    count = count + 1\n\nfn go[]\n    later[slow_work]\n\nview render[]\n    return div[p['`count`'], button['go', click = go]]\n\nserve[3000]\n";
        let stmts = crate::build(src).unwrap();
        let mut ctx = TypeContext::new();
        ctx.infer_program(&stmts);
        let issues = find_blocking_in_handlers(&ctx, &find_fn_lines(&stmts));
        assert!(
            issues.is_empty(),
            "later[]-scheduled work must not be flagged as blocking, got {:?}",
            issues
        );
    }

    #[test]
    fn stale_loop_read_flagged_requery_clears() {
        let src = "use db\n\nconn = connect['sqlite://x.db']\nprices = query[conn, 'SELECT px FROM ticks']\n\nwhile true\n    log[len[prices]]\n    sleep[5]\n";
        let stmts = crate::build(src).unwrap();
        let issues = find_stale_loop_reads(&stmts);
        assert!(
            issues.iter().any(|i| matches!(i,
                Issue::StaleLoopRead { var, source_line, .. }
                    if var == "prices" && *source_line == 4)),
            "expected stale loop read, got {:?}",
            issues
        );

        let src2 = "use db\n\nconn = connect['sqlite://x.db']\nprices = query[conn, 'SELECT px FROM ticks']\n\nwhile true\n    prices = query[conn, 'SELECT px FROM ticks']\n    log[len[prices]]\n    sleep[5]\n";
        let stmts2 = crate::build(src2).unwrap();
        let issues2 = find_stale_loop_reads(&stmts2);
        assert!(
            issues2.is_empty(),
            "re-query inside the loop should clear it, got {:?}",
            issues2
        );
    }

    #[test]
    fn chart_element_renders_in_the_harness() {
        let src = std::fs::read_to_string("tests/chart_harness.co").unwrap();
        let stmts = crate::build(&src).unwrap();
        let (issues, counts) = run_test_blocks(&stmts);
        // the candle chart, and the study with panes, points and a seek target
        assert_eq!(counts.blocks, 2);
        assert!(
            issues.is_empty(),
            "chart harness assertions failed: {:?}",
            issues.iter().map(|i| i.summary()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn style_token_check_catches_typos() {
        let dir = std::env::temp_dir().join(format!("crow_css_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("app.css");
        std::fs::write(&f, ":root { --crow-accnet: #fff; --crow-up: #0f0; --crow-brand: red }").unwrap();
        let found = check_style_tokens(f.to_str().unwrap());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, "--crow-accnet");
        assert_eq!(found[0].1, "--crow-accent");
        assert_eq!(found[1].0, "--crow-brand");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unguarded_staleness_flags_flow_and_guard_clears() {
        // A read flows through arithmetic into a decision: flagged.
        let src = "use db\nconn = connect['sqlite://x.db']\npx = query[conn, 'SELECT last FROM ticks']\nnotional = px.last * 100.0\nif notional gt 1000.0\n    log['big']\n";
        let stmts = crate::build(src).unwrap();
        let issues = find_unguarded_staleness(&stmts);
        assert!(
            issues.iter().any(|i| matches!(i, Issue::UnguardedStaleness { var, .. } if var == "notional")),
            "expected staleness finding, got {:?}", issues
        );

        // Same program with a freshness guard: clean.
        let src2 = "use db\nconn = connect['sqlite://x.db']\npx = query[conn, 'SELECT last FROM ticks']\nif now[] - captured[px] gt 10.0\n    log['stale']\nnotional = px.last * 100.0\nif notional gt 1000.0\n    log['big']\n";
        let stmts2 = crate::build(src2).unwrap();
        assert!(
            find_unguarded_staleness(&stmts2).is_empty(),
            "a captured[] guard should clear the finding"
        );
    }

    #[test]
    fn test_blocks_run_truths_laws_and_scenarios() {
        let src = "fn fee[notional]\n    if notional lt 0\n        return error['negative', 'validation']\n    return max[1.0, notional * 0.001]\ntest[n]\n    fee[100.0] eq 1.0\n    fee[-5.0].kind eq 'validation'\n    if n gte 0.0\n        fee[n] gte 1.0\n\ntest floor_holds[]\n    assert[fee[100.0] eq 1.0]\n";
        let stmts = crate::build(src).unwrap();
        let (issues, counts) = run_test_blocks(&stmts);
        assert!(issues.is_empty(), "expected all truths to hold, got {:?}", issues);
        assert_eq!(counts.blocks, 2);
        // (the line under the precondition is a truth too; it had not been)
        assert_eq!(counts.truths, 3, "two bare boolean lines are truths, and the one under the law's precondition a third");
        assert_eq!(counts.laws, 1, "the parameterized block is a law");
        assert!(counts.inputs_run > 1, "law must run over generated inputs");
    }

    #[test]
    fn app_harness_click_state_html() {
        let src = "use web, ui\n\nstatus = 'ready'\n\nfn go[]\n    status = 'loading'\n\nview render[]\n    return div[h1['Book'], p['s: `status`']]\n\ntest refresh_flow[]\n    a = app[render]\n    assert['ready' in html[a]]\n    click[a, go]\n    assert[a.status eq 'loading']\n    assert['loading' in html[a]]\n";
        let stmts = crate::build(src).unwrap();
        let (issues, counts) = run_test_blocks(&stmts);
        assert!(issues.is_empty(), "harness scenario should pass, got {:?}", issues);
        assert_eq!(counts.blocks, 1);
    }

    #[test]
    fn app_harness_later_runs_inline() {
        // The handler schedules slow work with later[]; in tests it runs
        // inline, so the state is updated by the next line — deterministic.
        let src = "use web, ui\n\nstatus = 'ready'\n\nfn slow_work[]\n    status = 'updated'\n\nfn go[]\n    later[slow_work]\n\nview render[]\n    return div[p['`status`']]\n\ntest refresh[]\n    a = app[render]\n    click[a, go]\n    assert[a.status eq 'updated']\n";
        let stmts = crate::build(src).unwrap();
        let (issues, _) = run_test_blocks(&stmts);
        assert!(issues.is_empty(), "later must run inline in tests, got {:?}", issues);
    }

    #[test]
    fn failing_truth_reports_operands() {
        let src = "fn fee[n]\n    return n * 2.0\ntest[]\n    fee[2.0] eq 5.0\n";
        let stmts = crate::build(src).unwrap();
        let (issues, _) = run_test_blocks(&stmts);
        assert_eq!(issues.len(), 1);
        let d = format!("{:?}", issues[0]);
        assert!(d.contains("left:") && d.contains("4") && d.contains("right:") && d.contains("5"),
            "failure must show both operands, got {}", d);
    }

    #[test]
    fn failing_law_reports_the_input() {
        let src = "fn half[x]\n    return x / 2\ntest[n]\n    half[4] eq 2\n    half[n] gt 0\n";
        let stmts = crate::build(src).unwrap();
        let (issues, _) = run_test_blocks(&stmts);
        assert_eq!(issues.len(), 1, "law fails at some generated input");
        let d = format!("{:?}", issues[0]);
        assert!(d.contains("at n ="), "must report the failing input, got {}", d);
    }

    #[test]
    fn stale_snapshot_detected_and_refresh_clears_it() {
        // trades queried once at startup, served by the view forever → flagged.
        let src = "use web, ui, db\n\nconn = connect['sqlite://x.db']\ntrades = query[conn, 'SELECT * FROM trades']\n\nview render[]\n    return div[table[trades]]\n\nserve[3000]\n";
        let stmts = crate::build(src).unwrap();
        let mut ctx = TypeContext::new();
        ctx.infer_program(&stmts);
        let fn_lines = find_fn_lines(&stmts);
        let issues = find_stale_snapshots(&ctx, &stmts, &fn_lines);
        assert!(
            issues.iter().any(|i| matches!(i,
                Issue::StaleSnapshot { view, var, source_line, .. }
                    if view == "render" && var == "trades" && *source_line == 4)),
            "expected stale snapshot on trades, got {:?}",
            issues
        );

        // Same program plus a handler that re-queries → hazard cleared.
        let src2 = "use web, ui, db\n\nconn = connect['sqlite://x.db']\ntrades = query[conn, 'SELECT * FROM trades']\n\nfn refresh[]\n    trades = query[conn, 'SELECT * FROM trades']\n\nview render[]\n    return div[table[trades], button['refresh', click = refresh]]\n\nserve[3000]\n";
        let stmts2 = crate::build(src2).unwrap();
        let mut ctx2 = TypeContext::new();
        ctx2.infer_program(&stmts2);
        let issues2 = find_stale_snapshots(&ctx2, &stmts2, &find_fn_lines(&stmts2));
        assert!(
            !issues2.iter().any(|i| matches!(i, Issue::StaleSnapshot { .. })),
            "handler refresh should clear the hazard, got {:?}",
            issues2
        );
    }

    #[test]
    fn blocking_in_a_handler_detected_transitively() {
        let src = "use web, ui\n\ncount = 0\n\nfn slow_fetch[]\n    sleep[2]\n\nfn refresh_data[]\n    slow_fetch[]\n\nview render[]\n    return div[p['count: `count`'], button['refresh', click = refresh_data]]\n\nserve[3000]\n";
        let stmts = crate::build(src).unwrap();
        let mut ctx = TypeContext::new();
        ctx.infer_program(&stmts);
        let fn_lines = find_fn_lines(&stmts);
        let issues = find_blocking_in_handlers(&ctx, &fn_lines);
        // The handler reaches sleep through a helper — flagged with the path.
        assert!(
            issues.iter().any(|i| matches!(i,
                Issue::BlockingInHandler { handler, builtin, path, .. }
                    if handler == "refresh_data" && builtin == "sleep"
                       && path == &vec!["refresh_data".to_string(), "slow_fetch".to_string(), "sleep".to_string()])),
            "expected transitive blocking issue, got {:?}",
            issues
        );
        // A view is no root: one that waited would not have been lowered.
        assert!(
            !issues.iter().any(|i| matches!(i,
                Issue::BlockingInHandler { handler, .. } if handler == "render")),
            "render is a view, never a root"
        );
    }

    /// A handler waits where a string or a named argument writes the call
    /// too.
    #[test]
    fn a_wait_written_in_a_string_is_a_wait() {
        let src = "use web, ui\n\ntold = ''\n\nfn slow[]\n    told = 'waited `sleep[2]`'\n\nview render[]\n    return div[p[told], button['go', click = slow]]\n\nserve[3000]\n";
        let stmts = crate::build(src).unwrap();
        let mut ctx = TypeContext::new();
        ctx.infer_program(&stmts);
        let issues = find_blocking_in_handlers(&ctx, &find_fn_lines(&stmts));
        assert!(issues.iter().any(|i| matches!(i, Issue::BlockingInHandler { handler, builtin, .. } if handler == "slow" && builtin == "sleep")), "{:?}", issues);
    }

    /// A view that waits, queries or reads a file never reaches the checker:
    /// the compiler refuses it first, so the checker's own rules for one
    /// (a view-rooted blocking finding, a remote query in a view and its
    /// `--- crow: remote-render` acknowledgment) could never fire, and are
    /// gone
    #[test]
    fn the_compiler_refuses_a_view_that_waits_or_queries_before_the_checker() {
        for src in [
            "use web, ui\nfn slow[]\n    sleep[1]\n    return 'done'\nview home[]\n    return p[slow[]]\npage['/', home]\n",
            "use web, ui, db\npg = connect['postgres://prod/trading']\nview home[]\n    rows = query[pg, 'SELECT 1 AS a']\n    return p['`len[rows]`']\npage['/', home]\n",
            "use web, ui\nview home[]\n    return p[read['notes.txt']]\npage['/', home]\n",
        ] {
            let stmts = crate::lower::lower_program(&crate::build(src).unwrap()).unwrap();
            let refused = crate::infer_and_validate(&stmts, false).err().unwrap_or_default();
            assert!(refused.contains("a view shows the page's state and does nothing else"), "{}\n{}", src, refused);
        }
    }

    /// Helper: parse source, run type inference, return (stmts, ctx)
    fn parse_and_infer(src: &str) -> (Vec<Stmt>, TypeContext) {
        let mut lexer = crate::lexer::Lexer::new(src);
        let tokens = lexer.tokenize().unwrap();
        let mut parser = crate::parser::Parser::new(tokens);
        let stmts = parser.parse().unwrap();
        let mut ctx = TypeContext::new();
        ctx.infer_program(&stmts);
        (stmts, ctx)
    }

    // === Purity detection ===

    #[test]
    fn test_pure_function() {
        let (_, ctx) = parse_and_infer("fn add[a, b]\n    a + b\nx = add[1, 2]\n");
        let pure = find_pure_functions(&ctx);
        assert!(pure.contains("add"), "add should be pure");
    }

    #[test]
    fn test_impure_function_log() {
        let (_, ctx) = parse_and_infer("fn greet[name]\n    log['hi {name}']\n");
        let pure = find_pure_functions(&ctx);
        assert!(!pure.contains("greet"), "greet calls log, should be impure");
    }

    /// A password hash is salted afresh each call; a digest is not
    #[test]
    fn a_password_hash_is_not_pure() {
        let src = "fn digest[pw]\n    return hash[pw, 'password']\nfn sum[pw]\n    return hash[pw, 'sha256']\nlog[sum[digest['a']]]\n";
        let stmts = crate::build(src).unwrap();
        let mut ctx = TypeContext::new();
        ctx.infer_program(&stmts);
        let pure = find_pure_functions(&ctx);
        assert!(!pure.contains("digest"), "a salted hash is random");
        assert!(pure.contains("sum"), "a digest is pure");
    }

    /// A function that acts where a string or a named argument writes the
    /// call, through a module's name, or by handing a function that does is
    /// no pure function: `crow check` calls the pure ones itself, on inputs
    /// it makes up.
    #[test]
    fn a_function_that_acts_through_a_string_or_a_module_is_not_pure() {
        let src = "use db\nuse db as store\n\nfn in_text[path]\n    return 'gone: `rm[path]`'\nfn quits[code]\n    return 'bye `exit[code]`'\nfn by_module[path]\n    c = db.connect['sqlite://`path`']\n    return 1\nfn by_alias[path]\n    c = store.connect['sqlite://`path`']\n    return 1\nfn noisy[x]\n    log[x]\n    return x gt 1\nfn by_value[xs]\n    return any[xs, noisy]\nfn by_option[x]\n    return fmt[x, decimals = len['`rm[x]`']]\nstruct Bar [log]\nfn plain[b, i]\n    return b.log[i] + len['`i`']\nif false\n    log[in_text['z'], quits[1], by_module['z'], by_alias['z'], by_value[[1, 2]], by_option['1.5'], plain[Bar[[1, 2]], 0]]\n";
        let (_, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let kept: Vec<&str> = ["in_text", "quits", "by_module", "by_alias", "noisy", "by_value", "by_option", "plain"].into_iter().filter(|n| pure.contains(*n)).collect();
        assert_eq!(kept, ["plain"], "a field named as a builtin is no call of it");
    }

    /// The standard library's own layer acts too: a function that stores a
    /// file, starts a command or opens a connection through it is no pure
    /// function (`crow check` had run each on inputs it made up, writing
    /// files named after them and handing them to the shell), and neither is
    /// one that answers by the run. A program that does not use the layer
    /// may call a function of its own what the layer calls one: that is
    /// pure where its body is.
    #[test]
    fn a_function_that_acts_through_the_librarys_layer_is_not_pure() {
        let src = "use sys\n\nfn keeps[path]\n    k = store[path, bytes['x']]\n    return k.ok\nfn keeps_named[path]\n    k = sys.store[path, bytes['x']]\n    return k.ok\nfn begins[command]\n    p = start[command]\n    return p.ok\nfn opens[host]\n    s = open[host, 80, false, 1.0]\n    return s.ok\nfn whose[n]\n    return '`n` `process[]`'\nfn plain[t]\n    return hex[bytes[t]]\nif false\n    log[keeps['a'], keeps_named['a'], begins['a'], opens['a'], whose[1], plain['a']]\n";
        let (_, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let kept: Vec<&str> = ["keeps", "keeps_named", "begins", "opens", "whose", "plain"].into_iter().filter(|n| pure.contains(*n)).collect();
        assert_eq!(kept, ["plain"]);
        let own = "fn link[a, b]\n    return a + b\nfn start[n]\n    return n + 1\nfn uses[a]\n    return link[start[a], 1]\nlog[uses[1]]\n";
        let (_, ctx) = parse_and_infer(own);
        assert_eq!(find_pure_functions(&ctx).into_iter().collect::<Vec<_>>(), ["link", "start", "uses"]);
    }

    /// A function that calls itself where a string writes the call, or
    /// hands itself on, is recursive: probed at the ints' edges it had run
    /// off the stack.
    #[test]
    fn a_function_that_calls_itself_in_a_string_is_recursive() {
        let src = "fn down[n]\n    if n eq 0\n        return ''\n    return 'x`down[n - 1]`'\nfn flat[n]\n    return 'x`n`'\nlog[down[2], flat[2]]\n";
        let (_, ctx) = parse_and_infer(src);
        assert_eq!(find_recursive_functions(&ctx).into_iter().collect::<Vec<_>>(), ["down"]);
    }

    #[test]
    fn test_impure_transitive() {
        let src = "fn inner[]\n    log['x']\nfn outer[]\n    inner[]\n";
        let (_, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        assert!(!pure.contains("outer"), "outer calls impure inner, should be impure");
        assert!(!pure.contains("inner"), "inner calls log, should be impure");
    }

    #[test]
    fn test_mixed_purity() {
        let src = "fn pure_fn[x]\n    x + 1\nfn impure_fn[x]\n    log[x]\nx = pure_fn[5]\n";
        let (_, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        assert!(pure.contains("pure_fn"));
        assert!(!pure.contains("impure_fn"));
    }

    // === Recursion detection ===

    #[test]
    fn test_direct_recursion() {
        let src = "fn fib[n]\n    if n lte 1\n        return n\n    return fib[n - 1] + fib[n - 2]\nlog[fib[5]]\n";
        let (_, ctx) = parse_and_infer(src);
        let recursive = find_recursive_functions(&ctx);
        assert!(recursive.contains("fib"), "fib should be detected as recursive");
    }

    #[test]
    fn test_non_recursive() {
        let src = "fn double[x]\n    x * 2\nx = double[5]\n";
        let (_, ctx) = parse_and_infer(src);
        let recursive = find_recursive_functions(&ctx);
        assert!(!recursive.contains("double"), "double should not be recursive");
    }

    #[test]
    fn test_indirect_recursion() {
        let src = "fn a[n]\n    if n lte 0\n        return 0\n    b[n - 1]\nfn b[n]\n    a[n - 1]\nlog[a[3]]\n";
        let (_, ctx) = parse_and_infer(src);
        let recursive = find_recursive_functions(&ctx);
        assert!(recursive.contains("a"), "a should be detected as indirectly recursive");
        assert!(recursive.contains("b"), "b should be detected as indirectly recursive");
    }

    // === Static checks: unused variables ===

    #[test]
    fn test_unused_var_in_function() {
        let src = "fn foo[x]\n    temp = 5\n    x + 1\nresult = foo[3]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        let unused: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::UnusedVariable { var, .. } if var == "temp")).collect();
        assert!(!unused.is_empty(), "should detect unused 'temp'");
    }

    #[test]
    fn test_unused_param() {
        let src = "fn foo[x, y]\n    x + 1\nresult = foo[1, 2]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        let unused: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::UnusedVariable { var, .. } if var == "y")).collect();
        assert!(!unused.is_empty(), "should detect unused param 'y'");
    }

    /// A route calls its handler with the request, read or not: an unread
    /// request is no finding (the fix it had offered, removing it, makes a
    /// handler no route can call)
    #[test]
    fn a_route_handlers_unread_request_is_no_finding() {
        let src = "use web\nfn health[req]\n    return text['ok']\nfn other[req, extra]\n    return text['ok']\nroute['/health', health]\nroute['/limited', health, limit = 5]\nserve[3000]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        assert!(!issues.iter().any(|i| matches!(i, Issue::UnusedVariable { func, .. } if func == "health")), "{:?}", issues.iter().map(|i| i.summary()).collect::<Vec<_>>());
        // a function no route calls is checked as any other
        assert!(issues.iter().any(|i| matches!(i, Issue::UnusedVariable { func, var, .. } if func == "other" && var == "extra")));
    }

    /// In a program that holds state, a function's assignment to a fact
    /// writes the fact, whatever calls the function (the lowering's rule,
    /// spec Function Scope): a helper that only the top level calls, or
    /// that nothing calls, had been told its write was an unused variable
    /// (`say has unused variable 'status'`). A helper's own local, never
    /// read, is still one; so is a script's function's local named like
    /// its top level's variable, which it has nothing to do with.
    #[test]
    fn a_fact_a_helper_writes_is_no_unused_variable() {
        let unused = |src: &str| -> Vec<(String, String)> {
            let (stmts, ctx) = parse_and_infer(src);
            run_static_checks(&ctx, &stmts)
                .into_iter()
                .filter_map(|i| match i {
                    Issue::UnusedVariable { func, var, .. } => Some((func, var)),
                    _ => None,
                })
                .collect()
        };
        let app = "use web, ui\nstatus = ''\nfn say[msg]\n    status = msg\nsay['ready']\nview render[]\n    return p['`status`']\npage['/', render]\n";
        assert!(unused(app).is_empty(), "{:?}", unused(app));
        let uncalled = app.replace("say['ready']\n", "");
        assert!(unused(&uncalled).is_empty(), "{:?}", unused(&uncalled));
        let with_local = app.replace("    status = msg\n", "    other = msg\n    status = msg\n");
        assert_eq!(unused(&with_local), vec![("say".to_string(), "other".to_string())]);
        let script = "steps = 0\nfn played[n]\n    steps = n * 2\n    return n\nlog[played[3], steps]\n";
        assert_eq!(unused(script), vec![("played".to_string(), "steps".to_string())]);
    }

    #[test]
    fn test_no_false_positive_used_var() {
        let src = "fn add[a, b]\n    a + b\nresult = add[1, 2]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        let unused_in_add: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::UnusedVariable { func, .. } if func == "add")).collect();
        assert!(unused_in_add.is_empty(), "add uses both params, no unused vars expected");
    }

    /// The advice for an unused variable names a form that parses and that
    /// the check leaves be: `_kept`. It had said "use _", and `_ = …` parses
    /// nowhere; nor may it lead to the call alone on its line, which hands
    /// a failure on (the top level halts on it)
    #[test]
    fn an_unused_variables_advice_names_a_form_that_parses_and_is_left_be() {
        let src = "fn tidy[path]\n    _kept = rm[path]\n    swept = rm[path]\n    return 1\nlog[tidy['x.tmp']]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        let unused: Vec<&Issue> = issues.iter().filter(|i| matches!(i, Issue::UnusedVariable { .. })).collect();
        assert_eq!(unused.len(), 1, "{:?}", unused);
        assert!(matches!(unused[0], Issue::UnusedVariable { var, .. } if var == "swept"), "{:?}", unused);
        let advice = unused[0].suggest();
        assert!(advice.contains("'_swept'") && !advice.contains("use _"), "{}", advice);
        // the form it names parses, and the check leaves it be
        let renamed = src.replace("swept = rm[path]", "_swept = rm[path]");
        let (stmts, ctx) = parse_and_infer(&renamed);
        assert!(!run_static_checks(&ctx, &stmts).iter().any(|i| matches!(i, Issue::UnusedVariable { .. })));
        assert!(crate::build("_ = 3\n").is_err(), "a bare _ is no name");
        let (stmts, ctx) = parse_and_infer("fn on_pick[_value]\n    return 1\nlog[on_pick[2]]\n");
        assert!(!run_static_checks(&ctx, &stmts).iter().any(|i| matches!(i, Issue::UnusedVariable { .. })), "a parameter kept for its callers");
    }

    #[test]
    fn test_unused_var_top_level() {
        let src = "x = 42\ny = 10\nlog[y]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        let unused: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::UnusedVariable { var, func, .. } if var == "x" && func == "<top-level>")).collect();
        assert!(!unused.is_empty(), "should detect unused top-level 'x'");
    }

    // === Static checks: unreachable code ===

    #[test]
    fn test_unreachable_after_return() {
        let src = "fn foo[x]\n    return x\n    y = 5\nresult = foo[1]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        let unreachable: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::UnreachableCode { .. })).collect();
        assert!(!unreachable.is_empty(), "should detect unreachable code after return");
    }

    #[test]
    fn test_no_unreachable_normal() {
        let src = "fn foo[x]\n    y = x + 1\n    return y\nresult = foo[1]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let issues = run_static_checks(&ctx, &stmts);
        let unreachable: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::UnreachableCode { .. })).collect();
        assert!(unreachable.is_empty(), "no unreachable code expected");
    }

    // === Edge case generation ===

    #[test]
    fn test_edge_case_crash_detected() {
        let src = "fn share[a, b]\n    a / b\nresult = share[1, 2]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let recursive = find_recursive_functions(&ctx);
        let (issues, _snapshots) = run_edge_cases(&stmts, &pure, &recursive);
        let crashes: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::EdgeCaseCrash { error, .. } if error.contains("division by zero"))).collect();
        assert!(!crashes.is_empty(), "share should crash dividing by zero");
    }

    /// Ints grow: a sum of the largest ints is a whole number past 64 bits,
    /// no crash (it had stopped with an overflow)
    #[test]
    fn test_edge_case_a_sum_of_the_largest_ints_grows() {
        let src = "fn add[a, b]\n    a + b\nresult = add[1, 2]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let recursive = find_recursive_functions(&ctx);
        let (issues, _snapshots) = run_edge_cases(&stmts, &pure, &recursive);
        let crashes: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::EdgeCaseCrash { .. })).collect();
        assert!(crashes.is_empty(), "{:?}", crashes);
    }

    #[test]
    fn test_edge_case_empty_array_crash() {
        let src = "fn first[items]\n    return items[0]\nnums = [1, 2]\nresult = first[nums]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let recursive = find_recursive_functions(&ctx);
        let (issues, _) = run_edge_cases(&stmts, &pure, &recursive);
        let crashes: Vec<_> = issues.iter().filter(|i| matches!(i, Issue::EdgeCaseCrash { error, .. } if error.contains("index 0 is out of range for an array of 0 items"))).collect();
        assert!(!crashes.is_empty(), "first[[]] should crash with index out of bounds");
    }

    #[test]
    fn test_edge_case_skips_recursive() {
        let src = "fn fib[n]\n    if n lte 1\n        return n\n    return fib[n - 1] + fib[n - 2]\nlog[fib[5]]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let recursive = find_recursive_functions(&ctx);
        let (issues, snapshots) = run_edge_cases(&stmts, &pure, &recursive);
        assert!(issues.is_empty(), "recursive fib should be skipped, no issues");
        assert!(snapshots.is_empty(), "recursive fib should be skipped, no snapshots");
    }

    #[test]
    fn test_edge_case_skips_impure() {
        let src = "fn greet[name]\n    log['hi {name}']\ngreet['world']\n";
        let (stmts, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let recursive = find_recursive_functions(&ctx);
        let (issues, snapshots) = run_edge_cases(&stmts, &pure, &recursive);
        assert!(issues.is_empty(), "impure greet should not be tested");
        assert!(snapshots.is_empty(), "impure greet should not be tested");
    }

    /// Each probed function's answers, by its name.
    type Answers = BTreeMap<String, Vec<(String, String)>>;

    /// The probes' findings and answers, and whether any of them is the
    /// lowering's slip — an int and a float met with no conversion between.
    fn probed(src: &str) -> (Vec<Issue>, Answers) {
        let (stmts, ctx) = parse_and_infer(src);
        let pure = find_pure_functions(&ctx);
        let recursive = find_recursive_functions(&ctx);
        let (issues, snapshots) = run_edge_cases(&stmts, &pure, &recursive);
        let unconverted: Vec<&Issue> = issues.iter().filter(|i| matches!(i, Issue::EdgeCaseCrash { error, .. } if error.contains("without a conversion"))).collect();
        assert!(unconverted.is_empty(), "{:?}", unconverted);
        (issues, snapshots)
    }

    /// A function only a test calls is probed as its test types it: the
    /// probes call the program as `crow run` lowers it, every call in it
    /// typing what it calls. Lowered from the declarations alone, `nice`
    /// and `ticks` had had no types, their bodies no conversion, and every
    /// check had said `nice[1]` stops with "an int met a float in 'pow'
    /// without a conversion — a bug in Crow" and `ticks[0, 1, 0]` the same
    /// in 'add' (Lory's solid.co, plot.co).
    #[test]
    fn a_function_only_a_test_calls_is_probed_as_the_test_types_it() {
        let (_, snapshots) = probed("use math\n\nfn nice[rough]\n    if rough lte 0.0\n        return 1.0\n    return 10.0 ^ floor[log10[rough]]\n\nfn ticks[lo, hi, n]\n    return lo + hi / max[1.0, 0.0 + n]\n\ntest scale[]\n    nice[0.3] eq 0.1\n    ticks[0.0, 1.0, 4] eq 0.25\n");
        assert!(snapshots.get("nice").is_some_and(|s| s.iter().any(|(i, o)| i == "nice[1]" && o == "1")), "{:?}", snapshots);
        assert!(snapshots.get("ticks").is_some_and(|s| s.iter().any(|(i, o)| i == "ticks[0, 1, 0]" && o == "1")), "{:?}", snapshots);
    }

    /// A function only the top level calls is probed as the top level types
    /// it, the top level never run (Lory's `sphere[0, 1]` had stopped in
    /// 'div', its `n` an int its body had no conversion of).
    #[test]
    fn a_function_only_the_top_level_calls_is_probed_as_it_types_it() {
        let (_, snapshots) = probed("fn share[r, n]\n    return r / n * 2.0\n\nlog[share[1.0, 4]]\n");
        assert!(snapshots.get("share").is_some_and(|s| s.iter().any(|(i, o)| i == "share[1, 1]" && o == "2")), "{:?}", snapshots);
    }

    /// A vector of floats is handed as the program holds one, a tensor whose
    /// items read as floats: a list of ints had been read item by item as
    /// ints, which met the body's floats unconverted (Lory's `_unit[[1, 2,
    /// 3]]`, in 'div'). An index past its end is still the crash it is.
    #[test]
    fn a_vector_of_floats_is_probed_with_floats() {
        let (issues, snapshots) = probed("use math\n\nfn _dot[a, b]\n    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]\n\nfn _unit[a]\n    n = sqrt[_dot[a, a]]\n    if n eq 0.0\n        return [0.0, 1.0, 0.0]\n    return [a[0] / n, a[1] / n, a[2] / n]\n\nlog[_unit[[-0.4, -1.0, -0.3]]]\n");
        assert!(snapshots.get("_dot").is_some_and(|s| s.iter().any(|(i, o)| i == "_dot[[1, 2, 3], [1, 2, 3]]" && o == "14")), "{:?}", snapshots);
        assert!(snapshots.get("_unit").is_some_and(|s| s.iter().any(|(i, _)| i == "_unit[[1, 2, 3]]")), "{:?}", snapshots);
        assert!(issues.iter().any(|i| matches!(i, Issue::EdgeCaseCrash { func, error, .. } if func == "_unit" && error.contains("out of range"))), "{:?}", issues);
    }

    // === Full pipeline ===

    /// The probes see a program's declarations as its tests do — imports,
    /// derivations and facts included, so a ui app's declarations lower and
    /// its pure functions are probed — but never probe a view: rendering one
    /// computes the derivations it reads (a clock here, the databases in
    /// finch) twice per probe. The view is not reported nondeterministic
    /// and the pure function is probed.
    #[test]
    fn the_probes_lower_a_ui_app_and_leave_its_views_alone() {
        let src = "use web, ui\nn = 0\nderive stamp\n    return fmt[now[], style = 'iso']\nfn half[x]\n    return x / 2.0\nlog[half[4.0]]\nview v[]\n    return p['`stamp` `n`']\npage['/', v]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let result = run_check(&stmts, &ctx, false, &|_| None);
        assert!(!result.issues.iter().any(|i| matches!(i, Issue::Nondeterministic { .. })), "{:?}", result.issues);
        assert!(result.edge_cases_generated > 0, "the pure function was not probed");
    }

    #[test]
    fn test_run_check_clean_program() {
        let src = "fn double[x]\n    x * 2\nresult = double[5]\nlog[result]\n";
        let (stmts, ctx) = parse_and_infer(src);
        let result = run_check(&stmts, &ctx, false, &|_| None);
        assert!(result.pure_fns.contains("double"));
        assert!(result.total_functions == 1);
    }
}