/// `crow fix` — apply a chosen option from a hazard's fix menu, then
/// self-verify: the file must still parse and a re-run of the checks must no
/// longer report the hazard. Nothing is applied silently; every action taken
/// is reported back.

use crate::ast::{BinOp, Expr, Stmt};
use std::fmt::Write as _;

use super::report;
use super::sql_facts::{self, ParamLit, Rhs, SetVal, SqlCall, SqlKind};
use super::{FixKind, Hazard, HazardKind};

/// Where `crow fix` writes a constraint migration, and how it lands: the
/// check's report names the same file and the same command, read the same
/// way. A database's migrations go in `migrations/`, applied as `crow db
/// apply` applies a directory, each recorded in `_crow_migrations` (a fix
/// had run its statement unrecorded, so the next `crow db apply` ran it
/// again: "index … already exists"). An offline schema's — `--db
/// migrations://dir`, or a directory — go in that directory, which is the
/// schema the check reads; there is no database to apply them to (the
/// url had been handed to `connect`: "unknown database URL scheme").
pub struct Migrations {
    pub dir: String,
    /// The database the directory is applied to, when there is one.
    pub apply_to: Option<String>,
    /// The directory is the schema the check reads.
    pub offline: bool,
}

impl Migrations {
    pub fn for_url(db_url: Option<&str>) -> Migrations {
        let offline = |dir: &str| Migrations { dir: dir.to_string(), apply_to: None, offline: true };
        match db_url {
            Some(url) => match url.strip_prefix("migrations://") {
                Some(dir) => offline(dir),
                None if std::path::Path::new(url).is_dir() => offline(url),
                None => Migrations { dir: "migrations".to_string(), apply_to: Some(url.to_string()), offline: false },
            },
            None => Migrations { dir: "migrations".to_string(), apply_to: None, offline: false },
        }
    }

    /// The file the migration named `name` is written as: numbered one past
    /// the directory's highest (`0001_one_active_per_symbol.sql` in an
    /// empty one), as wide as that one is written, as `crow db apply` runs
    /// them in name order. A number may be a moment (`20261226120000_…`).
    pub fn next_path(&self, name: &str) -> String {
        let number = |file: String| -> Option<(u64, usize)> {
            let digits: String = file.chars().take_while(|c| c.is_ascii_digit()).collect();
            Some((digits.parse().ok()?, digits.len()))
        };
        let highest = std::fs::read_dir(&self.dir).into_iter().flatten().filter_map(|e| number(e.ok()?.file_name().to_string_lossy().to_string())).max();
        let (next, wide) = highest.map_or((1, 4), |(n, wide)| (n + 1, wide));
        format!("{}/{:0wide$}_{}.sql", self.dir.trim_end_matches('/'), next, name)
    }
}

pub fn apply(
    file: &str,
    source: &str,
    db_url: Option<&str>,
    hazard_n: usize,
    option_m: usize,
) -> Result<String, String> {
    let result = super::run(file, source, db_url)?.whole()?;
    let migrations = Migrations::for_url(db_url);
    let ordered = report::ordered(&result.hazards);
    let Some(hazard) = ordered.get(hazard_n.wrapping_sub(1)) else {
        return Err(format!(
            "no hazard #{} — crow check reported {} finding{}",
            hazard_n,
            ordered.len(),
            if ordered.len() == 1 { "" } else { "s" }
        ));
    };
    let options = report::fix_options(&hazard.kind, &migrations);
    let Some(option) = options.get(option_m.wrapping_sub(1)) else {
        return Err(format!(
            "hazard #{} has {} option{} — asked for option {}",
            hazard_n,
            options.len(),
            if options.len() == 1 { "" } else { "s" },
            option_m
        ));
    };

    let mut log = String::new();
    match &option.kind {
        FixKind::Migration { name, sql } => {
            apply_migration(name, sql, &migrations, &mut log)?;
            reverify(file, source, db_url, hazard, &mut log)?;
        }
        FixKind::Fusion => match &hazard.kind {
            HazardKind::LostUpdate { .. } => {
                let new_source = fuse_lost_update(source, hazard)?;
                write_program(file, source, &new_source)?;
                writeln!(log, "rewrote {} — arithmetic moved into the UPDATE", file).ok();
                reverify(file, &new_source, db_url, hazard, &mut log)?;
            }
            HazardKind::WriteSkew { table, .. } => {
                writeln!(
                    log,
                    "this rewrite is not automated yet — the manual fusion for {}:",
                    table
                )
                .ok();
                writeln!(
                    log,
                    "  replace the query + if + INSERT with one statement:\n  INSERT INTO {} (…) SELECT …\n  WHERE NOT EXISTS (<your check's WHERE clause>)\n  note: on postgres this still needs the option-1 constraint to be race-proof",
                    table
                )
                .ok();
            }
            _ => return Err("no automated fusion for this hazard kind".into()),
        },
        FixKind::TransactWrap => match &hazard.kind {
            HazardKind::UnpairedWrites { write_lines, .. } => {
                let new_source = wrap_in_transact(source, write_lines)?;
                write_program(file, source, &new_source)?;
                writeln!(log, "rewrote {} — writes wrapped in transact[…]", file).ok();
                reverify(file, &new_source, db_url, hazard, &mut log)?;
            }
            _ => {
                writeln!(
                    log,
                    "not automated for this shape yet — put the read and the write in a named fn and run it with transact[conn, fn]:"
                )
                .ok();
                writeln!(log, "  {}", option.body.join("\n  ")).ok();
                writeln!(
                    log,
                    "  the function is handed the transaction alone, so it reads no value of the program's"
                )
                .ok();
            }
        },
        FixKind::Advice => {
            writeln!(log, "this option is guidance, not a rewrite:").ok();
            writeln!(log, "  {}", option.headline).ok();
        }
    }
    Ok(log)
}

