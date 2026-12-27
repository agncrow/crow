//! What a database says a statement answers — `query`'s provider
//! (docs/extending-crow.md, section 9): the compiler hands it the literal
//! URL of the connection, the literal statement and the `CREATE TABLE`s
//! the program declares on that connection, and reads back each column's
//! name and kind (`int`, `float`, `str`, `bool`, `datetime`, with `?` where
//! the column can hold NULL). Asking keeps one connection per URL for the
//! build and one answer per statement for a minute; a SQLite database that
//! does not exist yet is described from a scratch copy the program's own
//! statements build, so asking creates nothing; a driver written in Crow
//! (ClickHouse, Postgres) is asked by a process of its own (`crow db
//! describe`); what SQLite does not type is typed from the statement
//! (`sql_types`), and which columns can hold NULL is read from the
//! statement and the tables' declarations.

thread_local! {
    static DESCRIBE_HANDLES: std::cell::RefCell<std::collections::HashMap<String, Result<crate::DbHandle, String>>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// What each database answered for each statement, and when: a test
/// file's programs, each lowered alone, ask again about the same
/// statements within seconds (a run of finch's nav.co sent 147 describes
/// for 19 queries), and a server that is asked less is a server under less
/// load. One cache for the process, whatever thread lowers: `crow check`
/// lowers a part per worker, and a cache per thread sent finch's 26
/// statements 578 times. An answer is kept a minute, so a long-lived
/// process (the language server) sees a changed table soon. A refusal is
/// kept as an answer is: a statement of one database's dialect is asked
/// of every connection a program has when none is named, and the one that
/// refuses it would be asked again by every worker.
static DESCRIBE_ANSWERS: std::sync::Mutex<Option<std::collections::HashMap<(String, String), (std::time::Instant, Result<Vec<(String, String)>, String>)>>> = std::sync::Mutex::new(None);

/// How long a database's answer about a statement is kept
const DESCRIBE_KEPT: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(test)]
thread_local! {
    /// How many times this thread asked a database to describe a statement
    pub static DESCRIBES_ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Describe a statement against a database URL, keeping one connection per
/// URL for the build. A SQLite file that does not exist yet is not created
/// by asking: only the program makes its database. For a program that makes
/// its own tables, a SQLite database that
/// does not exist yet — or one missing a table the statement reads — is
/// described from a scratch copy the program's `CREATE` statements build,
/// so a new app's columns are typed on its first build as on every later one.
/// `IN ?` as the list of one it is sent as, `IN (?)`: a list parameter's
/// `?` is only ever sent expanded, and no database prepares `IN $2` (finch's
/// headlines, asked about as written, went untyped)
pub fn in_lists_as_one(sql: &str) -> String {
    use crow_runtime::sql::{pieces, Dialect, Piece};
    let mut out = String::with_capacity(sql.len() + 8);
    let mut after_in = false;
    for (piece, text) in pieces(sql, Dialect::Any) {
        out.push_str(if after_in && text == "?" { "(?)" } else { text });
        if piece != Piece::Space {
            after_in = piece == Piece::Word && text.eq_ignore_ascii_case("in");
        }
    }
    out
}

/// What a statement does, read from its text in any dialect sqlparser
/// reads (its `IN ?` as the `IN (?)` it is sent as): a read — a `SELECT`
/// without `INTO`, `VALUES`, `SHOW`, `EXPLAIN`, `DESCRIBE`, a `PRAGMA`
/// asked — a write, reading rows back where a `RETURNING` clause says, or
/// not known, where the text parses in no dialect. A write a `WITH` leads
/// to is one (`WITH x AS (…) INSERT …`, which had been a read: a derivation
/// was let write a row each time its page was drawn), and so is one it
/// names (Postgres: `WITH gone AS (DELETE … RETURNING *) SELECT …`), or one
/// `EXPLAIN ANALYZE` runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    Reads,
    Writes { reads_back: bool },
    Unknown,
}

