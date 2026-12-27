//! `crow_db` — Crow database module.
//!
//! Provides unified connectivity to SQLite, PostgreSQL, and ClickHouse
//! with connection pooling, bulk operations, transactions, and migrations.
//!
//! ```text
//! use db
//!
//! conn = connect['sqlite://data.db']
//! exec[conn, 'CREATE TABLE users [id INTEGER PRIMARY KEY, name TEXT]']
//! users = query[conn, 'SELECT * FROM users']
//! ```

// A runtime function answers its reason, or stops with it: it never
// panics (docs/bug-classes.md §3). `cargo clippy`, which the gate and CI
// run, refuses a panic, an unwrap or an expect that is not allowed with the
// invariant that makes it safe.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable, clippy::todo, clippy::unimplemented))]

use std::sync::Arc;
use crow_runtime::frame::CrowFrame;
use crow_runtime::sql::{pieces, Dialect, Piece};

#[cfg(feature = "sqlite")]
pub mod sqlite;

pub mod migrate;

/// The handle for a driver written in Crow: ClickHouse, Postgres.
pub mod driven;

pub mod schema;
/// What a recording kept, and the replay that answers from it.
pub mod fixtures;
/// What a database says a statement answers: `query`'s provider (the
/// compiler's; a generated program builds without SQLite and needs none).
#[cfg(feature = "sqlite")]
pub mod describe;
/// The kinds SQLite gives a SELECT's computed columns, and which columns
/// a statement can hold NULL in, read from the statement itself.
#[cfg(feature = "sqlite")]
pub mod sql_types;

/// What a transaction's function can do: the database's verbs, each on the
/// transaction's own connection.
/// No Send + Sync requirement (transaction handles are single-threaded).
pub trait DbTx {
    /// Execute a SELECT and return results as a frame.
    fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String>;

    /// Execute DDL/DML. Returns affected row count.
    fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String>;

    /// Execute a file of statements, separated by semicolons.
    fn script(&self, sql: &str) -> Result<(), String> {
        self.exec(sql, &[]).map(|_| ())
    }

    /// Insert a frame's rows into a table, all of them or none.
    fn insert(&self, _table: &str, _frame: &CrowFrame) -> Result<i64, String> {
        Err("insert is not supported on this transaction".to_string())
    }

    /// The columns a statement would return, without running it.
    fn describe(&self, _sql: &str) -> Result<Vec<(String, String)>, String> {
        Err("describe is not supported on this transaction".to_string())
    }

