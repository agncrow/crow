/// Schema-aware database checks for `crow check` (Level 1).
///
/// Cross-references the program's SQL and the dataflow around it against the
/// actual database schema, and reports concurrency hazards in plain language
/// with a ranked menu of fixes. Advisory by default; `--strict` makes hazards
/// fail the check.

pub mod catalog;
pub mod fix;
pub mod report;
pub mod schema;
pub mod slices;
pub mod sql_facts;

pub struct RunResult {
    pub hazards: Vec<Hazard>,
    pub sql_calls: usize,
    pub schema_checked: bool,
    /// Queries on another database than the checked one, not checked.
    pub other_db: usize,
    /// Why the checks that read the schema could not run, where one was
    /// named: the hazards are those that need none.
    pub skipped: Option<String>,
}

impl RunResult {
    /// The hazards, all of them or why not: a fix is named by its number.
    pub fn whole(self) -> Result<RunResult, String> {
        match self.skipped {
            Some(why) => Err(why),
            None => Ok(self),
        }
    }
}

/// What the whole program says about a file the checks read alone — a part,
/// whose connections and handlers may be declared in another part.
#[derive(Default, Clone)]
pub struct Program {
    /// Every connection the file can reach, as it spells it: its own by
    /// name, another part's through the part's name (`store.book`), each
    /// with its url.
    pub conns: Vec<(String, String)>,
    /// How many databases the program talks to: with more than one, a query
    /// whose connection cannot be told is not checked against any of them.
    pub databases: usize,
    /// The file's handlers: a handler is one transaction, so its writes
    /// land together or not at all (the session layer).
    pub handlers: std::collections::BTreeSet<String>,
}


/// Map connection variables to their connect[] urls, following one level
/// of parameter passing: `fill_at[ch, ...]` binds fill_at's first param
/// to ch's url when every call site agrees.
fn connection_urls(stmts: &[crate::ast::Stmt]) -> Vec<(String, String)> {
    use crate::ast::{Expr, Stmt};
    let mut direct: Vec<(String, String)> = Vec::new();
    fn scan(stmts: &[Stmt], out: &mut Vec<(String, String)>) {
        for st in stmts {
            match st {
                Stmt::Assign { name, value } => {
                    if let Expr::Call { callee, args } = value {
                        let is_connect = match callee.as_ref() {
                            Expr::Ident(n) => n == "connect",
                            Expr::FieldAccess { field, .. } => field == "connect",
                            _ => false,
                        };
                        if is_connect {
                            if let Some(Expr::Str(u)) = args.first() {
                                out.push((name.clone(), u.clone()));
                            }
                        }
                    }
                }
                Stmt::If { then_body, else_body, .. } => {
                    scan(then_body, out);
                    if let Some(eb) = else_body {
                        scan(eb, out);
                    }
                }
                Stmt::FnDecl { body, .. } => scan(body, out),
                _ => {}
            }
        }
    }
    scan(stmts, &mut direct);

    // One-hop param resolution: for each fn whose param receives exactly
    // one known connection var across all call sites, bind param → url.
    let by_var: std::collections::BTreeMap<&str, &str> = direct
        .iter()
        .map(|(v, u)| (v.as_str(), u.as_str()))
        .collect();
    let mut fn_params: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for st in stmts {
        if let Stmt::FnDecl { name, params, .. } = st {
            fn_params.insert(name.clone(), params.clone());
        }
    }
    let mut param_urls: std::collections::BTreeMap<(String, usize), std::collections::BTreeSet<String>> =
        Default::default();
    fn scan_calls(
        stmts: &[Stmt],
        by_var: &std::collections::BTreeMap<&str, &str>,
        fn_params: &std::collections::BTreeMap<String, Vec<String>>,
        out: &mut std::collections::BTreeMap<(String, usize), std::collections::BTreeSet<String>>,
    ) {
        use crate::ast::{Expr, Stmt};
        fn walk(
            e: &Expr,
            by_var: &std::collections::BTreeMap<&str, &str>,
            fn_params: &std::collections::BTreeMap<String, Vec<String>>,
            out: &mut std::collections::BTreeMap<(String, usize), std::collections::BTreeSet<String>>,
        ) {
            if let Expr::Call { callee, args } = e {
                if let Expr::Ident(fname) = callee.as_ref() {
                    if fn_params.contains_key(fname) {
                        for (i, a) in args.iter().enumerate() {
                            if let Expr::Ident(v) = a {
                                if let Some(u) = by_var.get(v.as_str()) {
                                    out.entry((fname.clone(), i)).or_default().insert(u.to_string());
                                }
                            }
                        }
                    }
                }
                for a in args {
                    walk(a, by_var, fn_params, out);
                }
                walk(callee, by_var, fn_params, out);
            } else if let Expr::BinOp { left, right, .. } = e {
                walk(left, by_var, fn_params, out);
                walk(right, by_var, fn_params, out);
            } else if let Expr::Named { value, .. } = e {
                walk(value, by_var, fn_params, out);
            }
        }
        for st in stmts {
            match st {
                Stmt::Assign { value, .. } => walk(value, by_var, fn_params, out),
                Stmt::ExprStmt(e) | Stmt::Return(Some(e)) => walk(e, by_var, fn_params, out),
                Stmt::If { condition, then_body, else_body, .. } => {
                    walk(condition, by_var, fn_params, out);
                    scan_calls(then_body, by_var, fn_params, out);
                    if let Some(eb) = else_body {
                        scan_calls(eb, by_var, fn_params, out);
                    }
                }
                Stmt::For { body, .. } | Stmt::While { body, .. } => {
                    scan_calls(body, by_var, fn_params, out)
                }
                Stmt::FnDecl { body, .. } => scan_calls(body, by_var, fn_params, out),
                _ => {}
            }
        }
    }
    scan_calls(stmts, &by_var, &fn_params, &mut param_urls);

    let mut all = direct.clone();
    for ((fname, idx), urls) in &param_urls {
        if urls.len() == 1 {
            if let Some(params) = fn_params.get(fname) {
                if let Some(pname) = params.get(*idx) {
                    all.push((pname.clone(), urls.iter().next().unwrap().clone()));
                }
            }
        }
    }
    all
}