pub fn classify(statement: &str) -> Does {
    use sqlparser::dialect::{ClickHouseDialect, Dialect, GenericDialect, PostgreSqlDialect, SQLiteDialect};
    use sqlparser::parser::Parser;
    let listed = in_lists_as_one(statement);
    let dialects: [&dyn Dialect; 4] = [&GenericDialect {}, &PostgreSqlDialect {}, &SQLiteDialect {}, &ClickHouseDialect {}];
    let Some(statements) = dialects.iter().find_map(|d| Parser::parse_sql(*d, &listed).ok()) else { return Does::Unknown };
    let mut all = Does::Reads;
    for s in &statements {
        all = match (all, statement_does(s)) {
            (Does::Writes { reads_back: a }, Does::Writes { reads_back: b }) => Does::Writes { reads_back: a || b },
            (Does::Reads, one) => one,
            (before, _) => before,
        };
    }
    all
}

fn statement_does(s: &sqlparser::ast::Statement) -> Does {
    use sqlparser::ast::Statement;
    let writes = |reads_back: bool| Does::Writes { reads_back };
    match s {
        Statement::Query(q) => query_does(q),
        Statement::Explain { analyze: true, statement, .. } if statement_does(statement) != Does::Reads => writes(true),
        Statement::Explain { .. } | Statement::ExplainTable { .. } | Statement::ShowTables { .. } | Statement::ShowColumns { .. } | Statement::ShowVariable { .. } | Statement::ShowDatabases { .. } | Statement::ShowSchemas { .. } | Statement::ShowFunctions { .. } | Statement::ShowViews { .. } | Statement::Pragma { value: None, .. } => Does::Reads,
        Statement::Insert(insert) => writes(insert.returning.is_some()),
        Statement::Update(update) => writes(update.returning.is_some()),
        Statement::Delete(delete) => writes(delete.returning.is_some()),
        _ => writes(false),
    }
}

fn query_does(q: &sqlparser::ast::Query) -> Does {
    let own = body_does(q.body.as_ref());
    let named = q.with.iter().flat_map(|w| &w.cte_tables).any(|cte| query_does(&cte.query) != Does::Reads);
    if named && own == Does::Reads { Does::Writes { reads_back: true } } else { own }
}

/// What a query's body does; of a `UNION`, what either side does.
fn body_does(body: &sqlparser::ast::SetExpr) -> Does {
    use sqlparser::ast::SetExpr;
    match body {
        SetExpr::Insert(s) | SetExpr::Update(s) | SetExpr::Delete(s) | SetExpr::Merge(s) => statement_does(s),
        SetExpr::Select(select) if select.into.is_some() => Does::Writes { reads_back: false },
        SetExpr::Query(inner) => query_does(inner),
        SetExpr::SetOperation { left, right, .. } => match (body_does(left), body_does(right)) {
            (Does::Reads, does) | (does, _) => does,
        },
        _ => Does::Reads,
    }
}

/// Whether a statement writes, for the compiler's effect kinds: handed
/// the literal, or nothing where the statement is built as the program
/// runs, which writes for all it can tell. A statement no dialect reads
/// is judged by its first word (a `SELECT` with no `INTO` reads).
pub fn writes(statement: Option<&str>) -> bool {
    let Some(text) = statement else { return true };
    match classify(text) {
        Does::Reads => false,
        Does::Writes { .. } => true,
        Does::Unknown => {
            let upper = text.to_ascii_uppercase();
            let first = upper.split(|c: char| !c.is_ascii_alphabetic()).find(|w| !w.is_empty()).unwrap_or("");
            !(matches!(first, "SELECT" | "WITH" | "VALUES" | "SHOW" | "EXPLAIN" | "DESCRIBE" | "DESC" | "PRAGMA") && !upper.contains(" INTO ")) || crate::writes(crate::Dialect::Any, text)
        }
    }
}

/// The columns a statement answers on a live connection to `url`, each
/// marked where it can hold NULL: what `crow db describe <url> <sql>`
/// prints, which `describe_by_process` reads for a driver written in Crow.
pub fn of_url(url: &str, sql: &str) -> Result<Vec<(String, String)>, String> {
    let db = crate::connect(url, Some(1))?;
    described(&db, sql)
}