/// Write a rewritten program, unless it is one Crow refuses where it did
/// not refuse the program as it was.
fn write_program(file: &str, before: &str, after: &str) -> Result<(), String> {
    if let Some(refused) = crate::refusal_of(file, after)
        && crate::refusal_of(file, before).is_none()
    {
        return Err(format!("the rewritten program would be refused, so {} is left as it was: {}", file, refused.lines().next().unwrap_or("")));
    }
    crate::write_whole(std::path::Path::new(file), after).map_err(|e| format!("could not write {}: {}", file, e))
}

/// Write the migration as its numbered file, then apply the directory as
/// `crow db apply` does: each file the database has not applied yet, in
/// name order, recorded in `_crow_migrations`. One the database refuses is
/// taken away again: it would stop every apply after it.
fn apply_migration(name: &str, sql: &str, migrations: &Migrations, log: &mut String) -> Result<(), String> {
    std::fs::create_dir_all(&migrations.dir).map_err(|e| format!("could not create {}/: {}", migrations.dir, e))?;
    let path = migrations.next_path(name);
    std::fs::write(&path, format!("{}\n", sql)).map_err(|e| format!("could not write {}: {}", path, e))?;
    writeln!(log, "wrote {}", path).ok();
    match &migrations.apply_to {
        Some(url) => {
            let said = crate::driver::apply_migrations(&migrations.dir, url).map_err(|e| {
                let _ = std::fs::remove_file(&path);
                format!("{}\n  ({} is taken away again)", e, path)
            })?;
            writeln!(log, "{} (crow db apply {} {})", said, migrations.dir, crow_db::shown_url(url)).ok();
        }
        None if migrations.offline => {
            writeln!(log, "the schema read from {}/ holds it now — `crow db apply {} <url>` applies it to a database", migrations.dir, migrations.dir).ok();
        }
        None => {
            writeln!(log, "no --db url — the migration is written, not applied: `crow db apply {} <url>` applies it", migrations.dir).ok();
        }
    }
    Ok(())
}

/// Re-run the checks after a fix; confirm the hazard is gone.
fn reverify(
    file: &str,
    source: &str,
    db_url: Option<&str>,
    fixed: &Hazard,
    log: &mut String,
) -> Result<(), String> {
    // The file must still parse.
    crate::build(source).map_err(|e| format!("fix broke the file — reverted needed: {}", e))?;
    let after = super::run(file, source, db_url)?.whole()?;
    let same_kind_same_place = after.hazards.iter().any(|h| {
        std::mem::discriminant(&h.kind) == std::mem::discriminant(&fixed.kind)
            && h.span.0 == fixed.span.0
    });
    if same_kind_same_place {
        writeln!(
            log,
            "⚠ re-check: the hazard is still reported — the fix did not take"
        )
        .ok();
    } else {
        writeln!(
            log,
            "✓ re-check: hazard no longer reported ({} finding{} remain)",
            after.hazards.len(),
            if after.hazards.len() == 1 { "" } else { "s" }
        )
        .ok();
    }
    Ok(())
}