/// Run the database checks over a source file. `db_url` comes from
/// `--db` or the crowfile `db` variable; without it only the checks that
/// need no schema run (injection flags).
pub fn run(file: &str, source: &str, db_url: Option<&str>) -> Result<RunResult, String> {
    let result = run_in(file, source, db_url, &Program::default())?;
    if result.other_db > 0 {
        eprintln!("{}", other_db_note(result.other_db, db_url.unwrap_or_default()));
    }
    Ok(result)
}

/// The note for the queries a check left to another database.
pub fn other_db_note(n: usize, url: &str) -> String {
    format!("  note: {} quer{} on other connections not checked against '{}' (multi-database program)", n, if n == 1 { "y" } else { "ies" }, crow_db::shown_url(url))
}

/// The schema a check is held to: a directory of migrations as its files say
/// it, with no database (`migrations://dir`, or the directory's path), else
/// what the database says, asked through the driver a program's statements
/// go by.
fn schema_at(url: &str) -> Result<schema::Schema, String> {
    if let Some(dir) = url.strip_prefix("migrations://") {
        return schema::from_sql_dir(dir);
    }
    if std::path::Path::new(url).is_dir() {
        return schema::from_sql_dir(url);
    }
    if !url.starts_with("sqlite:") {
        crate::driver::tooling_ready()?;
    }
    schema::introspect(&crow_db::connect(url, None)?)
}

/// `run` for a file of a program, with what the program says about it.
pub fn run_in(file: &str, source: &str, db_url: Option<&str>, program: &Program) -> Result<RunResult, String> {
    // Lenient parse: db checks should still cover the healthy statements of
    // a file that has an unrelated syntax error (the LSP lives in that state).
    let tokens = crate::lexer::Lexer::new(source).tokenize()?;
    let (stmts, _parse_errors) = crate::parser::Parser::new(tokens).parse_lenient();
    let mut facts = sql_facts::collect(&stmts);
    // a handler's writes are transactional, as transact[…]'s are
    facts.transact_fns.extend(program.handlers.iter().cloned());
    let total_sql_calls = facts.calls.len();
    let mut hazards = Vec::new();
    let mut schema_checked = false;
    let mut other_db = 0usize;
    // Only the program makes its database: a SQLite file that does not
    // exist yet is not created by checking against it (opening would make
    // an empty one, and every table would read as missing)
    let unmade = db_url
        .and_then(|u| u.strip_prefix("sqlite://"))
        .map_or(false, |p| p != ":memory:" && !std::path::Path::new(p).exists());
    if unmade && total_sql_calls > 0 {
        eprintln!(
            "  note: {} does not exist yet — its schema checks run once the program has made it",
            db_url.unwrap_or_default()
        );
    }
    let db_url = if unmade { None } else { db_url };
    let mut skipped = None;
    let schema = db_url.and_then(|url| schema_at(url).map(|sch| (url, sch)).map_err(|e| skipped = Some(e)).ok());
    match schema {
        Some((url, sch)) => {
            // Multi-database files: schema checks apply only to queries on
            // the connection whose connect[] url is the checked db. Other
            // connections (and conns not statically resolvable) are out of
            // scope — checking a ClickHouse query against the sqlite schema
            // reports fictions.
            let mut conn_urls = connection_urls(&stmts);
            conn_urls.extend(program.conns.iter().cloned());
            let checked: std::collections::BTreeSet<String> = conn_urls
                .iter()
                .filter(|(_, u)| u.as_str() == url)
                .map(|(v, _)| v.clone())
                .collect();
            // two names for one database are not two databases
            let distinct: std::collections::BTreeSet<&str> = conn_urls.iter().map(|(_, u)| u.as_str()).collect();
            let facts = if distinct.len() > 1 || program.databases > 1 {
                let mut scoped = facts;
                let before = scoped.calls.len();
                scoped.calls.retain(|c| match &c.conn_var {
                    Some(v) => checked.contains(v),
                    None => true,
                });
                other_db = before - scoped.calls.len();
                scoped
            } else {
                facts
            };
            hazards.extend(detect(&stmts, &facts, &sch, file));
            schema_checked = true;
        }
        None => {
            // Schema-free findings only.
            for call in &facts.calls {
                if call.interpolated {
                    hazards.push(Hazard {
                        kind: HazardKind::InterpolatedSql,
                        file: file.into(),
                        span: (call.line, call.line),
                    });
                }
            }
        }
    }
    let hazards = suppress(hazards, source);
    Ok(RunResult {
        hazards,
        sql_calls: total_sql_calls,
        schema_checked,
        other_db,
        skipped,
    })
}

/// All detectors over parsed facts + schema. Shared by run() and tests.
fn detect(
    stmts: &[crate::ast::Stmt],
    facts: &sql_facts::Facts,
    sch: &schema::Schema,
    file: &str,
) -> Vec<Hazard> {
    let mut hazards = catalog::verify(facts, sch, file);
    hazards.extend(slices::analyze(stmts, facts, sch, file));
    hazards.extend(catalog::latch(facts, file));
    hazards.extend(catalog::unpaired_writes(facts, file));
    hazards
}