/// The columns a statement answers on a connection, without running it —
/// the one answer the compiler asks for at build time and `describe[conn,
/// sql]` gives as the program runs (`DbHandle::describe`): what the
/// backend says, then, where SQLite types no computed column (stepped once
/// with null parameters, no row came back), the statement's own reading
/// (`sql_types::select_kinds`), each column that can hold NULL marked `?`
/// (`mark_nullable`), and a column nothing types — a parameter alone —
/// text, as the compiler reads it. (The program's `describe` had answered
/// the backend's word alone: no `?` on SQLite or Postgres, and on SQLite
/// `unknown` for a computed column the probe found no row for.) A replay's
/// records are the compiler's answers already, and are answered as they
/// are.
pub fn described(db: &crate::DbHandle, sql: &str) -> Result<Vec<(String, String)>, String> {
    if db.describes_fully() {
        return db.described_by_backend(sql);
    }
    let listed = in_lists_as_one(sql);
    let sql = listed.as_str();
    let mut cols = db.described_by_backend(sql)?;
    if db.backend_name() == "sqlite" && cols.iter().any(|(_, k)| k == "unknown") {
        let columns_of = |table: &str| -> Vec<(String, String)> {
            let frame = match db.query(&format!("PRAGMA table_info(\"{}\")", table.replace('"', "\"\"")), &[]) {
                Ok(f) => f,
                Err(_) => return Vec::new(),
            };
            let text = |name: &str| -> Vec<String> {
                frame.columns.iter().position(|c| c == name)
                    .and_then(|i| match frame.data[i].as_ref() { crow_runtime::frame::Column::Str(v) => Some(v.to_vec()), _ => None })
                    .unwrap_or_default()
            };
            text("name").into_iter().zip(text("type")).collect()
        };
        if let Some(kinds) = crate::sql_types::select_kinds(sql, &columns_of)
            && kinds.len() == cols.len()
        {
            for ((_, k), typed) in cols.iter_mut().zip(kinds) {
                if k == "unknown"
                    && let Some(t) = typed
                {
                    *k = t;
                }
            }
        }
    }
    mark_nullable(db, sql, &mut cols);
    for (_, k) in cols.iter_mut() {
        if let Some(rest) = k.strip_prefix("unknown") {
            *k = format!("str{}", rest);
        }
    }
    Ok(cols)
}

pub fn columns(url: &str, sql: &str, ddl: &[String]) -> Result<Vec<(String, String)>, String> {
    // (a statement that writes and reads nothing back answers an empty
    // frame: no database is asked about a CREATE)
    if classify(sql) == (Does::Writes { reads_back: false }) {
        return Ok(Vec::new());
    }
    let listed = in_lists_as_one(sql);
    let sql = listed.as_str();
    let sqlite_path = url.strip_prefix("sqlite://");
    let missing = sqlite_path.map_or(false, |p| p == ":memory:" || !std::path::Path::new(p).exists());
    if missing {
        if ddl.is_empty() {
            return Err(format!("{} does not exist yet", url));
        }
        return describe_on(&program_key(url, ddl), "sqlite://:memory:", ddl, sql);
    }
    match describe_on(url, url, &[], sql) {
        Err(e) if sqlite_path.is_some() && !ddl.is_empty() && e.contains("no such table") => describe_on(&program_key(url, ddl), "sqlite://:memory:", ddl, sql),
        other => other,
    }
}

/// The scratch database a program's own CREATE statements build: one per
/// set of statements, so programs lowered in one process — the test suite,
/// the language server — never meet each other's tables. (Keyed by the URL
/// alone, every `sqlite://:memory:` program shared the first one's tables,
/// and a later program's cells went untyped.)
fn program_key(url: &str, ddl: &[String]) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ddl.hash(&mut h);
    format!("{}#program#{:016x}", url, h.finish())
}

/// Describe on the build's connection for `key` (opened on `url`, built from
/// `ddl` when it is new).
pub fn describe_on(key: &str, url: &str, ddl: &[String], sql: &str) -> Result<Vec<(String, String)>, String> {
    let asked = (key.to_string(), sql.to_string());
    let kept = DESCRIBE_ANSWERS.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|a| a.get(&asked).filter(|(at, _)| at.elapsed() < DESCRIBE_KEPT).map(|(_, c)| c.clone()));
    if let Some(answer) = kept {
        return answer;
    }
    let answer = describe_asking(key, url, ddl, sql);
    DESCRIBE_ANSWERS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(std::collections::HashMap::new).insert(asked, (std::time::Instant::now(), answer.clone()));
    answer
}