/// Canonical lost-update fusion:
///   x = query[.. 'SELECT col FROM t WHERE k = ?' ..]
///   d = x.col[0] + delta
///   query[.. 'UPDATE t SET col = ?' .., [d, ..]]
/// becomes an in-database increment, where it writes the same number; the
/// derived assign is removed when it has no other use.
fn fuse_lost_update(source: &str, hazard: &Hazard) -> Result<String, String> {
    let HazardKind::LostUpdate {
        column, read_line, write_line, ..
    } = &hazard.kind
    else {
        return Err("internal: wrong hazard kind".into());
    };

    // Find the UPDATE call and its parameter variable feeding the column.
    let stmts = crate::build(source)?;
    let facts = sql_facts::collect(&stmts);
    let at = |line: usize, kind: SqlKind| facts.calls.iter().find(move |c| c.line == line && c.kind == kind);
    let update = at(*write_line, SqlKind::Update).ok_or("could not re-locate the UPDATE call")?;
    let slot = update
        .set_cols
        .iter()
        .find_map(|(c, v)| match v {
            SetVal::Placeholder(n) if c == column => Some(*n),
            _ => None,
        })
        .ok_or("could not locate the column's placeholder")?;
    let Some(ParamLit::Var(Some(param_var))) = update.params.as_ref().and_then(|p| p.get(slot)) else {
        return Err("the UPDATE parameter is not a plain variable".into());
    };
    // (`balance = balance + ?` moves the row written by what was read of
    // it: one read from another row is not that row's)
    let read = at(*read_line, SqlKind::Select).ok_or("could not re-locate the query it was read by")?;
    if row_of(read).is_none() || row_of(read) != row_of(update) {
        return Err("the row written is not said as the row read is — rewrite it by hand".into());
    }

    // Find `param_var = <read>.col[0] + delta` and extract the delta text.
    // (written twice from one read, the row holds the last alone)
    let between = |c: &SqlCall| *read_line < c.line && c.line < *write_line;
    if facts.calls.iter().any(|c| between(c) && c.kind != SqlKind::Select && (c.table.is_none() || c.table == update.table)) {
        return Err("the row is written between its read and this write — rewrite it by hand".into());
    }
    let (delta, derived) = find_delta(&stmts, param_var, column, read, update)
        .ok_or("what is written is not the column's value as it was read plus a variable, worked out once where it is written — rewrite it by hand")?;

    let mut lines: Vec<String> = source.lines().map(|l| l.to_string()).collect();
    let wl = *write_line - 1; // 0-indexed
    lines[wl] = moved_in_place(&lines[wl], column, slot, param_var, &delta).ok_or_else(|| format!("expected 'SET {} = ?' on line {}, and its parameters in a list beside it", column, write_line))?;

    // Remove the derivation line if the variable has no remaining use.
    let used = lines.iter().enumerate().any(|(i, l)| i + 1 != derived && contains_word(&code_of(l), param_var));
    if !used && lines[derived - 1].trim_start().starts_with(&format!("{} =", param_var)) {
        lines.remove(derived - 1);
    }

    Ok(lines.join("\n") + "\n")
}

/// The row a call's WHERE says, by what it holds each column to; None when
/// it asks more than that, or a value has no name to tell it by.
fn row_of(call: &SqlCall) -> Option<std::collections::BTreeSet<String>> {
    if call.joined || !call.where_more.is_empty() || call.where_eq.is_empty() {
        return None;
    }
    let held = |rhs: &Rhs| match rhs {
        Rhs::Literal(v) => Some(v.clone()),
        Rhs::Placeholder(n) => match call.params.as_ref()?.get(*n)? {
            ParamLit::Var(name) => name.clone(),
            literal => literal.in_sql(),
        },
        Rhs::Expr => None,
    };
    call.where_eq.iter().map(|(col, rhs)| Some(format!("{} = {}", col, held(rhs)?))).collect()
}

/// An UPDATE's line with `col = ?` made `col = col + ?`, and the parameter
/// numbered `slot`, the variable `var`, made `delta`: in the list of
/// parameters alone, as the statement's text may hold the same word (a
/// variable is often named as its column is).
fn moved_in_place(line: &str, col: &str, slot: usize, var: &str, delta: &str) -> Option<String> {
    let set = [format!("SET {} = ?", col), format!(", {} = ?", col)].into_iter().find(|s| line.contains(s.as_str()))?;
    let at = line.find(&set)?;
    // the statement ends at the quote that is not escaped, and its
    // parameters are the list after it
    let b = line.as_bytes();
    let end = (at..b.len()).find(|&i| b[i] == b'\'' && b[i - 1] != b'\\')?;
    let open = end + line[end..].find('[')?;
    let (mut depth, mut quoted, mut from, mut items) = (0usize, false, open + 1, Vec::new());
    for i in open..b.len() {
        match b[i] {
            b'\'' if b[i - 1] != b'\\' => quoted = !quoted,
            _ if quoted => {}
            b'[' => depth += 1,
            b',' if depth == 1 => {
                items.push((from, i));
                from = i + 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    items.push((from, i));
                    break;
                }
            }
            _ => {}
        }
    }
    let (from, to) = *items.get(slot)?;
    let item = &line[from..to];
    if item.trim() != var {
        return None;
    }
    let moved = set.replace("= ?", &format!("= {} + ?", col));
    Some(format!("{}{}{}{}{}", &line[..at], moved, &line[at + set.len()..from], item.replace(var, delta), &line[to..]))
}