/// Drop concurrency hazards acknowledged with a `--- crow: single-writer`
/// comment on the line above the hazard's first line.
fn suppress(hazards: Vec<Hazard>, source: &str) -> Vec<Hazard> {
    let lines: Vec<&str> = source.lines().collect();
    hazards
        .into_iter()
        .filter(|h| {
            if !h.kind.is_concurrency() {
                return true;
            }
            let above = h.span.0.checked_sub(2).and_then(|i| lines.get(i));
            !matches!(above, Some(l) if l.contains("crow: single-writer"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build an in-memory schema from a fixture's .schema.sql and run the
    /// 1f verification detectors over its .co program.
    fn verify_fixture(name: &str) -> Vec<Hazard> {
        let src = std::fs::read_to_string(format!("tests/db_check/{}.co", name)).unwrap();
        let ddl =
            std::fs::read_to_string(format!("tests/db_check/{}.schema.sql", name)).unwrap();
        let db = crow_db::connect("sqlite://:memory:", None).unwrap();
        for stmt in ddl.split(';').filter(|s| !s.trim().is_empty()) {
            db.exec(stmt, &[]).unwrap();
        }
        let sch = schema::introspect(&db).unwrap();
        let stmts = crate::build(&src).unwrap();
        let facts = sql_facts::collect(&stmts);
        catalog::verify(&facts, &sch, &format!("{}.co", name))
    }

    #[test]
    fn verify_fixture_findings() {
        let hazards = verify_fixture("verify");
        let kinds: Vec<String> = hazards.iter().map(|h| format!("{:?}", h.kind)).collect();
        assert!(
            kinds.iter().any(|k| k.contains("UnknownColumn") && k.contains("nmae") && k.contains("name")),
            "expected nmae→name suggestion, got {:?}", kinds
        );
        assert!(
            kinds.iter().any(|k| k.contains("UnknownTable") && k.contains("usrs") && k.contains("users")),
            "expected usrs→users suggestion, got {:?}", kinds
        );
        assert!(
            kinds.iter().any(|k| k.contains("ParamCountMismatch")),
            "expected param count mismatch, got {:?}", kinds
        );
        assert!(
            kinds.iter().any(|k| k.contains("InterpolatedSql")),
            "expected interpolated SQL flag, got {:?}", kinds
        );
    }

    /// Full run (verify + slices) against a fixture with optional extra DDL.
    fn full_check(name: &str, extra_ddl: &str) -> Vec<Hazard> {
        let src = std::fs::read_to_string(format!("tests/db_check/{}.co", name)).unwrap();
        let ddl =
            std::fs::read_to_string(format!("tests/db_check/{}.schema.sql", name)).unwrap();
        let db = crow_db::connect("sqlite://:memory:", None).unwrap();
        for stmt in ddl
            .split(';')
            .chain(extra_ddl.split(';'))
            .filter(|s| !s.trim().is_empty())
        {
            db.exec(stmt, &[]).unwrap();
        }
        let sch = schema::introspect(&db).unwrap();
        let stmts = crate::build(&src).unwrap();
        let facts = sql_facts::collect(&stmts);
        suppress(detect(&stmts, &facts, &sch, &format!("{}.co", name)), &src)
    }

    #[test]
    fn write_skew_fires_without_constraint() {
        let hazards = full_check("write_skew", "");
        let skews: Vec<_> = hazards
            .iter()
            .filter(|h| matches!(h.kind, HazardKind::WriteSkew { .. }))
            .collect();
        assert_eq!(skews.len(), 1, "expected exactly one write-skew hazard");
        if let HazardKind::WriteSkew {
            table,
            key_cols,
            partial,
            invariant,
            ..
        } = &skews[0].kind
        {
            assert_eq!(table, "trades");
            assert_eq!(key_cols, &vec!["symbol".to_string()]);
            assert_eq!(partial, &vec![sql_facts::Term::equal("status", "'active'")]);
            assert_eq!(invariant, "at most one active trades row per symbol");
        }
    }

    #[test]
    fn write_skew_silent_with_partial_unique_index() {
        let hazards = full_check(
            "write_skew",
            "CREATE UNIQUE INDEX one_active ON trades(symbol) WHERE status = 'active'",
        );
        assert!(
            !hazards
                .iter()
                .any(|h| matches!(h.kind, HazardKind::WriteSkew { .. })),
            "partial unique index should satisfy the invariant"
        );
    }

    #[test]
    fn write_skew_silent_with_covering_full_index() {
        let hazards = full_check(
            "write_skew",
            "CREATE UNIQUE INDEX sym_status ON trades(symbol, status)",
        );
        assert!(
            !hazards
                .iter()
                .any(|h| matches!(h.kind, HazardKind::WriteSkew { .. })),
            "full unique index over key+predicate should satisfy the invariant"
        );
    }

    fn kinds_of(hazards: &[Hazard]) -> Vec<String> {
        hazards.iter().map(|h| format!("{:?}", h.kind)).collect()
    }

    #[test]
    fn lost_update_fires() {
        let hazards = full_check("lost_update", "");
        assert!(
            hazards
                .iter()
                .any(|h| matches!(&h.kind, HazardKind::LostUpdate { table, column, .. }
                    if table == "accounts" && column == "balance")),
            "expected lost-update on accounts.balance, got {:?}",
            kinds_of(&hazards)
        );
    }

    #[test]
    fn latch_fires() {
        let hazards = full_check("latch", "");
        assert!(
            hazards
                .iter()
                .any(|h| matches!(&h.kind, HazardKind::OneWayLatch { table, column, set_value, .. }
                    if table == "rooms" && column == "checked_out" && set_value == "1")),
            "expected one-way latch on rooms.checked_out, got {:?}",
            kinds_of(&hazards)
        );
    }

    #[test]
    fn assumed_unique_fires() {
        let hazards = full_check("assumed_unique", "");
        assert!(
            hazards
                .iter()
                .any(|h| matches!(&h.kind, HazardKind::AssumedUnique { table, column, .. }
                    if table == "users" && column == "email")),
            "expected assumed-unique on users.email, got {:?}",
            kinds_of(&hazards)
        );
    }

    #[test]
    fn assumed_unique_silent_when_unique() {
        let hazards = full_check(
            "assumed_unique",
            "CREATE UNIQUE INDEX uniq_email ON users(email)",
        );
        assert!(
            !hazards
                .iter()
                .any(|h| matches!(h.kind, HazardKind::AssumedUnique { .. })),
            "unique index should silence assumed-unique, got {:?}",
            kinds_of(&hazards)
        );
    }

    #[test]
    fn unpaired_writes_fires() {
        let hazards = full_check("unpaired", "");
        assert!(
            hazards
                .iter()
                .any(|h| matches!(h.kind, HazardKind::UnpairedWrites { .. })),
            "expected unpaired-writes, got {:?}",
            kinds_of(&hazards)
        );
    }

    /// What the checks say of a program over a schema: each finding's
    /// headline, and the index it would write, if it would.
    fn said(ddl: &str, body: &str) -> Vec<String> {
        let db = crow_db::connect("sqlite://:memory:", None).unwrap();
        for stmt in crow_db::migrate::statements(crow_runtime::sql::Dialect::Sqlite, ddl) {
            db.exec(stmt, &[]).unwrap();
        }
        said_of(&schema::introspect(&db).unwrap(), body)
    }

    fn said_of(sch: &schema::Schema, body: &str) -> Vec<String> {
        let src = format!("use db\n\nfn run[conn, id, a, b, given]\n{}", body);
        let stmts = crate::build(&src).unwrap_or_else(|e| panic!("{}:\n{}", e, src));
        let facts = sql_facts::collect(&stmts);
        detect(&stmts, &facts, sch, "p.co")
            .iter()
            .flat_map(|h| {
                let index = report::fix_options(&h.kind, &fix::Migrations::for_url(None)).into_iter().find_map(|f| match f.kind {
                    FixKind::Migration { sql, .. } => Some(sql),
                    _ => None,
                });
                std::iter::once(report::headline(&h.kind)).chain(index)
            })
            .collect()
    }

    const NOTES: &str = "CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT, qty INTEGER, long INTEGER GENERATED ALWAYS AS (length(title)) VIRTUAL); CREATE TABLE people (pid INTEGER PRIMARY KEY, name TEXT); CREATE VIEW big AS SELECT id, title FROM notes WHERE qty > 5;";

    /// Each `?` counts, wherever it stands, and a list the program works
    /// out is as long as it is: of a statement that runs, nothing is said
    #[test]
    fn every_parameter_of_a_statement_is_counted() {
        for call in [
            "query[conn, 'SELECT id FROM notes WHERE title LIKE ? LIMIT ?', [a, b]]",
            "query[conn, 'SELECT id FROM notes WHERE id BETWEEN ? AND ?', [a, b]]",
            "query[conn, 'SELECT id FROM notes WHERE id IN (?, ?)', [a, b]]",
            "query[conn, 'SELECT id FROM notes WHERE id = ? OR id = ?', [a, b]]",
            "query[conn, 'SELECT ? AS tag, id FROM notes WHERE lower(title) = lower(?)', [a, b]]",
            "query[conn, 'SELECT n.id FROM notes n JOIN people p ON p.pid = ? WHERE n.qty > ?', [a, b]]",
            "query[conn, 'SELECT \\'what?\\' AS \"why?\", id FROM notes WHERE ? = id AND qty > ? -- why?', [a, b]]",
            "query[conn, 'INSERT INTO notes (id, title) VALUES (?, ?) ON CONFLICT (id) DO UPDATE SET title = ?', [a, b, b]]",
            "query[conn, 'UPDATE notes SET title = coalesce(?, title) WHERE id = ?', [a, b]]",
            "query[conn, 'SELECT id FROM notes WHERE id = ? AND qty = ?', given]",
            "query[conn, 'SELECT id FROM notes WHERE id = ?1 OR qty = ?1', [a]]",
        ] {
            assert_eq!(said(NOTES, &format!("    return {}\n", call)), Vec::<String>::new(), "{}", call);
        }
        assert_eq!(said(NOTES, "    return query[conn, 'SELECT id FROM notes WHERE id IN (?, ?)', [a]]\n"), vec!["this SQL has 2 placeholders but 1 value given"]);
        // the parameter a column is held to is the one at its own place
        assert_eq!(said(NOTES, "    return query[conn, 'SELECT id FROM notes WHERE title LIKE ? AND qty = ?', ['a%', 'many']]\n"), vec!["column 'notes.qty' is INTEGER in the database but used as text"]);
    }

    /// A column is looked for in every table it may be of, and a name that
    /// is no table of the program's is not looked for: a `WITH` query, a
    /// view's columns, what the database keeps for itself
    #[test]
    fn a_name_is_looked_for_where_it_may_be() {
        for call in [
            "SELECT n.title, p.name FROM notes n JOIN people p ON p.pid = n.id WHERE p.name = \\'x\\' AND qty > 1",
            "WITH big AS (SELECT id AS k FROM notes) SELECT k FROM big WHERE k > 1",
            "SELECT s.k FROM (SELECT id AS k FROM notes) s WHERE s.k > 1",
            "SELECT name FROM sqlite_master WHERE type = \\'table\\'",
            "SELECT key FROM json_each(\\'[1]\\') WHERE key > 0",
            "SELECT rowid, long FROM notes WHERE rowid > 1",
            "SELECT id, title FROM big WHERE title > \\'a\\'",
            "SELECT id AS k FROM notes WHERE k > 1",
        ] {
            assert_eq!(said(NOTES, &format!("    return query[conn, '{}']\n", call)), Vec::<String>::new(), "{}", call);
        }
        let wrong = "    return query[conn, 'SELECT n.titel, p.name FROM notes n JOIN people p ON p.pid = n.id WHERE qyt > 1 AND p.nam > 2']\n";
        assert_eq!(said(NOTES, wrong), vec!["column 'notes.titel' does not exist", "column 'notes.qyt' does not exist", "column 'people.nam' does not exist"]);
        assert_eq!(said(NOTES, "    return query[conn, 'SELECT n.title FROM notes n JOIN peopel p ON p.pid = n.id']\n").len(), 1);
        // a type is told by its words, not by letters in it
        let offline = schema::from_sql("CREATE TABLE s (span INTERVAL, spot POINT, tags INT[], n NUMERIC(10, 2), c CHARACTER VARYING(9));").unwrap();
        assert_eq!(said_of(&offline, "    return query[conn, 'SELECT span FROM s WHERE span = ? AND spot = ? AND tags = ?', ['1 day', '(1,2)', '{1}']]\n"), Vec::<String>::new());
        assert_eq!(said_of(&offline, "    return query[conn, 'SELECT span FROM s WHERE n = ? AND c = ?', ['x', 5]]\n").len(), 2);
    }

    /// One row taken of many is told where nothing chooses it: `count(*)`
    /// answers one, and an ORDER BY says which is first (an index that would
    /// keep a second row out had been offered for both)
    #[test]
    fn a_row_the_statement_chooses_is_not_assumed_unique() {
        let taken = |sql: &str| said(NOTES, &format!("    r = query[conn, '{}', [a]]\n    return r.x[0]\n", sql));
        for sql in [
            "SELECT count(*) AS x FROM notes WHERE title = ?",
            "SELECT coalesce(sum(qty), 0) AS x FROM notes WHERE title = ?",
            "SELECT qty AS x FROM notes WHERE title = ? ORDER BY id DESC LIMIT 1",
            "SELECT title AS x FROM notes WHERE id = ?",
            "SELECT title AS x FROM notes WHERE rowid = ?",
            "SELECT title AS x FROM big WHERE id = ?",
        ] {
            assert_eq!(taken(sql), Vec::<String>::new(), "{}", sql);
        }
        assert_eq!(taken("SELECT qty AS x FROM notes WHERE title = ?"), vec!["this code assumes one matching row; the schema allows many", "CREATE UNIQUE INDEX unique_notes_title ON notes(title);"]);
    }

    /// The rule a check implies is the check's own: every filter of it that
    /// an index can hold is in the index, and with one more there is none
    /// to write (`UNIQUE (symbol)` had been offered for a check on open
    /// trades, and would have refused the second trade of a symbol)
    #[test]
    fn the_index_offered_holds_the_whole_check() {
        const TRADES: &str = "CREATE TABLE trades (id INTEGER PRIMARY KEY, symbol TEXT, status TEXT, done INTEGER, closed_at TEXT);";
        const SKEW: &str = "two programs can pass this check at the same time";
        let guarded = |index: &str, filter: &str, params: &str| {
            said(&format!("{} {}", TRADES, index), &format!("    had = query[conn, 'SELECT id FROM trades WHERE symbol = ? AND {}', [{}]]\n    if len[had] eq 0\n        query[conn, 'INSERT INTO trades (symbol) VALUES (?)', [a]]\n", filter.replace('\'', "\\'"), params))
        };
        let index = |rest: &str| vec![SKEW.to_string(), format!("CREATE UNIQUE INDEX {};", rest)];
        assert_eq!(guarded("", "closed_at IS NULL", "a"), index("unique_trades_symbol ON trades(symbol) WHERE closed_at IS NULL"));
        assert_eq!(guarded("", "status = ?", "a, 'In Progress'"), index("one_in_progress_per_symbol ON trades(symbol) WHERE status = 'In Progress'"));
        assert_eq!(guarded("", "done = ?", "a, true"), index("one_true_per_symbol ON trades(symbol) WHERE done = TRUE"));
        assert_eq!(guarded("", "closed_at > ?", "a, b"), vec![SKEW]);
        // an index that holds it, however it is written; one for other rows,
        // or for fewer of them, does not
        for (enough, made) in [
            (true, "CREATE UNIQUE INDEX i ON trades(symbol)\nWHERE status = 'active';"),
            (true, "CREATE UNIQUE INDEX i ON trades(symbol COLLATE NOCASE) WHERE (status = 'active');"),
            (true, "CREATE UNIQUE INDEX i ON trades(symbol, status);"),
            (true, "CREATE UNIQUE INDEX i ON trades(symbol) WHERE symbol IS NOT NULL;"),
            (false, "CREATE UNIQUE INDEX i ON trades(symbol)\nWHERE status = 'closed';"),
            (false, "CREATE UNIQUE INDEX i ON trades(symbol) WHERE status = 'inactive';"),
            (false, "CREATE UNIQUE INDEX i ON trades(symbol) WHERE status = 'active' AND done = 1;"),
            (false, "CREATE UNIQUE INDEX i ON trades(lower(symbol), status);"),
            (false, "CREATE UNIQUE INDEX i ON trades(symbol, closed_at);"),
        ] {
            assert_eq!(guarded(made, "status = 'active'", "a").is_empty(), enough, "{}", made);
            let offline = schema::from_sql(&format!("{} {}", TRADES, made)).unwrap();
            let had = "    had = query[conn, 'SELECT id FROM trades WHERE symbol = ? AND status = \\'active\\'', [a]]\n    if len[had] eq 0\n        query[conn, 'INSERT INTO trades (symbol) VALUES (?)', [a]]\n";
            assert_eq!(said_of(&offline, had).is_empty(), enough, "offline: {}", made);
        }
    }

    /// Two writes in the two arms of one `if` never both run; two that can
    /// are told, in a loop's arms too
    #[test]
    fn writes_that_never_both_run_are_not_a_pair() {
        const A: &str = "query[conn, 'UPDATE notes SET qty = 1 WHERE id = ?', [id]]";
        const B: &str = "query[conn, 'DELETE FROM notes WHERE id = ?', [id]]";
        const APART: &str = "these writes succeed or fail separately";
        for (body, told) in [
            (format!("    if a\n        {A}\n    else\n        {B}\n"), false),
            (format!("    if a\n        {A}\n        return 1\n    {B}\n"), false),
            (format!("    if a\n        log[1]\n    else\n        {A}\n        return 1\n    {B}\n"), false),
            (format!("    if a\n        {A}\n    {B}\n"), true),
            (format!("    if a\n        {A}\n    if b\n        {B}\n"), true),
            (format!("    if a\n        return 1\n    {A}\n    {B}\n"), true),
            (format!("    for k in given\n        if k\n            {A}\n        else\n            {B}\n"), true),
        ] {
            assert_eq!(said(NOTES, &body), if told { vec![APART] } else { vec![] }, "{}", body);
        }
    }

    /// A schema read from migrations is what they leave: a column a later
    /// one adds, a table it renames, an index it drops; and what is no table
    /// of theirs does not stop the check
    #[test]
    fn migrations_are_read_to_their_end() {
        let sch = schema::from_sql(
            "CREATE TABLE old (id INTEGER PRIMARY KEY, sym TEXT, gone TEXT);
             DO $$ BEGIN RAISE NOTICE 'hi; there'; END $$;
             CREATE FUNCTION bump() RETURNS trigger AS $$ BEGIN NEW.id = NEW.id + 1; RETURN NEW; END; $$ LANGUAGE plpgsql;
             CREATE UNIQUE INDEX by_sym ON old (sym);
             ALTER TABLE old ADD COLUMN note TEXT;
             ALTER TABLE old RENAME COLUMN sym TO symbol;
             ALTER TABLE old DROP COLUMN gone;
             ALTER TABLE old RENAME TO trades;
             CREATE TABLE IF NOT EXISTS trades (id INTEGER);
             CREATE VIEW open_trades AS SELECT id, symbol FROM trades;",
        )
        .unwrap();
        assert_eq!(said_of(&sch, "    return [query[conn, 'SELECT note, symbol FROM trades'], query[conn, 'SELECT symbol FROM open_trades']]\n"), Vec::<String>::new());
        assert_eq!(said_of(&sch, "    return query[conn, 'SELECT gone FROM trades']\n"), vec!["column 'trades.gone' does not exist"]);
        assert_eq!(said_of(&sch, "    return query[conn, 'SELECT id FROM old']\n").len(), 1);
        let one = "    r = query[conn, 'SELECT note FROM trades WHERE symbol = ?', [a]]\n    return r.note[0]\n";
        assert_eq!(said_of(&sch, one), Vec::<String>::new());
        let dropped = schema::from_sql("CREATE TABLE trades (id INTEGER PRIMARY KEY, symbol TEXT, note TEXT); CREATE UNIQUE INDEX by_sym ON trades (symbol); DROP INDEX by_sym;").unwrap();
        assert_eq!(said_of(&dropped, one).len(), 2);
        assert!(schema::from_sql("CREATE TABLE t (a INTEGER,, b TEXT);").unwrap_err().contains("could not parse migration SQL"));
    }

    /// A dump is read to its end: `psql`'s own lines and the rows it copies
    /// are no SQL, a child table has its parents' columns, a table made from
    /// a query those of the query, and a column that counts by itself a
    /// sequence of its own
    #[test]
    fn a_dump_is_read_to_its_end() {
        let sch = schema::from_sql(
            "\\restrict dJ2kQ\n\
             CREATE TABLE public.notes (id serial PRIMARY KEY, body text);\n\
             COPY public.notes (id, body) FROM stdin;\n1\tit's\n2\ta; b\n\\.\n\n\
             CREATE SEQUENCE public.tickets;\n\
             CREATE TABLE public.pinned (place integer) INHERITS (public.notes);\n\
             ALTER TABLE ONLY public.pinned ADD COLUMN since date;\n\
             CREATE TABLE public.kept AS SELECT id FROM public.notes;\n\
             ALTER TABLE public.kept ADD COLUMN note text;\n\
             \\unrestrict dJ2kQ\n",
        )
        .unwrap();
        for sql in ["SELECT body, place, since FROM pinned", "SELECT id, note FROM kept", "SELECT last_value FROM notes_id_seq", "SELECT last_value FROM tickets"] {
            assert_eq!(said_of(&sch, &format!("    return query[conn, '{}']\n", sql)), Vec::<String>::new(), "{}", sql);
        }
        assert_eq!(said_of(&sch, "    return query[conn, 'SELECT bdy FROM notes']\n"), vec!["column 'notes.bdy' does not exist"]);
    }

    /// A sqlite file holding the accounts table, for a check that reads a
    /// file of a program (`run_in`).
    fn accounts_db(name: &str) -> String {
        let path = std::env::temp_dir().join(format!("crow_db_check_{}_{}.db", name, std::process::id()));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        let db = crow_db::connect(&url, None).unwrap();
        db.exec("CREATE TABLE accounts (id INTEGER PRIMARY KEY, balance REAL NOT NULL DEFAULT 0)", &[]).unwrap();
        url
    }

    /// A handler is one transaction (the session layer): its two writes
    /// land together or not at all, so they are not reported as separate
    #[test]
    fn a_handlers_writes_land_together() {
        let url = accounts_db("handler");
        let src = "use db\nconn = connect['sqlite://x.db']\nfn transfer[]\n    query[conn, 'UPDATE accounts SET balance = balance - 1 WHERE id = 1']\n    query[conn, 'UPDATE accounts SET balance = balance + 1 WHERE id = 2']\n";
        let plain = run_in("p.co", src, Some(&url), &Program::default()).unwrap();
        assert!(plain.hazards.iter().any(|h| matches!(h.kind, HazardKind::UnpairedWrites { .. })), "{:?}", kinds_of(&plain.hazards));
        let program = Program { handlers: ["transfer".to_string()].into_iter().collect(), ..Default::default() };
        let handled = run_in("p.co", src, Some(&url), &program).unwrap();
        assert!(!handled.hazards.iter().any(|h| matches!(h.kind, HazardKind::UnpairedWrites { .. })), "{:?}", kinds_of(&handled.hazards));
    }

    /// A part reaches another part's connection through the part's name
    /// (`store.book`): its queries are checked against that database, and in
    /// a program of several databases a query on a connection the file
    /// cannot tell is left alone rather than checked against the wrong one
    #[test]
    fn a_parts_queries_are_checked_on_the_connection_they_use() {
        let url = accounts_db("parts");
        let src = "use db\nuse board.store\nfn close[]\n    query[store.book, 'DELETE FROM acounts WHERE id = 1']\nfn config[conn]\n    return query[conn, 'SELECT x FROM elsewhere']\n";
        let program = Program { conns: vec![("store.book".to_string(), url.clone()), ("pg".to_string(), "postgres://elsewhere".to_string())], databases: 2, ..Default::default() };
        let r = run_in("board/cards.co", src, Some(&url), &program).unwrap();
        let kinds = kinds_of(&r.hazards);
        assert!(kinds.iter().any(|k| k.contains("UnknownTable") && k.contains("acounts")), "{:?}", kinds);
        assert!(!kinds.iter().any(|k| k.contains("elsewhere")), "{:?}", kinds);
        assert_eq!(r.other_db, 1);
    }

    #[test]
    fn offline_schema_from_migration_sql() {
        let ddl = std::fs::read_to_string("tests/db_check/write_skew.schema.sql").unwrap();
        let src = std::fs::read_to_string("tests/db_check/write_skew.co").unwrap();
        let stmts = crate::build(&src).unwrap();
        let facts = sql_facts::collect(&stmts);

        // Without the constraint: hazard fires from parsed DDL alone.
        let sch = schema::from_sql(&ddl).unwrap();
        let hazards = detect(&stmts, &facts, &sch, "write_skew.co");
        assert!(
            hazards
                .iter()
                .any(|h| matches!(h.kind, HazardKind::WriteSkew { .. })),
            "offline schema should reproduce the write-skew hazard"
        );

        // With the partial unique index in the migrations: silent.
        let ddl2 = format!(
            "{}\nCREATE UNIQUE INDEX one_active ON trades(symbol) WHERE status = 'active';",
            ddl
        );
        let sch2 = schema::from_sql(&ddl2).unwrap();
        let hazards2 = detect(&stmts, &facts, &sch2, "write_skew.co");
        assert!(
            !hazards2
                .iter()
                .any(|h| matches!(h.kind, HazardKind::WriteSkew { .. })),
            "offline partial unique index should silence the hazard"
        );
    }

    /// Checking against a SQLite database the program has not made yet
    /// leaves no empty file behind, and reports no table as missing
    #[test]
    fn a_database_not_made_yet_is_not_made_by_checking() {
        let dir = std::env::temp_dir().join(format!("crow_db_check_unmade_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("board.db");
        let url = format!("sqlite://{}", path.display());
        let src = format!("use db\nc = connect['{}']\nrows = query[c, 'SELECT id FROM cards']\n", url);
        let result = run("board.co", &src, Some(&url)).unwrap();
        assert!(!path.exists(), "checking made {}", path.display());
        assert!(!result.schema_checked && result.hazards.is_empty(), "{:?}", result.hazards);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A database that cannot be reached skips the checks that read it, says
    /// why, and leaves the one that needs none: a Postgres never could be
    /// (its driver is Crow's own, which `crow check` had not loaded), and
    /// `--db` had taken the injection finding away
    #[test]
    fn a_database_out_of_reach_leaves_what_needs_none() {
        let url = "postgres://ada:hunter2@127.0.0.1:1/dev";
        let src = format!("use db\n\nconn = connect['{}']\n\nfn named[who]\n    return query[conn, 'SELECT id FROM users WHERE name = \\'`who`\\'']\n", url);
        let result = run_in("p.co", &src, Some(url), &Program::default()).unwrap();
        let why = result.skipped.clone().expect("nobody listens there");
        assert!(!why.contains("driver") && !why.contains("hunter2"), "{}", why);
        assert!(!result.schema_checked && matches!(result.hazards[..], [Hazard { kind: HazardKind::InterpolatedSql, .. }]), "{:?}", result.hazards);
        assert!(result.whole().is_err(), "a fix by number waits for them all");
        assert!(!other_db_note(2, url).contains("hunter2"));
    }

    #[test]
    fn postgres_introspection_env_gated() {
        // Runs only when CROW_PG_URL points at a reachable postgres and the
        // binary is built with the postgres feature; otherwise it's a no-op.
        let Ok(url) = std::env::var("CROW_PG_URL") else { return };
        let Ok(db) = crow_db::connect(&url, None) else { return };
        let sch = schema::introspect(&db).expect("postgres introspection failed");
        assert_eq!(sch.backend, "postgres");
    }

    #[test]
    fn suppression_pragma_silences() {
        let src = std::fs::read_to_string("tests/db_check/write_skew.co").unwrap();
        // Insert the pragma right above the query line.
        let suppressed_src = src.replace(
            "open_trades = query",
            "--- crow: single-writer\nopen_trades = query",
        );
        let ddl = std::fs::read_to_string("tests/db_check/write_skew.schema.sql").unwrap();
        let db = crow_db::connect("sqlite://:memory:", None).unwrap();
        for stmt in ddl.split(';').filter(|s| !s.trim().is_empty()) {
            db.exec(stmt, &[]).unwrap();
        }
        let sch = schema::introspect(&db).unwrap();
        let stmts = crate::build(&suppressed_src).unwrap();
        let facts = sql_facts::collect(&stmts);
        let hazards = suppress(
            detect(&stmts, &facts, &sch, "write_skew.co"),
            &suppressed_src,
        );
        assert!(
            !hazards
                .iter()
                .any(|h| matches!(h.kind, HazardKind::WriteSkew { .. })),
            "pragma should suppress the write-skew hazard, got {:?}",
            kinds_of(&hazards)
        );
    }

    #[test]
    fn clean_fixture_is_clean() {
        let hazards = verify_fixture("clean");
        assert!(
            hazards.is_empty(),
            "clean fixture should produce no findings, got {:?}",
            hazards.iter().map(|h| format!("{:?}", h.kind)).collect::<Vec<_>>()
        );
    }
}

#[derive(Debug, Clone)]
pub struct Hazard {
    pub kind: HazardKind,
    pub file: String,
    /// 1-indexed source line span (start, end) shown in the excerpt.
    pub span: (usize, usize),
}

#[derive(Debug, Clone)]
pub enum HazardKind {
    /// 1a — check-then-act: a condition derived from a read guards a write,
    /// and no schema constraint enforces the invariant the check implies.
    WriteSkew {
        table: String,
        /// Human phrasing of the implied rule, e.g. "at most one active trades row per symbol".
        invariant: String,
        /// Equality-filter columns bound to program values → the unique key.
        key_cols: Vec<String>,
        /// The filters beside them that become the partial-index predicate.
        partial: Vec<sql_facts::Term>,
        /// Whether those are all of them: one more, which no index can hold
        /// (`at > ?`), and a unique index would refuse what the check allows.
        whole: bool,
        read_line: usize,
        write_line: usize,
    },
    /// 1b — read-modify-write: a value read from a column flows through
    /// arithmetic back into a write of the same column.
    LostUpdate {
        table: String,
        column: String,
        read_line: usize,
        write_line: usize,
    },
    /// 1c — a column only ever written in one direction, gating reads elsewhere.
    OneWayLatch {
        table: String,
        column: String,
        set_value: String,
        write_line: usize,
        gate_line: usize,
    },
    /// 1d — single-row access on a query whose filter column has no unique rule.
    AssumedUnique {
        table: String,
        column: String,
        access_line: usize,
    },
    /// 1e — consecutive writes with no transaction between them.
    UnpairedWrites {
        tables: Vec<String>,
        write_lines: Vec<usize>,
    },
    /// 1f — SQL-vs-schema verification.
    UnknownTable {
        table: String,
        suggestion: Option<String>,
    },
    UnknownColumn {
        table: String,
        column: String,
        suggestion: Option<String>,
    },
    TypeMismatch {
        table: String,
        column: String,
        db_type: String,
        used_as: String,
    },
    ParamCountMismatch {
        placeholders: usize,
        given: usize,
    },
    InterpolatedSql,
}

/// What `crow fix` will do for a chosen option; `report` renders these,
/// the fixer (M4) executes them. One source of truth for the menu.
#[derive(Debug, Clone)]
pub enum FixKind {
    /// Write a migration file adding a (possibly partial) unique index.
    Migration { name: String, sql: String },
    /// Rewrite the slice into one atomic SQL statement.
    Fusion,
    /// Wrap the slice in a retrying transaction.
    TransactWrap,
    /// No mechanical rewrite — guidance only.
    Advice,
}

#[derive(Debug, Clone)]
pub struct FixOption {
    pub headline: String,
    pub body: Vec<String>,
    pub kind: FixKind,
}

impl HazardKind {
    /// Severity bucket controls report ordering: hazards first, then verification.
    pub fn is_concurrency(&self) -> bool {
        matches!(
            self,
            HazardKind::WriteSkew { .. }
                | HazardKind::LostUpdate { .. }
                | HazardKind::OneWayLatch { .. }
                | HazardKind::AssumedUnique { .. }
                | HazardKind::UnpairedWrites { .. }
        )
    }
}