/// How many seconds a database has to say what a statement answers, each
/// time the compiler asks: `CROW_DESCRIBE_SECONDS`, or half a minute. One
/// that has not said by then is told to stop, and the statement is typed
/// from what it answered last; a build had waited ten minutes, and asked
/// again, while the server worked on both.
pub fn seconds_given() -> u64 {
    std::env::var("CROW_DESCRIBE_SECONDS").ok().and_then(|n| n.trim().parse().ok()).filter(|n| *n > 0).unwrap_or(30)
}

/// The columns in what `crow db describe` printed: its last line, as JSON
/// (a driver may have logged what it swept before it).
fn columns_printed(out: &str) -> Result<Vec<(String, String)>, String> {
    serde_json::from_str(out.trim().lines().last().unwrap_or("")).map_err(|e| format!("crow db describe answered no columns: {}", e))
}

/// The answer of `crow db describe <url> <sql>`, run by this very binary.
fn describe_by_process(url: &str, sql: &str) -> Result<Vec<(String, String)>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find crow itself: {}", e))?;
    // (a test binary is not crow: the database is not reached, as one that
    // does not answer is not)
    if exe.file_stem().and_then(|s| s.to_str()) != Some("crow") {
        return Err("crow db describe runs from the crow binary alone".to_string());
    }
    if std::env::var("CROW_DEBUG_SCHEMAS").is_ok() {
        eprintln!("DESCRIBE asks {} for `{}…`", crate::shown_url(url), sql.chars().take(50).collect::<String>());
    }
    // (the address goes on its input: a command line is read by every user
    // of the machine, and each build had shown the password in it. The
    // input stays open until the answer: its end says that this process is
    // gone, and the question is withdrawn — so it runs out of the reach of
    // the terminal's Ctrl-C, which would end it with no word to the server)
    let piped = std::process::Stdio::piped;
    let mut asking = std::process::Command::new(exe);
    asking.args(["db", "describe", "-", sql]).env("CROW_NO_DESCRIBE", "1").stdin(piped()).stdout(piped()).stderr(piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut asking, 0);
    let out = asking
        .spawn()
        .and_then(|mut child| {
            let mut input = child.stdin.take();
            // (one that ended before it read this says why itself)
            let _told = input.as_mut().map(|to| std::io::Write::write_all(to, format!("{}\n", url).as_bytes()));
            let out = child.wait_with_output();
            drop(input);
            out
        })
        .map_err(|e| format!("cannot run crow db describe: {}", e))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if said.is_empty() { "crow db describe answered nothing".to_string() } else { said });
    }
    columns_printed(&String::from_utf8_lossy(&out.stdout))
}

/// Ask the database (see `describe_on`, which keeps the answers).
pub fn describe_asking(key: &str, url: &str, ddl: &[String], sql: &str) -> Result<Vec<(String, String)>, String> {
    #[cfg(test)]
    DESCRIBES_ASKED.with(|n| n.set(n.get() + 1));
    // a database whose driver is written in Crow is asked by a process of
    // its own (`crow db describe`): the driver runs in an interpreter, and
    // this lowering, which asks from inside, is not a place to start one
    if url.starts_with("clickhouse://") || url.starts_with("postgres://") || url.starts_with("postgresql://") {
        return describe_by_process(url, sql);
    }
    DESCRIBE_HANDLES.with(|h| {
        let mut map = h.borrow_mut();
        let handle = map.entry(key.to_string()).or_insert_with(|| {
            let db = crate::connect(url, Some(1))?;
            for statement in ddl {
                let _ = db.exec(statement, &[]);
            }
            Ok(db)
        });
        match handle {
            // (SQLite types no computed column, and a statement whose
            // parameters match no row shows none: `described` types those
            // from the statement and the tables' declared columns)
            Ok(db) => described(db, sql),
            Err(e) => Err(e.clone()),
        }
    })
}