/// A line's code: without the text of its strings, but with what their
/// backticks hold, and without its comment.
fn code_of(line: &str) -> String {
    let mut out = String::new();
    let (mut quoted, mut held) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted => {
                chars.next();
            }
            '\'' if !held => quoted = !quoted,
            '`' if quoted => held = !held,
            '-' if !quoted && chars.peek() == Some(&'-') => break,
            _ if quoted && !held => {}
            c => {
                out.push(c);
                continue;
            }
        }
        out.push(' ');
    }
    out
}

/// A name given a value: the line, the block it stands in, and the value of
/// a plain assignment (a loop's variable has none, nor a name whose field or
/// item is set).
struct Given<'a> {
    line: usize,
    block: usize,
    name: String,
    value: Option<&'a Expr>,
}

/// A program's names as its lines give them values, and where each line
/// stands: its block, and the loop around it (0 for none), known by the
/// block of its body.
#[derive(Default)]
struct Walk<'a> {
    line: usize,
    /// The block each block stands in, by number (0 for the program).
    inside: Vec<usize>,
    given: Vec<Given<'a>>,
    places: std::collections::BTreeMap<usize, (usize, usize)>,
}

impl<'a> Walk<'a> {
    fn block(&mut self, stmts: &'a [Stmt], inside: usize, around: usize) {
        self.inside.push(inside);
        let block = self.inside.len();
        for stmt in stmts {
            if let Stmt::Line(n) = stmt {
                self.line = *n;
                continue;
            }
            let line = self.line;
            self.places.entry(line).or_insert((block, around));
            let mut give = |name: &str, value: Option<&'a Expr>| self.given.push(Given { line, block, name: name.to_string(), value });
            match stmt {
                Stmt::Assign { name, value } => give(name, Some(value)),
                Stmt::For { var, .. } => give(var, None),
                Stmt::FieldAssign { object, .. } | Stmt::IndexAssign { object, .. } => {
                    let mut root = object;
                    while let Expr::FieldAccess { object, .. } | Expr::Call { callee: object, .. } = root {
                        root = object;
                    }
                    if let Expr::Ident(name) = root {
                        give(name, None);
                    }
                }
                _ => {}
            }
            match stmt {
                Stmt::If { then_body, else_body, .. } => {
                    self.block(then_body, block, around);
                    self.block(else_body.as_deref().unwrap_or_default(), block, around);
                }
                Stmt::For { body, .. } | Stmt::While { body, .. } => self.block(body, block, self.inside.len() + 1),
                Stmt::FnDecl { body, .. } | Stmt::Derive { body, .. } => self.block(body, 0, 0),
                // (what a collecting loop in it assigns, too)
                _ => {
                    let own = if let Stmt::Assign { name, .. } = stmt { name.as_str() } else { "" };
                    let more = crate::lower::assigned(std::slice::from_ref(stmt)).into_iter().filter(|n| n != own);
                    self.given.extend(more.map(|name| Given { line, block, name, value: None }));
                }
            }
        }
    }

    /// Whether a block is another, or stands in it.
    fn within(&self, mut block: usize, other: usize) -> bool {
        while block != other && block != 0 {
            block = self.inside[block - 1];
        }
        block == other
    }
}