    /// A transaction inside this one, whose failure undoes its own
    /// statements alone.
    fn transact(&self, _f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String> {
        Err("a transaction inside this one is not supported".to_string())
    }
}

/// An array parameter stands for a list: its `?` becomes `(?, ?, …)` and
/// its elements take those places — `WHERE id IN ?` on every backend. A `?`
/// in a string, a quoted name or a comment is its text. An empty list
/// matches nothing, so `NOT IN` one leaves nothing out.
pub fn expand_array_params(dialect: Dialect, sql: &str, params: &[serde_json::Value]) -> (String, Vec<serde_json::Value>) {
    if !params.iter().any(|p| p.is_array()) {
        return (sql.to_string(), params.to_vec());
    }
    let mut out = String::with_capacity(sql.len() + 16);
    let mut flat: Vec<serde_json::Value> = Vec::with_capacity(params.len());
    let mut given = params.iter();
    // the two words before a piece: whether a list is one `IN` asks of
    let mut before = (String::new(), String::new());
    for (piece, text) in pieces(sql, dialect) {
        if (piece, text) != (Piece::Mark, "?") {
            out.push_str(text);
            if piece != Piece::Space {
                before = (std::mem::take(&mut before.1), if piece == Piece::Word { text.to_ascii_uppercase() } else { String::new() });
            }
            continue;
        }
        let (first, last) = std::mem::take(&mut before);
        match given.next() {
            // (`x NOT IN (NULL)` is NULL, which had left every row out; an
            // empty list is one SQLite takes as it is, Postgres does not, and
            // ClickHouse never matches a NULL)
            Some(serde_json::Value::Array(items)) if items.is_empty() => out.push_str(match dialect {
                Dialect::Sqlite if last == "IN" => "()",
                Dialect::Postgres if last == "IN" && first == "NOT" => "(NULL) IS NOT FALSE",
                Dialect::Postgres if last == "IN" => "(NULL) IS TRUE",
                _ => "(NULL)",
            }),
            Some(serde_json::Value::Array(items)) => {
                out.push('(');
                out.push_str(&vec!["?"; items.len()].join(", "));
                out.push(')');
                flat.extend(items.iter().cloned());
            }
            Some(other) => {
                out.push('?');
                flat.push(other.clone());
            }
            None => out.push('?'),
        }
    }
    // (one the statement has no place for is still given: the database
    // says so, as it does of any other)
    flat.extend(given.cloned());
    (out, flat)
}

/// Whether a statement writes, or locks what it reads: what opens a
/// handler's transaction. The word that says so may come after a comment,
/// after the queries a `WITH` names first, or after the `EXPLAIN ANALYZE`
/// that runs it. A statement that runs what is written elsewhere (`CALL`,
/// `DO`, `EXECUTE`) writes, for all its text can tell.
fn writes(dialect: Dialect, sql: &str) -> bool {
    let all: Vec<String> = pieces(sql, dialect).filter(|(p, _)| *p == Piece::Word).map(|(_, w)| w.to_ascii_uppercase()).collect();
    let mut words = all.iter().map(String::as_str);
    let mut first = words.next();
    if first == Some("EXPLAIN") && words.clone().any(|w| w == "ANALYZE" || w == "ANALYSE") {
        // (past its options, `(ANALYZE, BUFFERS, FORMAT JSON)`)
        first = words.find(|w| matches!(*w, "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "CREATE" | "REFRESH" | "EXECUTE"));
    }
    match first {
        Some("INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "UPSERT" | "MERGE" | "CREATE" | "DROP" | "ALTER" | "TRUNCATE" | "LOCK") => true,
        Some("CALL" | "DO" | "EXECUTE" | "COPY" | "REFRESH" | "GRANT" | "REVOKE") => true,
        Some("WITH" | "SELECT") => {
            let mut before = "";
            words.any(|w| {
                let says = match w {
                    // (`FOR UPDATE` and `FOR NO KEY UPDATE` lock)
                    "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "INTO" => true,
                    "SHARE" => before == "FOR" || before == "KEY",
                    _ => false,
                };
                before = w;
                says
            })
        }
        _ => false,
    }
}

/// Whether a statement only reads, so that it may be sent once more where
/// its connection was lost. One that cannot be told (a `SET`, a batch of
/// several) is not: a statement that had been done was done twice.
pub(crate) fn only_reads(dialect: Dialect, sql: &str) -> bool {
    let all = migrate::statements(dialect, sql);
    let [one] = all.as_slice() else { return false };
    let mut words = migrate::words(dialect, one).into_iter();
    match words.next().as_deref() {
        Some("SELECT" | "WITH" | "VALUES" | "TABLE") => !writes(dialect, one),
        Some("SHOW" | "DESCRIBE" | "DESC" | "EXISTS") => true,
        Some("EXPLAIN") => !words.any(|w| w == "ANALYZE" || w == "ANALYSE"),
        _ => false,
    }
}

/// A url as a message shows it: without its password, and without its
/// options, which may hold one.
pub fn shown_url(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some(("sqlite", _)) => return url.to_string(),
        Some((scheme, rest)) => (format!("{}://", scheme), rest),
        None => (String::new(), url),
    };
    // (the last `@` ends the user, as `driven::Url` reads one: a password
    // may be written with one in it)
    match rest.rsplit_once('@') {
        Some((auth, host)) => format!("{}{}@{}", scheme, auth.split(':').next().unwrap_or(""), host.split('?').next().unwrap_or("")),
        None => format!("{}{}", scheme, rest.split('?').next().unwrap_or("")),
    }
}

/// The name `insert` was given, as a statement may hold it: one name, its
/// schema's before it if it has one, each plain or in its quotes. Anything
/// else is no table's name; it had gone into the statement as it was, which
/// is how a statement of someone else's making is run.
fn table_named(dialect: Dialect, table: &str) -> Result<&str, String> {
    let name = |p: Piece, t: &str| match p {
        Piece::Word => true,
        Piece::Quoted => {
            let (open, close) = (&t[..1], if t.starts_with('[') { "]" } else { &t[..1] });
            t.len() > 2 && t.strip_prefix(open).and_then(|t| t.strip_suffix(close)).is_some_and(|inside| !inside.replace(&close.repeat(2), "").contains(close))
        }
        _ => false,
    };
    let mut n = 0;
    let fits = pieces(table, dialect).all(|(p, t)| {
        n += 1;
        if n % 2 == 1 { name(p, t) } else { (p, t) == (Piece::Mark, ".") }
    });
    if fits && n % 2 == 1 { Ok(table) } else { Err(format!("'{}' is not the name of a table: a name with other characters than letters, digits and _ is written in double quotes", table)) }
}

/// A database connection handle — internally a pool.
/// Users never manage individual connections.
pub trait CrowDb: Send + Sync {
    /// Execute a SELECT and return results as a frame.
    fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String>;

    /// Execute DDL/DML (CREATE, INSERT, UPDATE, DELETE). Returns affected row count.
    fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String>;

    /// Execute a file of statements, separated by semicolons, in no
    /// transaction but its own.
    fn script(&self, sql: &str) -> Result<(), String> {
        self.exec(sql, &[]).map(|_| ())
    }

    /// Bulk insert a frame into a table using backend-specific fast paths.
    fn insert(&self, table: &str, frame: &CrowFrame) -> Result<i64, String>;

    /// Execute a function inside a transaction.
    /// Checks out one connection, begins transaction, calls f, commits or rolls back.
    fn transact(&self, f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String>;

    /// Run forward-only SQL migrations from a directory.
    fn migrate(&self, dir: &str) -> Result<i64, String>;

    /// Backend name for error messages.
    fn backend_name(&self) -> &str;

    /// The columns a statement would return — name and coarse kind
    /// (`int` `float` `str` `bool` `datetime`) — without running it. The
    /// compiler asks so a frame read from a query has typed cells.
    fn describe(&self, _sql: &str) -> Result<Vec<(String, String)>, String> {
        Err(format!("{}: describe is not supported", self.backend_name()))
    }

    /// Whether `describe` answers each column's kind as the compiler reads
    /// it already — computed columns typed, those that can hold NULL marked
    /// `?` — as a replay's records do, which are the compiler's answers;
    /// otherwise the statement is read for what the backend leaves out
    /// (`describe::described`).
    fn describes_fully(&self) -> bool {
        false
    }

    /// Run `f` holding the database's lock for changing its schema, in one
    /// transaction where the database has them: two processes starting at
    /// once reconcile one after the other (crate::schema). A backend with
    /// neither (ClickHouse) runs `f` as it is, and the statements it is
    /// handed say `IF NOT EXISTS`.
    fn schema_lock(&self, f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String> {
        f(&Unlocked(self))
    }

    /// Open a transaction for a handler's scope on a connection of its own.
    /// `None` for a backend without transactions (ClickHouse): its writes
    /// land as they are made.
    fn begin_scope(&self) -> Option<Result<Box<dyn ScopeTx>, String>> {
        None
    }
}

/// A backend's statements outside any transaction: what a backend without
/// a schema lock reconciles through.
pub(crate) struct Unlocked<'a, D: ?Sized>(&'a D);

impl<D: CrowDb + ?Sized> DbTx for Unlocked<'_, D> {
    fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String> {
        self.0.query(sql, params)
    }

    fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String> {
        self.0.exec(sql, params)
    }
}

/// A transaction a handler opened on one connection, held for the
/// handler's length: its reads see its writes, and it ends as one.
pub trait ScopeTx: Send {
    fn query(&mut self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String>;
    fn exec(&mut self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String>;
    /// A frame's rows into a table, all of them or none, whatever else the
    /// transaction did.
    fn insert(&mut self, table: &str, frame: &CrowFrame) -> Result<i64, String>;
    /// The columns a statement would return, as the backend says them: on
    /// this connection, which alone sees a table the transaction has made.
    fn describe(&mut self, sql: &str) -> Result<Vec<(String, String)>, String>;
    /// The transaction ended. One let go without this — a stop left the
    /// function it was in — is rolled back.
    fn finish(self: Box<Self>, commit: bool) -> Result<(), String>;
}

/// The transactions of one handler, each with the database it is on (held:
/// known by its address alone, a database let go inside the transaction gave
/// its address, and its transaction, to the next one opened).
type Open = Vec<(Arc<dyn CrowDb>, Box<dyn ScopeTx>)>;

thread_local! {
    /// The transactions the handler running on this thread opened, by handle,
    /// in the order it opened them — `None` outside a handler.
    static SCOPE: std::cell::RefCell<Option<Open>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// The tables written through any handle on this thread since the last
    /// `take_written`: what an interpreted handler wrote, for the live
    /// runtime to wake the readers of (a compiled handler knows statically).
    static WRITTEN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Each write on this thread since the last `take_write_keys`, with what
    /// it says about the rows it touched: which derivations it can have
    /// changed (invalidation by key, session-layer-design.md §3.5).
    static WRITE_KEYS: std::cell::RefCell<Vec<crow_runtime::sql::WriteKeys>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn note_written(sql: &str, params: &[serde_json::Value]) {
    let (_, tables) = crow_runtime::sql::tables_of_sql(sql);
    if !tables.is_empty() {
        // what the write says about its rows, or, when it says nothing a
        // reader can use, that it touched every row of each table
        let keys = crow_runtime::sql::write_keys(sql, params);
        WRITE_KEYS.with(|w| {
            let mut w = w.borrow_mut();
            match keys {
                Some(k) if tables.len() == 1 && tables[0] == k.table => w.push(k),
                _ => w.extend(tables.iter().map(|t| whole_table(t))),
            }
        });
        WRITTEN.with(|w| w.borrow_mut().extend(tables));
    }
}

/// A write that touched any row of a table.
fn whole_table(table: &str) -> crow_runtime::sql::WriteKeys {
    crow_runtime::sql::WriteKeys { table: table.to_string(), known: vec![], changed: vec![], exact: false }
}

/// The writes made on this thread since the last call, in order, each with
/// what it says about the rows it touched; the tables' record goes with
/// them (`take_written`).
pub fn take_write_keys() -> Vec<crow_runtime::sql::WriteKeys> {
    WRITTEN.with(|w| w.borrow_mut().clear());
    let mut keys = WRITE_KEYS.with(|w| std::mem::take(&mut *w.borrow_mut()));
    // a file written is a write to the files a derivation reads
    if crow_runtime::io::take_file_write() {
        keys.push(whole_table(crow_runtime::io::FILES));
    }
    keys
}

/// The tables written on this thread since the last call, each once.
pub fn take_written() -> Vec<String> {
    let mut out = WRITTEN.with(|w| std::mem::take(&mut *w.borrow_mut()));
    out.sort();
    out.dedup();
    out
}

fn scope_begin() {
    SCOPE.with(|s| *s.borrow_mut() = Some(Vec::new()));
}

/// Whether a handler (or a transaction of `transact_calling`'s own) is
/// running on this thread: its statements are routed to its transactions.
fn in_handler() -> bool {
    SCOPE.with(|s| s.borrow().is_some())
}

/// A backend's own transaction as the `DbTx` a function is handed.
pub(crate) struct ScopeView(pub(crate) std::cell::RefCell<Box<dyn ScopeTx>>);

impl DbTx for ScopeView {
    fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String> {
        self.0.try_borrow_mut().map_err(|_| "the transaction is busy".to_string())?.query(sql, params)
    }

    fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String> {
        self.0.try_borrow_mut().map_err(|_| "the transaction is busy".to_string())?.exec(sql, params)
    }

    fn insert(&self, table: &str, frame: &CrowFrame) -> Result<i64, String> {
        self.0.try_borrow_mut().map_err(|_| "the transaction is busy".to_string())?.insert(table, frame)
    }
}

/// The scope a `transact` outside any handler opened on this thread. A stop
/// that leaves its function by unwinding ends it here: the transaction is
/// rolled back, and the thread's later statements are none of its own.
struct OwnScope;

impl Drop for OwnScope {
    fn drop(&mut self) {
        let _ = scope_finish(false);
    }
}

fn scope_finish(commit: bool) -> Result<(), String> {
    let txs = SCOPE.with(|s| s.borrow_mut().take()).unwrap_or_default();
    let mut first_error = None;
    for (_, tx) in txs {
        // a commit that fails rolls the rest back: the handler lands nothing more
        let ok = commit && first_error.is_none();
        if let Err(e) = tx.finish(ok) {
            first_error.get_or_insert(e);
        }
    }
    match first_error {
        Some(e) if e.ends_with(OUTCOME_UNKNOWN) => Err(format!("{}: {}", crow_runtime::txn::COMMIT_UNANSWERED, e)),
        Some(e) => Err(format!("the database refused the commit: {}", e)),
        None => Ok(()),
    }
}

/// How a failure ends whose statement may have been done all the same.
pub(crate) const OUTCOME_UNKNOWN: &str = "whether it took effect is not known";

/// Thread-safe database handle — wraps a trait object.
#[derive(Clone)]
pub struct DbHandle {
    inner: Arc<dyn CrowDb>,
}

impl DbHandle {
    pub fn new(db: impl CrowDb + 'static) -> Self {
        crow_runtime::txn::register(crow_runtime::txn::Hooks { begin: scope_begin, finish: scope_finish });
        DbHandle { inner: Arc::new(db) }
    }

    /// Run `f` on this handle's transaction when a handler is running on
    /// this thread: its first write opens one, and every read after that is
    /// inside it. `None` outside a handler, for a read before any write, and
    /// for a backend without transactions.
    fn in_scope<T>(&self, write: bool, f: impl FnOnce(&mut dyn ScopeTx) -> Result<T, String>) -> Option<Result<T, String>> {
        SCOPE.with(|s| {
            let mut s = s.borrow_mut();
            let txs = s.as_mut()?;
            if let Some((_, tx)) = txs.iter_mut().find(|(db, _)| self.is(db)) {
                return Some(f(tx.as_mut()));
            }
            if !write {
                return None;
            }
            match self.inner.begin_scope()? {
                Ok(mut tx) => {
                    let r = f(tx.as_mut());
                    txs.push((self.inner.clone(), tx));
                    Some(r)
                }
                Err(e) => Some(Err(e)),
            }
        })
    }

    fn dialect(&self) -> Dialect {
        Dialect::of(self.inner.backend_name())
    }

    pub fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String> {
        let (sql, params) = expand_array_params(self.dialect(), sql, params);
        let write = writes(self.dialect(), &sql);
        if write {
            note_written(&sql, &params);
        }
        if let Some(r) = self.in_scope(write, |tx| tx.query(&sql, &params)) {
            return r;
        }
        self.inner.query(&sql, &params)
    }

    /// Column names and kinds of a statement's result, without running it:
    /// each column typed, a computed one too, and marked `?` where it can
    /// hold NULL — one answer for the compiler and for `describe[conn,
    /// sql]` (`describe::described`).
    pub fn describe(&self, sql: &str) -> Result<Vec<(String, String)>, String> {
        #[cfg(feature = "sqlite")]
        {
            describe::described(self, sql)
        }
        #[cfg(not(feature = "sqlite"))]
        {
            self.in_scope(false, |tx| tx.describe(sql)).unwrap_or_else(|| self.inner.describe(sql))
        }
    }

    /// What the backend itself says a statement answers, before the
    /// statement is read for what it leaves out.
    #[cfg(feature = "sqlite")]
    pub(crate) fn described_by_backend(&self, sql: &str) -> Result<Vec<(String, String)>, String> {
        // (inside a transaction, on its connection: on another its tables
        // were not there, and a pool of one was waited for for good)
        self.in_scope(false, |tx| tx.describe(sql)).unwrap_or_else(|| self.inner.describe(sql))
    }

    /// Whether the backend's own answer is the whole one (a replay's).
    #[cfg(feature = "sqlite")]
    pub(crate) fn describes_fully(&self) -> bool {
        self.inner.describes_fully()
    }

    pub fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String> {
        let (sql, params) = expand_array_params(self.dialect(), sql, params);
        note_written(&sql, &params);
        if let Some(r) = self.in_scope(true, |tx| tx.exec(&sql, &params)) {
            return r;
        }
        self.inner.exec(&sql, &params)
    }

    /// `insert[conn, table, frame]`: the frame's rows, all of them or none —
    /// inside a handler, in its transaction, whose other writes a refusal
    /// leaves as they are.
    pub fn insert(&self, table: &str, frame: &CrowFrame) -> Result<i64, String> {
        let table = table_named(self.dialect(), table)?;
        let written = crow_runtime::sql::table_key(table);
        // a frame's rows at once: read as touching the table
        WRITE_KEYS.with(|w| w.borrow_mut().push(whole_table(&written)));
        WRITTEN.with(|w| w.borrow_mut().push(written));
        if let Some(r) = self.in_scope(true, |tx| tx.insert(table, frame)) {
            return r;
        }
        self.inner.insert(table, frame)
    }

    /// `transact[conn, f]`: `f` inside a transaction — BEGIN on a connection
    /// of its own; COMMIT when `f` answers Ok, ROLLBACK when it answers Err
    /// or a stop leaves it. Inside a handler, whose statements on this
    /// handle are one transaction already (`in_scope`), or inside another
    /// `transact`, a savepoint on that one: released when `f` answers Ok,
    /// rolled back to when it answers Err, the writes around it untouched.
    ///
    /// The `DbTx` that `f` is handed is this handle: a statement through it
    /// is what it is anywhere else, routed to the transaction.
    pub fn transact(&self, f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String> {
        self.transact_calling(&mut || f(self))
    }

    /// `transact` around a function the interpreter calls back, whose
    /// statements come through this handle itself (its `tx` is the handle):
    /// outside a handler, a scope of the transaction's own, so they are
    /// routed to one connection as a handler's are; inside one, a savepoint
    /// on its transaction. A backend with no such scope (a rehearsal, a
    /// replay) is told BEGIN and COMMIT; ClickHouse has no transactions.
    pub fn transact_calling(&self, f: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        if in_handler() {
            match self.in_scope(true, |tx| tx.exec("SAVEPOINT crow_transact", &[])) {
                None => return self.transact_plainly(f),
                Some(Err(e)) => return Err(e),
                Some(Ok(_)) => {}
            }
            let outcome = f();
            return self.end_savepoint(outcome);
        }
        match self.inner.begin_scope() {
            Some(Ok(tx)) => {
                SCOPE.with(|s| *s.borrow_mut() = Some(vec![(self.inner.clone(), tx)]));
                let left = OwnScope;
                let outcome = f();
                std::mem::forget(left);
                let finished = scope_finish(outcome.is_ok());
                outcome.and(finished)
            }
            Some(Err(e)) => Err(e),
            None => self.transact_plainly(f),
        }
    }

    /// BEGIN, `f`, then COMMIT or ROLLBACK on the handle itself.
    fn transact_plainly(&self, f: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String> {
        if self.inner.backend_name() == "clickhouse" {
            return Err("ClickHouse does not support transactions (it is an OLAP engine)".to_string());
        }
        self.inner.exec("BEGIN", &[])?;
        match f() {
            Ok(()) => self.inner.exec("COMMIT", &[]).map(|_| ()),
            Err(e) => {
                let _ = self.inner.exec("ROLLBACK", &[]);
                Err(e)
            }
        }
    }

    /// The savepoint released, or rolled back to, as the outcome says. One
    /// rolled back to is still there, and is released after it: the savepoint
    /// around it has the same name, and had not been reached. One that
    /// cannot be released (Postgres, when a statement in it failed and the
    /// function went on) is rolled back to as well, and says why.
    fn end_savepoint(&self, outcome: Result<(), String>) -> Result<(), String> {
        let run = |sql: &str| self.in_scope(true, |tx| tx.exec(sql, &[])).unwrap_or(Ok(0)).map(|_| ());
        let ended = outcome.and_then(|()| run("RELEASE SAVEPOINT crow_transact"));
        if ended.is_err() {
            let _ = run("ROLLBACK TO SAVEPOINT crow_transact").and_then(|()| run("RELEASE SAVEPOINT crow_transact"));
        }
        ended
    }

    /// Whether this handle's database is that one.
    fn is(&self, db: &Arc<dyn CrowDb>) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(&self.inner), Arc::as_ptr(db))
    }

    pub fn migrate(&self, dir: &str) -> Result<i64, String> {
        self.inner.migrate(dir)
    }

    /// Run `f` under the database's schema lock (CrowDb::schema_lock).
    pub(crate) fn schema_lock(&self, f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String> {
        self.inner.schema_lock(f)
    }

    pub fn backend_name(&self) -> &str {
        self.inner.backend_name()
    }
}

/// What a `transact`'s function is handed: the handle itself, whose
/// statements are the transaction's while it runs.
impl DbTx for DbHandle {
    fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String> {
        DbHandle::query(self, sql, params)
    }
    fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String> {
        DbHandle::exec(self, sql, params)
    }
    fn insert(&self, table: &str, frame: &CrowFrame) -> Result<i64, String> {
        DbHandle::insert(self, table, frame)
    }
    fn describe(&self, sql: &str) -> Result<Vec<(String, String)>, String> {
        DbHandle::describe(self, sql)
    }
    fn transact(&self, f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String> {
        DbHandle::transact(self, f)
    }
}

/// A connection shows its backend (`<db:sqlite>`), as the interpreter
/// shows one, through the one display `log` and `str` use (compiled, `log`
/// of a connection did not build).
impl crow_runtime::display::CrowDisplay for DbHandle {
    fn crow_repr(&self) -> String {
        self.to_string()
    }
}

impl std::fmt::Display for DbHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "<db:{}>", self.backend_name())
    }
}

impl std::fmt::Debug for DbHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DbHandle({})", self.inner.backend_name())
    }
}

/// Connect to a database using a URL scheme to dispatch to the correct backend.
///
/// - `sqlite://path` → SQLite
/// - `postgres://user:pass@host/db` → PostgreSQL
/// - `clickhouse://user:pass@host:port/db` → ClickHouse (native TCP)
pub fn connect(url: &str, pool_size: Option<usize>) -> Result<DbHandle, String> {
    // a replay of recordings (`crow test --fixtures`) connects to nothing:
    // its reads are what was kept
    if let Some(crow_dir) = fixtures::replaying_for(url) {
        return Ok(DbHandle::new(fixtures::Replay::open(url, &crow_dir)));
    }
    // One handle per server and process, and per sqlite file: parts that
    // each connect to the same Postgres or ClickHouse share its pool, so
    // the program's queries to one server are bounded by one pool, not one
    // per declaration; parts that each connect to one sqlite file share
    // its connection, so a handler writing through both writes in one
    // transaction (two connections to one file locked each other out:
    // finch's roll-over ends a session and starts one in a click).
    // `:memory:` is a new database each time by design.
    static SHARED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(String, Option<usize>), DbHandle>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    // (and each thread keeps the handles it has asked for: a route that
    // connects on every request had taken the one lock every handler's
    // thread waits on, twice a request)
    if let Some(h) = asked_before(url, pool_size) {
        return Ok(h);
    }
    // (a file has one connection, whatever pool is asked for)
    let (key, pool_size) = match url.strip_prefix("sqlite://") {
        Some(path) if path.is_empty() || path.contains(":memory:") => (None, None),
        Some(path) => (Some(format!("sqlite://{}", std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string()))), None),
        None => (Some(url.to_string()), pool_size),
    };
    if let Some(k) = &key {
        let found = SHARED.lock().unwrap_or_else(|p| p.into_inner()).get(&(k.clone(), pool_size)).cloned();
        if let Some(h) = found {
            remember_asked(url, pool_size, &h);
            return Ok(h);
        }
    }
    let mut handle = open_handle(url, pool_size)?;
    if let Some(k) = key {
        // (two threads that ask at once each open one: the first kept is
        // both's)
        handle = SHARED.lock().unwrap_or_else(|p| p.into_inner()).entry((k, pool_size)).or_insert(handle).clone();
    }
    remember_asked(url, pool_size, &handle);
    Ok(handle)
}

thread_local! {
    /// The handles this thread has asked `connect` for (a few at most):
    /// every handle to a server lives as long as the program does.
    static ASKED: std::cell::RefCell<Vec<(String, Option<usize>, DbHandle)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The handle this thread asked for before by this URL and pool size; a
/// sqlite file's is never kept here (its path is resolved each time).
fn asked_before(url: &str, pool_size: Option<usize>) -> Option<DbHandle> {
    if url.starts_with("sqlite://") {
        return None;
    }
    ASKED.with(|a| a.borrow().iter().find(|(u, p, _)| u == url && *p == pool_size).map(|(_, _, h)| h.clone()))
}

/// A handle this thread asked for, kept for its next ask (a few at most).
fn remember_asked(url: &str, pool_size: Option<usize>, handle: &DbHandle) {
    if url.starts_with("sqlite://") {
        return;
    }
    ASKED.with(|a| {
        let mut a = a.borrow_mut();
        if a.len() < 8 && !a.iter().any(|(u, p, _)| u == url && *p == pool_size) {
            a.push((url.to_string(), pool_size, handle.clone()));
        }
    });
}

fn open_handle(url: &str, pool_size: Option<usize>) -> Result<DbHandle, String> {
    if url.starts_with("sqlite://") {
        #[cfg(feature = "sqlite")]
        {
            let path = &url["sqlite://".len()..];
            let db = sqlite::CrowSqliteDb::open(path)?;
            let _ = pool_size; // SQLite ignores pool_size (single connection)
            Ok(DbHandle::new(db))
        }
        #[cfg(not(feature = "sqlite"))]
        {
            Err("SQLite support not enabled — compile with feature 'sqlite'".into())
        }
    } else if url.starts_with("postgres://") || url.starts_with("postgresql://") || url.starts_with("clickhouse://") {
        // the drivers written in Crow (docs/db-in-crow-design.md)
        Ok(DbHandle::new(driven::Driven::open(url, pool_size)?))
    } else {
        Err(format!("unknown database URL scheme: {}", shown_url(url)))
    }
}


#[cfg(test)]
mod statement_tests {
    use super::*;
    use serde_json::json;

    /// A list takes the place of the `?` it was given for, past a `?` or an
    /// apostrophe that is the text of a comment, a string or a quoted name
    #[test]
    fn a_list_takes_the_place_of_its_question_mark() {
        let (sql, params) = expand_array_params(Dialect::Sqlite, "SELECT \"it's?\" -- isn't it?\nFROM t WHERE a = '?' AND b IN ? AND c = ? AND d IN ?", &[json!([1, 2]), json!("x"), json!([])]);
        assert_eq!(sql, "SELECT \"it's?\" -- isn't it?\nFROM t WHERE a = '?' AND b IN (?, ?) AND c = ? AND d IN ()");
        assert_eq!(params, vec![json!(1), json!(2), json!("x")]);
        let (sql, params) = expand_array_params(Dialect::Clickhouse, "SELECT 'it\\'s', a IN ?", &[json!(["a", "b"])]);
        assert_eq!((sql.as_str(), params.len()), ("SELECT 'it\\'s', a IN (?, ?)", 2));
        // one more than the statement has places for is the database's to refuse
        assert_eq!(expand_array_params(Dialect::Sqlite, "SELECT 1", &[json!([1])]).1, vec![json!([1])]);
    }

    /// `NOT IN` an empty list leaves nothing out, and `IN` one finds
    /// nothing, under a `NOT` too: each had been NULL, which is no row
    #[test]
    fn an_empty_list_matches_nothing() {
        let asked = |dialect: Dialect, sql: &str| expand_array_params(dialect, sql, &[json!([])]).0;
        assert_eq!(asked(Dialect::Postgres, "SELECT a FROM t WHERE a not in ? AND b"), "SELECT a FROM t WHERE a not in (NULL) IS NOT FALSE AND b");
        assert_eq!(asked(Dialect::Postgres, "SELECT a FROM t WHERE NOT a IN /* these */ ?"), "SELECT a FROM t WHERE NOT a IN /* these */ (NULL) IS TRUE");
        assert_eq!(asked(Dialect::Postgres, "SELECT a FROM t WHERE a = any ?"), "SELECT a FROM t WHERE a = any (NULL)");
        assert_eq!(asked(Dialect::Clickhouse, "SELECT a FROM t WHERE a NOT IN ?"), "SELECT a FROM t WHERE a NOT IN (NULL)");
        #[cfg(feature = "sqlite")]
        {
            let h = connect("sqlite://:memory:", None).unwrap();
            h.exec("CREATE TABLE t (a INTEGER)", &[]).unwrap();
            h.exec("INSERT INTO t VALUES (1), (2)", &[]).unwrap();
            let found = |which: &str| h.query(&format!("SELECT a FROM t WHERE {}", which), &[json!([])]).unwrap().nrows();
            assert_eq!((found("a NOT IN ?"), found("NOT a IN ?"), found("a IN ?"), found("NOT (a NOT IN ?)")), (2, 2, 0, 0));
        }
    }

    /// What opens a handler's transaction: every statement that writes,
    /// where its word comes after a comment or a `WITH` too, and a read that
    /// locks its rows, whose lock had been let go as it answered
    #[test]
    fn a_statement_that_writes_or_locks_is_told() {
        for sql in [
            "INSERT INTO t VALUES (1)",
            "  -- the first\n insert into t values (1)",
            "/* one */ UPDATE t SET a = 1",
            "WITH s AS (SELECT 1 AS a) INSERT INTO t SELECT a FROM s",
            "WITH gone AS (DELETE FROM t RETURNING a) SELECT a FROM gone",
            "WITH s AS (SELECT 1) UPDATE t SET a = 1",
            "TRUNCATE t",
            "SELECT a FROM t WHERE a = ? FOR UPDATE",
            "SELECT a FROM t FOR NO KEY UPDATE SKIP LOCKED",
            "SELECT a FROM t FOR KEY SHARE",
            "SELECT a INTO copied FROM t",
            "CALL settle(4)",
            "DO $$ BEGIN PERFORM settle(5); END $$",
            "EXECUTE add_one(1)",
            "COPY t FROM '/tmp/t.csv'",
            "REFRESH MATERIALIZED VIEW daily",
            "GRANT SELECT ON t TO app",
            "EXPLAIN ANALYZE INSERT INTO t VALUES (6)",
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) WITH x AS (SELECT 1) DELETE FROM t",
        ] {
            assert!(writes(Dialect::Postgres, sql), "{}", sql);
            assert!(!only_reads(Dialect::Postgres, sql), "{}", sql);
        }
        for sql in ["SELECT 'delete' AS word FROM t -- update", "WITH s AS (SELECT 1) SELECT * FROM s", "SELECT \"update\", share FROM t", "EXPLAIN SELECT 1", "EXPLAIN UPDATE t SET a = 1"] {
            assert!(!writes(Dialect::Postgres, sql), "{}", sql);
            assert!(only_reads(Dialect::Postgres, sql), "{}", sql);
        }
        // read or not, one whose text does not say that it only reads is not
        // sent a second time: a setting, several at once, a stream of rows
        for sql in ["PRAGMA table_info(t)", "", "SET search_path = ten", "SELECT 1; SELECT 2", "SELECT 1; DELETE FROM t", "BEGIN", "COMMIT", "LISTEN orders", "EXPLAIN ANALYZE SELECT settle(1)", "VACUUM"] {
            assert!(!only_reads(Dialect::Postgres, sql), "{}", sql);
        }
        for sql in ["SHOW TABLES", "DESCRIBE TABLE t", "EXISTS TABLE t", "VALUES (1), (2)", "SELECT 1;\n-- the end\n"] {
            assert!(only_reads(Dialect::Clickhouse, sql), "{}", sql);
        }
    }

    /// A URL in a message is without its password and its options
    #[test]
    fn a_urls_password_is_never_shown() {
        for (url, shown) in [
            ("postgres://ada:secret@db.example/app", "postgres://ada@db.example/app"),
            ("postgres://ada:se@cr:et@db.example/app", "postgres://ada@db.example/app"),
            ("postgres://db.example/app?user=ada&password=secret", "postgres://db.example/app"),
            ("mysql://ada:secret@h/d", "mysql://ada@h/d"),
            ("ada:secret@h/d", "ada@h/d"),
            ("postgres://h/d", "postgres://h/d"),
            ("sqlite://data@2.db", "sqlite://data@2.db"),
        ] {
            assert_eq!(shown_url(url), shown);
        }
        for url in ["mysql://ada:secret@h/d", "postgres://ada:secret@h:port/d", "postgres://ada:secret@/d", "ada:secret@h/d"] {
            let said = connect(url, None).unwrap_err();
            assert!(!said.contains("secret"), "{}", said);
        }
    }

    /// `insert` takes a table's name, not a piece of a statement
    #[test]
    fn a_table_is_named_or_refused() {
        for name in ["t", "main.t", "\"my table\"", "\"a\"\"b\".t", "público"] {
            assert_eq!(table_named(Dialect::Sqlite, name), Ok(name));
        }
        assert!(table_named(Dialect::Sqlite, "[my table]").is_ok() && table_named(Dialect::Clickhouse, "`my table`").is_ok());
        for name in ["", "t (a) VALUES (1); DROP TABLE t; --", "my-table", "t t", "t.", ".t", "\"t", "\"t\"\"", "'t'", "t--"] {
            let said = table_named(Dialect::Postgres, name).unwrap_err();
            assert!(said.starts_with(&format!("'{}' is not the name of a table", name)), "{}", said);
        }
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod shared_handle_tests {
    use super::*;
    use crow_runtime::frame::Column;
    use serde_json::json;

    /// A handle on a file of its own, removed as the test ends.
    struct Scratch(std::path::PathBuf, DbHandle);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("crow_db_{}_{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let h = connect(&format!("sqlite://{}", dir.join("one.db").display()), None).unwrap();
            h.exec("CREATE TABLE t (x INTEGER UNIQUE)", &[]).unwrap();
            Scratch(dir, h)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The table's numbers, in order.
    fn held(h: &DbHandle) -> Vec<i64> {
        match h.query("SELECT x FROM t ORDER BY x", &[]).unwrap().data[0].as_ref() {
            Column::Int(v) => v.clone(),
            _ => vec![],
        }
    }

    fn numbers(name: &str, v: Vec<i64>) -> CrowFrame {
        let n = v.len();
        CrowFrame::new(vec![name.to_string()], vec![Column::Int(v)], vec![vec![true; n]])
    }

    /// Two parts that connect to one sqlite file share its connection, so a
    /// handler writing through both writes in one transaction: two
    /// connections to the file locked each other out ("database is locked",
    /// finch's roll-over ending a session and starting one in a click)
    #[test]
    fn two_connections_to_one_sqlite_file_are_one() {
        let dir = std::env::temp_dir().join(format!("crow_db_shared_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = format!("sqlite://{}", dir.join("one.db").display());
        let a = super::connect(&url, None).unwrap();
        let b = super::connect(&url, None).unwrap();
        a.exec("CREATE TABLE t (x INTEGER)", &[]).unwrap();
        crow_runtime::txn::begin();
        a.exec("INSERT INTO t VALUES (1)", &[]).unwrap();
        b.exec("INSERT INTO t VALUES (2)", &[]).unwrap();
        crow_runtime::txn::finish(true).unwrap();
        let rows = a.query("SELECT count(*) AS n FROM t", &[]).unwrap();
        assert_eq!(rows.data[0].len(), 1);
        assert!(format!("{:?}", rows.data[0]).contains('2'), "{:?}", rows.data[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whatever pool each asks for, a file has one connection: a second had
    /// locked the first out
    #[test]
    fn a_file_has_one_connection_whatever_pool_is_asked_for() {
        let one = Scratch::new("pools");
        let url = format!("sqlite://{}", one.0.join("one.db").display());
        assert!(connect(&url, Some(4)).unwrap().is(&one.1.inner));
        let asked: Vec<DbHandle> = std::thread::scope(|s| {
            let url = format!("sqlite://{}", one.0.join("two.db").display());
            let threads: Vec<_> = (0..8).map(|_| { let url = url.clone(); s.spawn(move || connect(&url, None).unwrap()) }).collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(asked.iter().all(|h| h.is(&asked[0].inner)));
    }

    /// A handler that stops leaves nothing of what it wrote, however it was
    /// written: a `WITH … INSERT` had run outside its transaction
    #[test]
    fn a_write_that_begins_with_with_is_the_handlers() {
        let one = Scratch::new("with");
        crow_runtime::txn::begin();
        one.1.query("WITH s AS (SELECT 7 AS x) INSERT INTO t SELECT x FROM s", &[]).unwrap();
        assert_eq!(held(&one.1), vec![7]);
        crow_runtime::txn::finish(false).unwrap();
        assert_eq!(held(&one.1), Vec::<i64>::new());
    }

    /// A frame's rows land whole or not at all, inside a handler too, whose
    /// other writes stay; a column's name is a name, whatever it holds
    #[test]
    fn a_refused_insert_leaves_none_of_its_rows() {
        let one = Scratch::new("insert");
        crow_runtime::txn::begin();
        one.1.exec("INSERT INTO t VALUES (1)", &[]).unwrap();
        assert!(one.1.insert("t", &numbers("x", vec![2, 3, 2])).unwrap_err().contains("UNIQUE"));
        assert_eq!(one.1.insert("t", &numbers("x", vec![4, 5])).unwrap(), 2);
        crow_runtime::txn::finish(true).unwrap();
        assert_eq!(held(&one.1), vec![1, 4, 5]);
        assert!(one.1.insert("t", &numbers("x", vec![6, 1])).is_err());
        assert_eq!(held(&one.1), vec![1, 4, 5]);
        let said = one.1.insert("t", &numbers("x) VALUES (9); --", vec![6])).unwrap_err();
        assert!(said.contains("no column named x) VALUES (9); --"), "{}", said);
        one.1.exec("CREATE TABLE \"order\" (\"group\" INTEGER, \"a\"\"b\" TEXT)", &[]).unwrap();
        assert_eq!(one.1.insert("\"order\"", &numbers("group", vec![6])).unwrap(), 1);
        assert_eq!(one.1.insert("\"order\"", &numbers("a\"b", vec![6])).unwrap(), 1);
        assert!(one.1.insert("t; DROP TABLE t", &numbers("x", vec![6])).unwrap_err().contains("is not the name of a table"));
        assert_eq!(held(&one.1), vec![1, 4, 5]);
    }

    /// A transaction's function has every verb of the database, its lists
    /// too, and a transaction inside it that fails undoes its own writes
    /// alone; one that fails around another that failed undoes them all
    #[test]
    fn a_transaction_holds_transactions() {
        let one = Scratch::new("nested");
        let write = |tx: &dyn DbTx, n: i64| tx.exec("INSERT INTO t VALUES (?)", &[json!(n)]).map(|_| ());
        let fails = |tx: &dyn DbTx| write(tx, 2).and(Err("no".to_string()));
        for handler in [false, true] {
            let _ = one.1.exec("DELETE FROM t", &[]);
            if handler {
                crow_runtime::txn::begin();
                one.1.exec("INSERT INTO t VALUES (0)", &[]).unwrap();
            }
            let kept = if handler { vec![0] } else { vec![] };
            let outer = one.1.transact(&|tx| {
                write(tx, 1)?;
                assert_eq!(tx.transact(&fails), Err("no".to_string()));
                write(tx, 3)?;
                Err("the outer one too".to_string())
            });
            assert_eq!(outer, Err("the outer one too".to_string()));
            assert_eq!(held(&one.1), kept, "handler: {}", handler);
            one.1
                .transact(&|tx| {
                    write(tx, 1)?;
                    assert!(tx.transact(&fails).is_err());
                    tx.transact(&|tx| tx.insert("t", &numbers("x", vec![3, 4])).map(|_| ()))?;
                    let some = tx.query("SELECT x FROM t WHERE x IN ? ORDER BY x", &[json!([1, 2, 4])])?;
                    assert_eq!(some.nrows(), 2);
                    Ok(())
                })
                .unwrap();
            assert_eq!(held(&one.1), [kept, vec![1, 3, 4]].concat(), "handler: {}", handler);
            if handler {
                crow_runtime::txn::finish(true).unwrap();
            }
        }
    }

    /// A stop unwinds out of a transaction's function: nothing it wrote is
    /// kept, and the handle goes on, on this thread and every other, for a
    /// file and in memory (its lock had been left poisoned, and the
    /// transaction open)
    #[test]
    fn a_stop_in_a_transaction_leaves_the_handle_as_it_was() {
        let one = Scratch::new("stops");
        let memory = connect("sqlite://:memory:", None).unwrap();
        memory.exec("CREATE TABLE t (x INTEGER UNIQUE)", &[]).unwrap();
        for h in [&one.1, &memory] {
            let left = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                h.transact(&|tx| {
                    tx.exec("INSERT INTO t VALUES (1)", &[])?;
                    std::panic::resume_unwind(Box::new("a stop"))
                })
            }));
            assert!(left.is_err());
            assert_eq!(held(h), Vec::<i64>::new());
            h.exec("INSERT INTO t VALUES (2)", &[]).unwrap();
            assert_eq!(std::thread::scope(|s| s.spawn(|| held(h)).join().unwrap()), vec![2]);
        }
    }

    /// Two databases in memory, the second opened as the first was let go,
    /// are two inside one transaction: known by its address alone, the second
    /// had been written through the first one's
    #[test]
    fn a_database_let_go_in_a_transaction_is_not_the_next_one() {
        crow_runtime::txn::begin();
        for n in 0..8 {
            let h = connect("sqlite://:memory:", None).unwrap();
            h.exec("CREATE TABLE t (x INTEGER UNIQUE)", &[]).unwrap_or_else(|e| panic!("the {}th: {}", n, e));
            h.exec("INSERT INTO t VALUES (?)", &[json!(n)]).unwrap();
            assert_eq!(held(&h), vec![n]);
        }
        crow_runtime::txn::finish(true).unwrap();
    }

    /// A statement is described on the transaction's own connection, which
    /// alone sees the tables made in it
    #[test]
    fn a_statement_is_described_inside_its_transaction() {
        let one = Scratch::new("describes");
        one.1.transact(&|tx| {
            tx.exec("CREATE TABLE u (n INTEGER NOT NULL, px REAL)", &[])?;
            assert_eq!(tx.describe("SELECT n, px FROM u")?, vec![("n".to_string(), "int".to_string()), ("px".to_string(), "float?".to_string())]);
            assert!(tx.describe("SELECT missing FROM u").is_err());
            tx.exec("INSERT INTO u VALUES (1, 2.5)", &[]).map(|_| ())
        }).unwrap();
        assert_eq!(one.1.query("SELECT n FROM u", &[]).unwrap().nrows(), 1);
    }

    /// Two transactions on a database in memory, which is one connection,
    /// take turns: the second had been refused, inside the first
    #[test]
    fn two_transactions_in_memory_take_turns() {
        let h = connect("sqlite://:memory:", None).unwrap();
        h.exec("CREATE TABLE t (x INTEGER UNIQUE)", &[]).unwrap();
        std::thread::scope(|s| {
            for n in 0..4 {
                let h = &h;
                s.spawn(move || {
                    let r = h.transact(&|tx| {
                        tx.exec("INSERT INTO t VALUES (?)", &[json!(n)])?;
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        if n % 2 == 0 { Ok(()) } else { Err("odd".to_string()) }
                    });
                    assert_eq!(r.is_ok(), n % 2 == 0, "{:?}", r);
                });
            }
        });
        assert_eq!(held(&h), vec![0, 2]);
    }

    /// SQLite types each value: a DECIMAL column's 10 is an integer and its
    /// 10.5 a real, and the column is a float's; one with text in it is text
    #[test]
    fn a_columns_kind_is_one_all_its_values_fit() {
        let h = connect("sqlite://:memory:", None).unwrap();
        h.exec("CREATE TABLE p (price DECIMAL(10, 2), any)", &[]).unwrap();
        h.exec("INSERT INTO p VALUES (10, 1), (10.5, 2.5), (NULL, NULL), (11, 'x')", &[]).unwrap();
        let f = h.query("SELECT price, any FROM p ORDER BY rowid", &[]).unwrap();
        assert!(matches!(f.data[0].as_ref(), Column::Float(v) if v == &[10.0, 10.5, 0.0, 11.0]), "{:?}", f.data[0]);
        assert_eq!(f.validity[0].to_vec(), vec![true, true, false, true]);
        assert!(matches!(f.data[1].as_ref(), Column::Str(v) if v.to_vec() == ["1", "2.5", "", "x"]), "{:?}", f.data[1]);
    }
}