/// Mark the columns of a statement's rows that can hold NULL, as its tables'
/// declarations and the statement say (`sql_types::select_nulls`): their
/// kinds end in `?`, and their cells are fallible. SQLite and Postgres
/// describe no column's nullability, so each table's declared NOT NULLs
/// are asked for; a statement that is not read that way can hold NULL in
/// every column. ClickHouse's DESCRIBE says it itself (`Nullable(…)`).
pub fn mark_nullable(db: &crate::DbHandle, sql: &str, cols: &mut [(String, String)]) {
    use crow_runtime::frame::Column;
    let postgres = db.backend_name() == "postgres";
    if !postgres && db.backend_name() != "sqlite" {
        return;
    }
    let read = |frame: &crow_runtime::frame::CrowFrame, name: &str| -> Vec<String> {
        frame.columns.iter().position(|c| c == name).map(|i| match frame.data[i].as_ref() {
            Column::Str(v) => v.to_vec(),
            Column::Int(v) => v.iter().map(|x| x.to_string()).collect(),
            Column::Bool(v) => v.iter().map(|x| x.to_string()).collect(),
            _ => Vec::new(),
        }).unwrap_or_default()
    };
    let columns_of = |table: &str| -> Vec<(String, bool)> {
        if postgres {
            let q = "SELECT attname::text AS name, attnotnull AS notnull FROM pg_attribute WHERE attrelid = to_regclass(?) AND attnum > 0 AND NOT attisdropped ORDER BY attnum";
            let Ok(frame) = db.query(q, &[serde_json::Value::String(table.to_string())]) else { return Vec::new() };
            read(&frame, "name").into_iter().zip(read(&frame, "notnull")).map(|(n, nn)| (n, nn == "true")).collect()
        } else {
            let t = table.rsplit('.').next().unwrap_or(table);
            let Ok(frame) = db.query(&format!("PRAGMA table_info(\"{}\")", t.replace('"', "\"\"")), &[]) else { return Vec::new() };
            let (names, types, notnull, pk) = (read(&frame, "name"), read(&frame, "type"), read(&frame, "notnull"), read(&frame, "pk"));
            // an INTEGER PRIMARY KEY is the row's id, never NULL
            let keys = pk.iter().filter(|p| *p != "0").count();
            names.into_iter().enumerate().map(|(i, n)| {
                let rowid = keys == 1 && pk.get(i).map_or(false, |p| p != "0") && types.get(i).map_or(false, |t| t.eq_ignore_ascii_case("integer"));
                (n, rowid || notnull.get(i).map_or(false, |x| x == "1"))
            }).collect()
        }
    };
    let nulls = crate::sql_types::select_nulls(sql, postgres, &columns_of).filter(|v| v.len() == cols.len());
    for (i, (_, kind)) in cols.iter_mut().enumerate() {
        if nulls.as_ref().map_or(true, |v| v[i]) && !kind.ends_with('?') {
            kind.push('?');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A statement that writes is one wherever it says so: after a `WITH`,
    /// in one, or run by an `EXPLAIN ANALYZE`; a word it only names is no
    /// write
    #[test]
    fn a_write_is_told_wherever_it_stands() {
        let writes = |reads_back| Does::Writes { reads_back };
        for (sql, does) in [
            ("WITH x AS (SELECT 1 AS n) INSERT INTO t (n) SELECT n FROM x", writes(false)),
            ("WITH x AS (SELECT 1 AS n) INSERT INTO t (n) SELECT n FROM x RETURNING n", writes(true)),
            ("WITH x AS (SELECT 1 AS n) UPDATE t SET n = 2 WHERE n IN (SELECT n FROM x)", writes(false)),
            ("WITH x AS (SELECT 1 AS n) DELETE FROM t WHERE n IN (SELECT n FROM x)", writes(false)),
            ("WITH gone AS (DELETE FROM t WHERE n = ? RETURNING n) SELECT count(*) FROM gone", writes(true)),
            ("EXPLAIN ANALYZE DELETE FROM t", writes(true)),
            ("SELECT n INTO copied FROM t", writes(false)),
            ("SELECT n INTO copied FROM t UNION SELECT 3", writes(false)),
            ("SELECT 3 UNION ALL SELECT n FROM t EXCEPT SELECT 4", Does::Reads),
            ("INSERT INTO t (n) VALUES (?) RETURNING n", writes(true)),
            ("PRAGMA foreign_keys = 1", writes(false)),
            ("WITH x AS (SELECT 1 AS n) SELECT n FROM x", Does::Reads),
            ("(SELECT 1) UNION (SELECT 2)", Does::Reads),
            ("EXPLAIN DELETE FROM t", Does::Reads),
            ("EXPLAIN ANALYZE SELECT n FROM t WHERE n IN ?", Does::Reads),
            ("SELECT replace(name, 'insert into t', '') AS updated FROM t -- delete", Does::Reads),
            ("SELECT n FROM t FOR UPDATE", Does::Reads),
        ] {
            assert_eq!(classify(sql), does, "{}", sql);
        }
    }

    /// What a driver logs as it connects is no part of the answer: a
    /// sweep's line had left the statement after it untyped
    #[test]
    fn the_answer_is_the_last_line_printed() {
        let n = vec![("n".to_string(), "int".to_string())];
        assert_eq!(columns_printed("[[\"n\",\"int\"]]\n"), Ok(n.clone()));
        assert_eq!(columns_printed("crow db: stopping queries a finished run (process 7) left running on h:8123\n[[\"n\",\"int\"]]\n"), Ok(n));
        assert!(columns_printed("").unwrap_err().starts_with("crow db describe answered no columns: "));
    }

    /// A recording runs on the real database only what reads
    #[test]
    fn what_a_recording_may_run() {
        use crate::fixtures::reads_only;
        for sql in ["SELECT replace(name, 'a', 'b') FROM t", "-- it's all\nSELECT query FROM system.processes", "SHOW TABLES", "EXPLAIN SELECT 1", "SELECT n FROM t WHERE n IN ?"] {
            assert!(reads_only(sql), "{}", sql);
        }
        for sql in ["WITH x AS (SELECT 5 AS n -- it's one\n) INSERT INTO t (n) SELECT n FROM x", "SELECT n INTO copied FROM t", "WITH d AS (DELETE FROM t RETURNING n) SELECT n FROM d", "/* it's */ DELETE FROM t", "EXPLAIN ANALYZE DELETE FROM t", "PRAGMA user_version", "CALL settle()"] {
            assert!(!reads_only(sql), "{}", sql);
        }
    }

    /// A SQLite computed column is typed from the statement when no row
    /// answers the describe probe — finch's blotter P&L read as text in the
    /// compiled program while the interpreter read a number
    #[test]
    fn a_sqlite_computed_column_is_typed_without_a_row() {
        let dir = std::env::temp_dir().join(format!("crow_describe_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("book.db");
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        crate::connect(&url, Some(1)).unwrap().exec("CREATE TABLE trades (session_id INTEGER, shares INTEGER, entry_px REAL, exit_px REAL)", &[]).unwrap();
        let cols = columns(&url, "SELECT shares, round((exit_px - entry_px) * shares, 2) AS pnl FROM trades WHERE session_id = ?", &[]).unwrap();
        // (no column is declared NOT NULL: each can hold NULL)
        assert_eq!(cols, vec![("shares".to_string(), "int?".to_string()), ("pnl".to_string(), "float?".to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a program's `describe[conn, sql]` answers on SQLite is what the
    /// compiler reads (`DbHandle::describe`): a column that can hold NULL
    /// marked `?`, a computed column of a statement no row answers typed
    /// from the statement, `IN ?` described as a list of one, and a
    /// parameter alone text — where it had answered the database's word
    /// alone: no `?`, `unknown`, and an error for `IN ?`
    #[test]
    fn a_programs_describe_is_the_compilers() {
        let db = crate::connect("sqlite://:memory:", None).unwrap();
        db.exec("CREATE TABLE trades (id INTEGER PRIMARY KEY, sym TEXT NOT NULL, shares INTEGER, entry_px REAL, exit_px REAL)", &[]).unwrap();
        let pairs = |v: &[(&str, &str)]| -> Vec<(String, String)> { v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let cols = db.describe("SELECT id, sym, shares, round((exit_px - entry_px) * shares, 2) AS pnl FROM trades WHERE id = ?").unwrap();
        assert_eq!(cols, pairs(&[("id", "int"), ("sym", "str"), ("shares", "int?"), ("pnl", "float?")]));
        let cols = db.describe("SELECT count(*) AS n, sym FROM trades WHERE sym IN ? GROUP BY sym").unwrap();
        assert_eq!(cols, pairs(&[("n", "int"), ("sym", "str")]));
        let cols = db.describe("SELECT ? AS asked").unwrap();
        assert_eq!(cols, pairs(&[("asked", "str?")]));
        // (the compiler's own answer, asked through the provider, is the same)
        let path = std::env::temp_dir().join(format!("crow_describe_program_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        crate::connect(&url, Some(1)).unwrap().exec("CREATE TABLE trades (id INTEGER PRIMARY KEY, sym TEXT NOT NULL, shares INTEGER, entry_px REAL, exit_px REAL)", &[]).unwrap();
        let sql = "SELECT id, sym, shares, round((exit_px - entry_px) * shares, 2) AS pnl FROM trades WHERE id = ?";
        assert_eq!(columns(&url, sql, &[]).unwrap(), crate::connect(&url, Some(1)).unwrap().describe(sql).unwrap());
        let _ = std::fs::remove_file(&path);
    }

    /// A statement with a list parameter (`IN ?`) is asked about as the list
    /// of one it is sent as: no database prepares `IN ?`
    #[test]
    fn a_list_parameter_is_described_as_a_list_of_one() {
        assert_eq!(in_lists_as_one("SELECT a FROM t WHERE b IN ? AND c NOT IN  ? AND d = '? IN ?' AND e = ? AND MIN(f) > ?"), "SELECT a FROM t WHERE b IN (?) AND c NOT IN  (?) AND d = '? IN ?' AND e = ? AND MIN(f) > ?");
        assert_eq!(in_lists_as_one("SELECT a -- it's\nFROM t WHERE b IN -- which?\n?"), "SELECT a -- it's\nFROM t WHERE b IN -- which?\n(?)");
        let dir = std::env::temp_dir().join(format!("crow_describe_in_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("in.db");
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        crate::connect(&url, Some(1)).unwrap().exec("CREATE TABLE news (sym TEXT NOT NULL, at REAL NOT NULL)", &[]).unwrap();
        let cols = columns(&url, "SELECT sym, at FROM news WHERE sym IN ?", &[]).unwrap();
        assert_eq!(cols, vec![("sym".to_string(), "str".to_string()), ("at".to_string(), "float".to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A statement described twice within the minute is asked once: the
    /// second program lowered in a process (each test block's) takes the
    /// first's answer
    #[test]
    fn a_statement_is_described_once_a_minute() {
        let dir = std::env::temp_dir().join(format!("crow_describe_kept_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("kept.db");
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        crate::connect(&url, Some(1)).unwrap().exec("CREATE TABLE bars (sym TEXT NOT NULL, px REAL)", &[]).unwrap();
        let before = DESCRIBES_ASKED.with(|n| n.get());
        let first = columns(&url, "SELECT sym, px FROM bars WHERE sym = ?", &[]).unwrap();
        let second = columns(&url, "SELECT sym, px FROM bars WHERE sym = ?", &[]).unwrap();
        assert_eq!(first, second);
        assert_eq!(first, vec![("sym".to_string(), "str".to_string()), ("px".to_string(), "float?".to_string())]);
        assert_eq!(DESCRIBES_ASKED.with(|n| n.get()) - before, 1, "the second describe asked again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two programs in one process, each making its own in-memory tables of
    /// one name, are described from their own tables (the second had been
    /// described from the first's, and its cells went untyped: a clean
    /// clone's test suite refused parity 92)
    #[test]
    fn each_program_is_described_from_its_own_tables() {
        let url = "sqlite://:memory:";
        let a = columns(url, "SELECT v FROM t_own_tables", &["CREATE TABLE t_own_tables (v INTEGER NOT NULL)".to_string()]).unwrap();
        let b = columns(url, "SELECT v, w FROM t_own_tables", &["CREATE TABLE t_own_tables (v TEXT NOT NULL, w REAL NOT NULL)".to_string()]).unwrap();
        assert_eq!(a, vec![("v".to_string(), "int".to_string())]);
        assert_eq!(b, vec![("v".to_string(), "str".to_string()), ("w".to_string(), "float".to_string())]);
    }
}