/// The delta `var` is worked out with, `var = read.col[0] + delta` (either
/// operand order), and the line that does — where the statement written
/// with it writes what `col = col + delta` does: worked out from what this
/// read answered, once, in the block of the write, which the read always
/// comes before and no loop does alone, with nothing it stands on given
/// another value by then: the read's answer, the delta, or what says which
/// row.
fn find_delta(stmts: &[Stmt], var: &str, col: &str, read: &SqlCall, update: &SqlCall) -> Option<(String, usize)> {
    let mut walk = Walk::default();
    walk.block(stmts, 0, 0);
    let row = read.result_var.as_deref()?;
    let between: Vec<&Given> = walk.given.iter().filter(|g| read.line < g.line && g.line < update.line).collect();
    let mut of_var = between.iter().filter(|g| g.name == var);
    let (Some(derived), None) = (of_var.next(), of_var.next()) else { return None };
    let Some(Expr::BinOp { left, op: BinOp::Add, right }) = derived.value else { return None };
    let delta = match (left.as_ref(), right.as_ref()) {
        (l, Expr::Ident(d)) if is_first_of(l, row, col) => d,
        (Expr::Ident(d), r) if is_first_of(r, row, col) => d,
        _ => return None,
    };
    let ((read_block, read_loop), (block, write_loop)) = (walk.places.get(&read.line)?, walk.places.get(&update.line)?);
    let moved = |name: &str, from: usize| between.iter().any(|g| g.name == name && g.line > from);
    let mut says_which = update.where_eq.iter().filter_map(|(_, held)| match (held, update.params.as_ref()?) {
        (Rhs::Placeholder(n), params) => match params.get(*n)? {
            ParamLit::Var(name) => name.as_deref(),
            _ => None,
        },
        _ => None,
    });
    let once = derived.block == *block && read_loop == write_loop && walk.within(*block, *read_block);
    let kept = once && !moved(row, read.line) && !moved(delta, derived.line) && !says_which.any(|n| moved(n, read.line));
    kept.then(|| (delta.clone(), derived.line))
}

/// Whether a value is `row.col[0]`.
fn is_first_of(e: &Expr, row: &str, col: &str) -> bool {
    let Expr::Call { callee, args } = e else { return false };
    matches!(args.as_slice(), [Expr::Int(0)])
        && matches!(callee.as_ref(), Expr::FieldAccess { object, field } if field == col && matches!(object.as_ref(), Expr::Ident(name) if name == row))
}

/// Wrap contiguous write lines in a generated fn + transact call. The
/// function stands at the top of the file, where functions are declared, and
/// is handed the transaction alone: a write that reads a value of the
/// program's cannot go in it.
fn wrap_in_transact(source: &str, write_lines: &[usize]) -> Result<String, String> {
    let min = *write_lines.iter().min().unwrap();
    let max = *write_lines.iter().max().unwrap();
    if (max - min + 1) != write_lines.len() {
        return Err(
            "the writes are not on consecutive lines — wrap them in a fn + transact[…] manually"
                .into(),
        );
    }
    let facts = sql_facts::collect(&crate::build(source)?);
    let mut read: Vec<String> = Vec::new();
    for call in facts.calls.iter().filter(|c| write_lines.contains(&c.line)) {
        let values = call.params.as_deref().unwrap_or(if call.slots.is_empty() { &[] } else { &[ParamLit::Var(None)] });
        for v in values {
            if let ParamLit::Var(name) = v {
                let name = name.as_ref().map_or("values it works out".to_string(), |n| format!("'{}'", n));
                if !read.contains(&name) {
                    read.push(name);
                }
            }
        }
    }
    if !read.is_empty() {
        return Err(format!(
            "the writes read {}, and the function transact[…] runs is handed the transaction alone — make them one statement, or run them in a handler, whose writes are one transaction",
            read.join(", ")
        ));
    }
    let lines: Vec<&str> = source.lines().collect();
    let block: Vec<&str> = lines[min - 1..max].to_vec();

    // Connection variable: first arg of the first exec.
    let conn = block[0]
        .trim_start()
        .strip_prefix("query[")
        .and_then(|rest| rest.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|c| block.iter().all(|l| l.trim_start().starts_with(&format!("query[{},", c))))
        .ok_or("the writes are not each a query[…] on one connection — wrap them in a fn + transact[…] manually")?;

    let indent: String = block[0].chars().take_while(|c| c.is_whitespace()).collect();
    let mut fn_name = "run_together".to_string();
    let mut n = 1;
    while source.contains(&format!("fn {}", fn_name)) {
        n += 1;
        fn_name = format!("run_together{}", n);
    }

    // above the statement of the file's own that holds the writes, and the
    // comment on it
    let mut top = min - 1;
    while top > 0 && (lines[top].trim().is_empty() || lines[top].starts_with(char::is_whitespace)) {
        top -= 1;
    }
    while top > 0 && top < min - 1 && lines[top - 1].starts_with("--") {
        top -= 1;
    }

    let mut out: Vec<String> = lines[..top].iter().map(|l| l.to_string()).collect();
    out.push(format!("fn {}[t]", fn_name));
    for l in &block {
        out.push(format!("    {}", l.trim_start().replacen(&format!("[{},", conn), "[t,", 1)));
    }
    out.push(String::new());
    out.extend(lines[top..min - 1].iter().map(|l| l.to_string()));
    out.push(format!("{}transact[{}, {}]", indent, conn, fn_name));
    out.extend(lines[max..].iter().map(|l| l.to_string()));
    Ok(out.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_update_fusion_rewrites_canonically() {
        let src = std::fs::read_to_string("tests/db_check/lost_update.co").unwrap();
        let hazard = Hazard {
            kind: HazardKind::LostUpdate {
                table: "accounts".into(),
                column: "balance".into(),
                read_line: 8,
                write_line: 10,
            },
            file: "lost_update.co".into(),
            span: (8, 10),
        };
        let fused = fuse_lost_update(&src, &hazard).unwrap();
        assert!(fused.contains("SET balance = balance + ? WHERE id = ?"));
        assert!(fused.contains("[amount, acct]"));
        assert!(!fused.contains("bal = "), "derived assign should be removed");
        crate::build(&fused).expect("fused source must still parse");
    }

    /// The variable replaced is the parameter, not the column of its name
    /// in the statement (`SET amount = amount + ?` had been written, over
    /// another column), and what it is replaced by is what its own function
    /// adds; one read from another row is not moved
    #[test]
    fn a_fusion_keeps_the_statement_and_its_own_functions_delta() {
        let one = |name: &str, delta: &str, row: &str| {
            format!("fn {name}[conn, acct, other, {delta}]\n    row = query[conn, 'SELECT balance FROM accounts WHERE id = ?', [acct]]\n    balance = row.balance[0] + {delta}\n    query[conn, 'UPDATE accounts SET balance = ? WHERE id = ?', [balance, {row}]]\n\n")
        };
        let src = format!("use db\n\n{}{}", one("deposit", "amount", "acct"), one("charge", "fee", "acct"));
        let hazard = |read_line: usize| Hazard { kind: HazardKind::LostUpdate { table: "accounts".into(), column: "balance".into(), read_line, write_line: read_line + 2 }, file: "bank.co".into(), span: (read_line, read_line + 2) };
        let fused = fuse_lost_update(&src, &hazard(9)).unwrap();
        assert!(fused.contains("query[conn, 'UPDATE accounts SET balance = balance + ? WHERE id = ?', [fee, acct]]"), "{}", fused);
        assert!(fused.contains(&one("deposit", "amount", "acct")), "the other function is as it was: {}", fused);
        // alone, the derived variable goes too: the column's name in the
        // statements is no use of it
        let alone = fuse_lost_update(&format!("use db\n\n{}", one("deposit", "amount", "acct")), &hazard(4)).unwrap();
        assert!(!alone.contains("balance = row"), "{}", alone);
        let said = fuse_lost_update(&format!("use db\n\n{}", one("deposit", "amount", "other")), &hazard(4)).unwrap_err();
        assert!(said.contains("the row written is not said as the row read is"), "{}", said);
    }

    /// A write is moved into the statement only where it writes the same
    /// number: one worked out in a branch, from a variable changed since, for
    /// another row, or written twice or in a loop from one read had become
    /// another balance, and the check had said the hazard was gone
    #[test]
    fn a_fusion_that_would_write_another_number_is_refused() {
        let read = "    a = query[conn, 'SELECT balance FROM accounts WHERE id = ?', [acct]]\n";
        let fused_in = |body: &str| {
            let src = format!("use db\n\nfn pay[conn, acct, amount, fee, big]\n{}", body);
            let line_of = |what: &str| src.lines().position(|l| l.contains(what)).unwrap() + 1;
            let last = src.lines().count() - src.lines().rev().position(|l| l.contains("UPDATE")).unwrap();
            let kind = HazardKind::LostUpdate { table: "accounts".into(), column: "balance".into(), read_line: line_of("SELECT balance FROM accounts WHERE id = ?"), write_line: last };
            fuse_lost_update(&src, &Hazard { kind, file: "bank.co".into(), span: (4, last) })
        };
        let fused = |body: &str| fused_in(&format!("{}{}", read, body));
        let write = "    query[conn, 'UPDATE accounts SET balance = ? WHERE id = ?', [bal, acct]]\n";
        for (what, body) in [
            ("in a branch", format!("    bal = 0\n    if big\n        bal = a.balance[0] + fee\n    else\n        bal = a.balance[0] + amount\n{}", write)),
            ("in one branch alone", format!("    if big\n        bal = a.balance[0] + amount\n{}", write)),
            ("then held to a least", format!("    bal = a.balance[0] + amount\n    bal = max[bal, 0]\n{}", write)),
            ("the delta moved", format!("    bal = a.balance[0] + amount\n    amount = amount * 2\n{}", write)),
            ("the row moved", format!("    bal = a.balance[0] + amount\n    acct = acct + 1\n{}", write)),
            ("the row moved by a loop", format!("    bal = a.balance[0] + amount\n    for acct in [1, 2]\n        log[acct]\n{}", write)),
            ("the answer read again", format!("    a = query[conn, 'SELECT balance FROM accounts WHERE id = 2']\n    bal = a.balance[0] + amount\n{}", write)),
            ("another answer", format!("    b = query[conn, 'SELECT balance FROM savings WHERE id = ?', [acct]]\n    bal = b.balance[0] + amount\n{}", write)),
            ("in a loop", format!("    for fee in [1, 2]\n        bal = a.balance[0] + fee\n    {}", write)),
            ("written twice", format!("    bal = a.balance[0] + fee\n{}    due = a.balance[0] + amount\n{}", write, write.replace("bal,", "due,"))),
        ] {
            let said = fused(&body).unwrap_err();
            assert!(said.ends_with("— rewrite it by hand"), "{}: {}", what, said);
        }
        let of_each = format!("    for i in [1, 2]\n    {}", read);
        for (what, body) in [
            ("read in one loop, written in the next", format!("{}    for j in [1, 2]\n        bal = a.balance[0] + amount\n    {}", of_each, write)),
            ("read in a branch", format!("    a = query[conn, 'SELECT balance FROM savings WHERE id = 2']\n    if big\n    {}    bal = a.balance[0] + amount\n{}", read, write)),
        ] {
            let said = fused_in(&body).unwrap_err();
            assert!(said.ends_with("— rewrite it by hand"), "{}: {}", what, said);
        }
        // the shapes that write the same: beside a guard on it, in the branch
        // of the write, in the loop of the read's own
        let guarded = fused(&format!("    bal = a.balance[0] + amount\n    if bal lt 0\n        return 'too little'\n{}", write)).unwrap();
        assert!(guarded.contains("SET balance = balance + ? WHERE id = ?', [amount, acct]]") && guarded.contains("bal = a.balance[0] + amount"), "{}", guarded);
        let within = fused(&format!("    if big\n        amount = amount * 2\n        bal = amount + a.balance[0]\n    {}", write)).unwrap();
        let each = fused_in(&format!("{}        bal = a.balance[0] + amount\n    {}", of_each, write)).unwrap();
        for within in [within, each] {
            assert!(within.contains("SET balance = balance + ? WHERE id = ?', [amount, acct]]") && !within.contains("bal ="), "{}", within);
        }
    }

    #[test]
    fn a_lines_code_is_without_its_text() {
        assert_eq!(code_of("x = 'it\\'s bal' -- bal").trim_end(), "x =");
        assert!(contains_word(&code_of("log['now `bal`']"), "bal"));
        assert!(!contains_word(&code_of("log['now bal']"), "bal"));
    }

    /// A constraint migration lands as `crow db apply` lands one: written as
    /// the next numbered file and recorded in `_crow_migrations`, so the
    /// next `crow db apply` of the directory has nothing to run (the fix had
    /// run its statement unrecorded, and the apply ran it again: "index …
    /// already exists"); an offline schema's directory takes the file, and
    /// nothing connects to its `migrations://` url
    #[test]
    fn a_migration_is_written_numbered_and_applied_as_crow_db_apply_does() {
        let dir = std::env::temp_dir().join(format!("crow_fix_migration_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("migrations")).unwrap();
        let db_path = dir.join("dev.db");
        let url = format!("sqlite://{}", db_path.display());
        let db = crow_db::connect(&url, Some(1)).unwrap();
        db.exec("CREATE TABLE trades (id INTEGER PRIMARY KEY, symbol TEXT NOT NULL, status TEXT NOT NULL)", &[]).unwrap();
        std::fs::write(dir.join("migrations/0001_init_notes.sql"), "CREATE TABLE notes (body TEXT)\n").unwrap();
        let migrations = Migrations { dir: dir.join("migrations").display().to_string(), apply_to: Some(url.clone()), offline: false };
        assert!(migrations.next_path("one_active_per_symbol").ends_with("migrations/0002_one_active_per_symbol.sql"));
        // numbered as the directory's are, a moment's too: one past the
        // highest, or it ran first, before its table was made
        for (last, next) in [("7_b.sql", "8_x.sql"), ("012_c.sql", "013_x.sql"), ("20261226120000_d.sql", "20261226120001_x.sql")] {
            let numbered = dir.join(format!("numbered_{}", last));
            std::fs::create_dir_all(&numbered).unwrap();
            std::fs::write(numbered.join("0001_a.sql"), "").unwrap();
            std::fs::write(numbered.join(last), "").unwrap();
            let m = Migrations { dir: numbered.display().to_string(), apply_to: None, offline: false };
            assert_eq!(m.next_path("x"), format!("{}/{}", numbered.display(), next));
        }
        let mut log = String::new();
        apply_migration("one_active_per_symbol", "CREATE UNIQUE INDEX one_active_per_symbol ON trades(symbol) WHERE status = 'active';", &migrations, &mut log).unwrap();
        assert!(log.contains("0002_one_active_per_symbol.sql") && log.contains("applied 2 migrations"), "{}", log);
        let applied = db.query("SELECT name FROM _crow_migrations ORDER BY name", &[]).unwrap();
        assert_eq!(applied.nrows(), 2, "both recorded");
        assert_eq!(crate::driver::apply_migrations(&migrations.dir, &url).unwrap(), format!("applied 0 migrations from {} on {}", migrations.dir, url));
        // one the database refuses is not left behind, where it would stop
        // every apply after it
        let said = apply_migration("nowhere", "CREATE UNIQUE INDEX nowhere ON missing(a);", &migrations, &mut log).unwrap_err();
        assert!(said.contains("no such table") && !dir.join("migrations/0003_nowhere.sql").exists(), "{}", said);
        assert!(crate::driver::apply_migrations(&migrations.dir, &url).unwrap().contains("applied 0 migrations"));
        // offline: the directory is the schema, and nothing is connected to
        let offline = Migrations::for_url(Some(&format!("migrations://{}", dir.join("schema").display())));
        assert!(offline.offline && offline.apply_to.is_none());
        let mut log = String::new();
        apply_migration("unique_users_email", "CREATE UNIQUE INDEX unique_users_email ON users(email);", &offline, &mut log).unwrap();
        assert!(dir.join("schema/0001_unique_users_email.sql").exists() && log.contains("crow db apply"), "{}", log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The function transact[…] runs stands at the top of the file, and the
    /// program with it is one Crow takes; writes that read the program's
    /// values cannot go in one, and the file is left as it was
    #[test]
    fn transact_wrap_rewrites_contiguous_writes() {
        let src = "use db\n\nconn = connect['sqlite://:memory:']\n\n--- both or neither\nfn close[conn]\n    log['closing']\n    query[conn, 'UPDATE accounts SET balance = 0 WHERE id = 1']\n    query[conn, 'DELETE FROM accounts WHERE id = 2']\n\nclose[conn]\n";
        let wrapped = wrap_in_transact(src, &[8, 9]).unwrap();
        assert_eq!(
            wrapped,
            "use db\n\nconn = connect['sqlite://:memory:']\n\nfn run_together[t]\n    query[t, 'UPDATE accounts SET balance = 0 WHERE id = 1']\n    query[t, 'DELETE FROM accounts WHERE id = 2']\n\n--- both or neither\nfn close[conn]\n    log['closing']\n    transact[conn, run_together]\n\nclose[conn]\n"
        );
        assert_eq!(crate::refusal_of("wrapped.co", &wrapped), None);
        let src = std::fs::read_to_string("tests/db_check/unpaired.co").unwrap();
        let said = wrap_in_transact(&src, &[9, 10]).unwrap_err();
        assert!(said.starts_with("the writes read 'amt', 'from_id', 'to_id', and the function transact[…] runs is handed the transaction alone"), "{}", said);
    }

    /// A rewrite Crow would refuse is not written
    #[test]
    fn a_rewrite_that_is_no_program_is_not_written() {
        let path = std::env::temp_dir().join(format!("crow_fix_refused_{}.co", std::process::id()));
        std::fs::write(&path, "x = 1\nlog[x]\n").unwrap();
        let file = path.display().to_string();
        let said = write_program(&file, "x = 1\nlog[x]\n", "x = 1\nlog[y]\n").unwrap_err();
        assert!(said.contains("is left as it was: ") && said.contains("undefined variable 'y'"), "{}", said);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x = 1\nlog[x]\n");
        write_program(&file, "x = 1\nlog[x]\n", "x = 2\nlog[x]\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x = 2\nlog[x]\n");
        let _ = std::fs::remove_file(&path);
    }
}

fn contains_word(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|t| t == word)
}
