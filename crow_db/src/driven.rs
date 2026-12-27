//! A driver written in Crow, as the handle calls it (docs/db-in-crow-design.md).
//!
//! `Driven` is the one `CrowDb` for the backends whose protocol is a
//! module written in Crow (`src/modules/clickhouse.co`, `postgres.co`).
//! It owns what is mechanism — the URL's parts, the pool of connections
//! the driver opened, the semaphore that bounds how many statements run
//! at once, a handler's transaction scope, the reconnect after a
//! connection the server dropped, the cancel after a stop — and calls the
//! driver for everything that is protocol, through a table of calls the
//! program registers: the compiled program's generated functions, or the
//! interpreter's child over the program's functions.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

use crow_runtime::frame::{Column, CrowFrame};
use crow_runtime::sys::CrowStream;

use crate::{shown_url, CrowDb, DbTx, ScopeTx, ScopeView};

/// Why a call failed: the server's or the driver's words, and whether the
/// connection it ran on is gone (the driver says so with an error of kind
/// `sys`): a lost connection is let go, another opened, the call tried
/// once more.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub reason: String,
    pub lost: bool,
}

impl Failure {
    pub fn new(reason: impl Into<String>, lost: bool) -> Self {
        Failure { reason: reason.into(), lost }
    }

    /// Whether a stop left the statement: its answer is still on its way.
    /// (A server may say "cancelled" too: `RAISE EXCEPTION 'cancelled …'`.)
    fn abandoned(&self) -> bool {
        self.reason.contains(crow_runtime::cancel::NOBODY_WAITS)
    }
}

/// What a statement says whose connection was lost before its answer: that
/// it failed is not known, where it writes.
fn lost_midway(reason: &str, reads: bool) -> String {
    let unknown = if reads { String::new() } else { format!(", and {}", crate::OUTCOME_UNKNOWN) };
    format!("the database does not answer: the connection was lost while the statement ran ({}){}", reason, unknown)
}

/// The state a driver notes that its server is ready in, once a transaction
/// failed on the connection: Postgres's letter (`E`) by its number. No note,
/// or `I`, is a connection in no transaction.
const IN_FAILED: &str = "69";

/// Whether a connection was in a transaction a program began by hand.
fn in_transaction(state: &str) -> bool {
    !matches!(state, "" | "73")
}

/// The driver's calls, each the row of the module written in Crow:
/// `parts` the URL's parts as JSON text, `params` the statement's
/// parameters as JSON text (every parameter kind travels so, in both
/// modes), `s` the connection the statement runs on.
pub trait Calls {
    fn open(&self, parts: &str) -> Result<CrowStream, Failure>;
    fn check(&self, parts: &str, s: &CrowStream) -> Result<(), Failure>;
    fn query(&self, parts: &str, s: &CrowStream, sql: &str, params: &str) -> Result<CrowFrame, Failure>;
    fn exec(&self, parts: &str, s: &CrowStream, sql: &str, params: &str) -> Result<i64, Failure>;
    fn insert(&self, parts: &str, s: &CrowStream, table: &str, frame: &CrowFrame) -> Result<i64, Failure>;
    fn describe(&self, parts: &str, s: &CrowStream, sql: &str) -> Result<CrowFrame, Failure>;
    fn cancel(&self, parts: &str, s: &CrowStream) -> Result<(), Failure>;
}

/// The calls a backend's driver answers, as a program registered them:
/// a compiled program's for every thread, an interpreter's for its own
/// thread (a child interpreter is no value another thread can hold), or
/// one made for this thread by the maker the interpreter registered.
enum Holder {
    Global(Arc<dyn Calls + Send + Sync>),
    Local(Rc<dyn Calls>),
}

impl Holder {
    fn with<T>(&self, f: impl FnOnce(&dyn Calls) -> T) -> T {
        match self {
            Holder::Global(c) => f(c.as_ref()),
            Holder::Local(c) => f(c.as_ref()),
        }
    }
}

type Maker = dyn Fn(&str) -> Option<Rc<dyn Calls>> + Send + Sync;

static GLOBAL: Mutex<Vec<(String, Arc<dyn Calls + Send + Sync>)>> = Mutex::new(Vec::new());
static MAKER: Mutex<Option<Arc<Maker>>> = Mutex::new(None);

thread_local! {
    static LOCAL: RefCell<Vec<(String, Rc<dyn Calls>)>> = const { RefCell::new(Vec::new()) };
}

/// A compiled program registers its driver for a backend at its start.
pub fn register(backend: &str, calls: Arc<dyn Calls + Send + Sync>) {
    let mut g = GLOBAL.lock().unwrap_or_else(|p| p.into_inner());
    g.retain(|(b, _)| b != backend);
    g.push((backend.to_string(), calls));
}

/// The interpreter registers its driver for this thread.
pub fn register_local(backend: &str, calls: Rc<dyn Calls>) {
    LOCAL.with(|l| {
        let mut l = l.borrow_mut();
        l.retain(|(b, _)| b != backend);
        l.push((backend.to_string(), calls));
    });
}

/// The interpreter registers how a thread without a driver makes one: a
/// child interpreter over the program it loaded.
pub fn register_maker(maker: Arc<Maker>) {
    *MAKER.lock().unwrap_or_else(|p| p.into_inner()) = Some(maker);
}

/// Whether a driver for the backend is registered or can be made here.
pub fn available(backend: &str) -> bool {
    calls_for(backend).is_ok()
}

fn calls_for(backend: &str) -> Result<Holder, String> {
    if let Some(c) = LOCAL.with(|l| l.borrow().iter().find(|(b, _)| b == backend).map(|(_, c)| c.clone())) {
        return Ok(Holder::Local(c));
    }
    if let Some(c) = GLOBAL.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(b, _)| b == backend).map(|(_, c)| c.clone()) {
        return Ok(Holder::Global(c));
    }
    let maker = MAKER.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if let Some(made) = maker.and_then(|m| m(backend)) {
        register_local(backend, made.clone());
        return Ok(Holder::Local(made));
    }
    Err(format!("no {} driver is registered in this process (a program that imports db carries it)", backend))
}

/// A part of a URL as it is meant: `%40` is the `@` a password holds, which
/// written as it is would end the user. A `%` that begins no such byte is
/// itself.
fn unescaped(part: &str) -> String {
    let b = part.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let byte = part.get(i + 1..i + 3).filter(|h| b[i] == b'%' && h.bytes().all(|c| c.is_ascii_hexdigit())).and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(byte.unwrap_or(b[i]));
        i += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| part.to_string())
}

/// A URL's parts: `scheme://[user[:pass]@]host[:port][/database]`, a
/// character of a user, a password or a database that would end it written
/// as `%` and its byte (`p%40ss`), an IPv6 address in brackets.
#[derive(Debug, Clone, PartialEq)]
pub struct Url {
    pub backend: &'static str,
    pub user: String,
    pub pass: String,
    pub host: String,
    pub port: u16,
    pub database: String,
}

impl Url {
    pub fn parse(url: &str) -> Result<Url, String> {
        let (backend, rest, default_port, default_db) = if let Some(r) = url.strip_prefix("clickhouse://") {
            ("clickhouse", r, 8123u16, "default")
        } else if let Some(r) = url.strip_prefix("postgres://").or_else(|| url.strip_prefix("postgresql://")) {
            ("postgres", r, 5432u16, "postgres")
        } else {
            return Err(format!("unknown database URL scheme: {}", shown_url(url)));
        };
        let (userinfo, hostpath) = match rest.rfind('@') {
            Some(at) => (&rest[..at], &rest[at + 1..]),
            None => ("", rest),
        };
        let (user, pass) = match userinfo.split_once(':') {
            Some((u, p)) => (unescaped(u), unescaped(p)),
            None => (unescaped(userinfo), String::new()),
        };
        let address = hostpath.split('?').next().unwrap_or("");
        let (hostport, database) = address.split_once('/').unwrap_or((address, ""));
        // (an IPv6 address holds colons of its own, and stands in brackets)
        let (host, port) = match hostport.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((h, after)) => (h, after.strip_prefix(':')),
            None => hostport.split_once(':').map_or((hostport, None), |(h, p)| (h, Some(p))),
        };
        let port = match port {
            Some(p) => p.parse::<u16>().map_err(|_| format!("the port in {} is no number: {}", shown_url(url), p))?,
            None => default_port,
        };
        let host = host.to_string();
        // the native protocol's port, which the driver no longer speaks:
        // read as the HTTP interface's
        let port = if backend == "clickhouse" && port == 9000 {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| eprintln!("crow db: clickhouse://{}:9000 names the native protocol's port; the driver speaks the HTTP interface, on 8123", host));
            8123
        } else {
            port
        };
        let user = if user.is_empty() && backend == "clickhouse" { "default".to_string() } else { user };
        let database = if database.is_empty() { default_db.to_string() } else { unescaped(database) };
        if host.is_empty() {
            return Err(format!("invalid {} URL: {}", backend, shown_url(url)));
        }
        Ok(Url { backend, user, pass, host, port, database })
    }

    /// The parts as the driver takes them, with the seconds the server has
    /// to describe a statement.
    pub fn parts(&self) -> String {
        serde_json::json!({ "host": self.host, "port": self.port, "user": self.user, "pass": self.pass, "database": self.database, "tls": false, "describe": crate::describe::seconds_given() }).to_string()
    }

    pub fn shown(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// How many statements run at once: a slot taken per statement, given
/// back when it ends (ClickHouse runs one query on every core already, so
/// four at once contend rather than help; Postgres's pool is ten).
struct Slots {
    free: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    fn take(self: &Arc<Self>) -> Slot {
        let mut free = self.free.lock().unwrap_or_else(|p| p.into_inner());
        while *free == 0 {
            free = self.freed.wait(free).unwrap_or_else(|p| p.into_inner());
        }
        *free -= 1;
        Slot(self.clone())
    }
}

struct Slot(Arc<Slots>);

impl Drop for Slot {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        self.0.freed.notify_one();
    }
}

/// The idle connections of a handle, each opened by the driver.
type Idle = Arc<Mutex<Vec<CrowStream>>>;

/// The advisory lock reconciling a schema holds on Postgres: "crowSCHA".
const SCHEMA_LOCK: i64 = 0x6372_6f77_5343_4841;

/// A database whose driver is written in Crow.
pub struct Driven {
    url: Url,
    parts: String,
    idle: Idle,
    slots: Arc<Slots>,
}

impl Driven {
    /// The handle opened: the first connection now, so a wrong address
    /// fails here, and the driver's check of the server (ClickHouse: a
    /// ping, and the statements a dead run left running swept).
    pub fn open(url: &str, pool: Option<usize>) -> Result<Driven, String> {
        let url = Url::parse(url)?;
        let max = pool.filter(|n| *n > 0).unwrap_or(if url.backend == "clickhouse" { 4 } else { 10 });
        let parts = url.parts();
        let calls = calls_for(url.backend)?;
        let first = calls.with(|c| c.open(&parts).and_then(|s| c.check(&parts, &s).map(|_| s))).map_err(|f| f.reason)?;
        Ok(Driven {
            url,
            parts,
            idle: Arc::new(Mutex::new(vec![first])),
            slots: Arc::new(Slots { free: Mutex::new(max), freed: Condvar::new() }),
        })
    }

    fn take_stream(&self, calls: &Holder) -> Result<CrowStream, String> {
        loop {
            let idle = self.idle.lock().unwrap_or_else(|p| p.into_inner()).pop();
            match idle {
                // (the driver noted until when the server keeps the
                // connection: one the server is about to close, or has
                // closed, is let go here, not found closed under the next
                // statement, which cannot tell what the server did of it)
                Some(s) if expired(&s) => crow_runtime::sys::close(&s),
                Some(s) if !crow_runtime::sys::quiet(&s) => {
                    eprintln!("crow db: the {} connection to {} was lost (the server closed it); reconnecting", self.url.backend, self.url.shown());
                    crow_runtime::sys::close(&s);
                }
                Some(s) => return Ok(s),
                None => return self.open_stream(calls),
            }
        }
    }

    fn open_stream(&self, calls: &Holder) -> Result<CrowStream, String> {
        calls.with(|c| c.open(&self.parts)).map_err(|f| unanswered(self.url.backend, f.reason))
    }

    /// A connection back in the pool, that was in the state `before` as its
    /// statement began. One the statement itself left in a failed transaction
    /// (`BEGIN; …; COMMIT` sent as one, and refused half way) is let go: it
    /// had refused every statement after it.
    fn give_back(&self, s: CrowStream, before: &str) {
        if !in_transaction(before) && crow_runtime::sys::noted(&s, "state") == IN_FAILED {
            return crow_runtime::sys::close(&s);
        }
        self.idle.lock().unwrap_or_else(|p| p.into_inner()).push(s);
    }

    /// The pool's idle connections let go, one of the pool being lost: they
    /// are as old, and went as it did (a firewall that forgot them, a server
    /// that was replaced), each to be found so by a statement of its own.
    fn let_idle_go(&self) {
        let idle = std::mem::take(&mut *self.idle.lock().unwrap_or_else(|p| p.into_inner()));
        idle.iter().for_each(crow_runtime::sys::close);
    }

    /// Run a statement on a connection of the pool: an idle one, or one
    /// the driver opens. One whose connection is lost under it is made once
    /// more, on one opened for it, when it only reads: a write may have landed
    /// before the connection went, and is not made twice. A call a stop
    /// abandoned is cancelled on the server and its connection let go.
    fn with_stream<T>(&self, reads: bool, op: impl Fn(&dyn Calls, &CrowStream) -> Result<T, Failure>) -> Result<T, String> {
        // (a stop waits for this: the statement the server runs is stopped
        // there before the program is gone)
        let _flight = crow_runtime::cancel::in_flight_guard();
        let _slot = self.slots.take();
        let calls = calls_for(self.url.backend)?;
        let mut again = false;
        loop {
            let s = if again { self.open_stream(&calls)? } else { self.take_stream(&calls)? };
            let before = crow_runtime::sys::noted(&s, "state");
            match calls.with(|c| op(c, &s)) {
                Ok(v) => {
                    self.give_back(s, &before);
                    return Ok(v);
                }
                Err(f) if f.abandoned() => {
                    let _ = calls.with(|c| c.cancel(&self.parts, &s));
                    crow_runtime::sys::close(&s);
                    return Err("cancelled: nobody waits for this query any more".to_string());
                }
                Err(f) if f.lost => {
                    crow_runtime::sys::close(&s);
                    self.let_idle_go();
                    if again || !reads {
                        return Err(lost_midway(&f.reason, reads));
                    }
                    again = true;
                    eprintln!("crow db: the {} connection to {} was lost ({}); reconnecting", self.url.backend, self.url.shown(), f.reason);
                }
                Err(f) => {
                    self.give_back(s, &before);
                    return Err(f.reason);
                }
            }
        }
    }

    fn params_json(params: &[serde_json::Value]) -> String {
        serde_json::Value::Array(params.to_vec()).to_string()
    }
}

/// Whether an idle connection's note says the server's keep-alive has
/// run out (`until <epoch seconds>`, as the ClickHouse driver notes it).
fn expired(s: &CrowStream) -> bool {
    let note = crow_runtime::sys::noted(s, "until");
    let Ok(until) = note.trim().parse::<f64>() else { return false };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    now >= until
}

/// A connection the driver could not open after the first: the database
/// does not answer (it is down, restarting, or out of reach), and why —
/// what a program's error value and a stopped handler's log say of an
/// outage, in the words tests/lost_connection.rs reads.
fn unanswered(backend: &str, reason: String) -> String {
    let why = reason.strip_prefix(&format!("{} connection failed: ", backend)).map(str::to_string).unwrap_or(reason);
    format!("the database does not answer: {}", why)
}

/// A ClickHouse type name as the kinds the compiler knows (the catalog's
/// own names: `Nullable(…)` and `LowCardinality(…)` read through).
pub fn ch_kind(t: &str) -> &'static str {
    let mut t = t.trim();
    loop {
        let inner = t.strip_prefix("Nullable(").or_else(|| t.strip_prefix("LowCardinality("));
        match inner.and_then(|x| x.strip_suffix(')')) {
            Some(x) => t = x,
            None => break,
        }
    }
    if t.starts_with("Int") || t.starts_with("UInt") {
        "int"
    } else if t.starts_with("Float") || t.starts_with("Decimal") {
        "float"
    } else if t == "Bool" {
        "bool"
    } else if t.starts_with("Date") {
        "datetime"
    } else {
        "str"
    }
}

/// A frame of `name` and `type` columns as the pairs the compiler reads (the
/// column had been `kind`, which `f.kind` cannot reach: every value's
/// `.kind` is its status).
pub fn columns_of(frame: &CrowFrame) -> Result<Vec<(String, String)>, String> {
    let text = |name: &str| -> Option<Vec<String>> {
        frame.columns.iter().position(|c| c == name).and_then(|i| match frame.data[i].as_ref() {
            Column::Str(v) => Some(v.to_vec()),
            _ => None,
        })
    };
    match (text("name"), text("type")) {
        (Some(n), Some(k)) if n.len() == k.len() => Ok(n.into_iter().zip(k).collect()),
        _ => Err("describe: the driver answered no name and type columns".to_string()),
    }
}

/// The pairs the compiler reads as a frame of `name` and `type`, for
/// `describe[conn, sql]`.
pub fn describe_frame(cols: &[(String, String)]) -> CrowFrame {
    let n = cols.len();
    CrowFrame::new(
        vec!["name".to_string(), "type".to_string()],
        vec![Column::Str(cols.iter().map(|(a, _)| a.clone()).collect()), Column::Str(cols.iter().map(|(_, b)| b.clone()).collect())],
        vec![vec![true; n], vec![true; n]],
    )
}

impl CrowDb for Driven {
    fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String> {
        if crow_runtime::cancel::current_stopped() {
            return Err("cancelled: nobody waits for this query any more".to_string());
        }
        let p = Self::params_json(params);
        self.with_stream(crate::only_reads(self.dialect(), sql), |c, s| c.query(&self.parts, s, sql, &p))
    }

    fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String> {
        let p = Self::params_json(params);
        self.with_stream(false, |c, s| c.exec(&self.parts, s, sql, &p))
    }

    fn insert(&self, table: &str, frame: &CrowFrame) -> Result<i64, String> {
        if frame.nrows() == 0 {
            return Ok(0);
        }
        self.with_stream(false, |c, s| c.insert(&self.parts, s, table, frame))
    }

    fn transact(&self, f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String> {
        let Some(begun) = self.begin_scope() else { return Err("ClickHouse does not support transactions (it is an OLAP engine)".into()) };
        let tx = ScopeView(RefCell::new(begun?));
        let outcome = f(&tx);
        let ended = tx.0.into_inner().finish(outcome.is_ok());
        outcome.and(ended)
    }

    fn migrate(&self, dir: &str) -> Result<i64, String> {
        crate::migrate::run_migrations(self, dir)
    }

    fn backend_name(&self) -> &str {
        self.url.backend
    }

    fn describe(&self, sql: &str) -> Result<Vec<(String, String)>, String> {
        let frame = self.with_stream(true, |c, s| c.describe(&self.parts, s, sql))?;
        columns_of(&frame)
    }

    /// Postgres: one transaction holding an advisory lock, released as it
    /// ends. ClickHouse has neither lock nor transaction: as it is.
    fn schema_lock(&self, f: &dyn Fn(&dyn DbTx) -> Result<(), String>) -> Result<(), String> {
        if self.url.backend != "postgres" {
            return f(&crate::Unlocked(self));
        }
        self.transact(&|tx| {
            tx.exec(&format!("SELECT pg_advisory_xact_lock({})", SCHEMA_LOCK), &[])?;
            f(tx)
        })
    }

    /// Postgres: a handler's transaction on a connection of its own, held
    /// for the handler's length. ClickHouse: none.
    fn begin_scope(&self) -> Option<Result<Box<dyn ScopeTx>, String>> {
        if self.url.backend != "postgres" {
            return None;
        }
        Some((|| {
            // (a turn of the pool's before a connection is taken: BEGIN had
            // opened one past what the pool allows)
            let slot = self.slots.take();
            let calls = calls_for(self.url.backend)?;
            let mut again = false;
            loop {
                let s = if again { self.open_stream(&calls)? } else { self.take_stream(&calls)? };
                match calls.with(|c| c.exec(&self.parts, &s, "BEGIN", "[]")) {
                    Ok(_) => return Ok(Box::new(DrivenScope { backend: self.url.backend, parts: self.parts.clone(), idle: self.idle.clone(), stream: Some(s), spoiled: None, _slot: slot }) as Box<dyn ScopeTx>),
                    // (a transaction not begun has done nothing: another)
                    Err(f) if f.lost && !again => again = true,
                    Err(f) if f.lost => return Err(lost_midway(&f.reason, true)),
                    Err(f) => return Err(format!("postgres begin: {}", f.reason)),
                }
                crow_runtime::sys::close(&s);
                self.let_idle_go();
            }
        })())
    }
}

impl Driven {
    fn dialect(&self) -> crow_runtime::sql::Dialect {
        crow_runtime::sql::Dialect::of(self.url.backend)
    }
}

/// A handler's transaction: one connection, begun, held until the
/// handler ends, given back to the pool as it commits or rolls back. One a
/// statement was lost or abandoned on is not given back: what is left of
/// that statement's answer would be the next one's.
struct DrivenScope {
    backend: &'static str,
    parts: String,
    idle: Idle,
    stream: Option<CrowStream>,
    /// Why the connection is of no more use.
    spoiled: Option<String>,
    _slot: Slot,
}

impl DrivenScope {
    /// One of the transaction's statements, on its connection.
    fn with<T>(&mut self, op: impl FnOnce(&dyn Calls, &str, &CrowStream) -> Result<T, Failure>) -> Result<T, String> {
        let stream = self.stream.as_ref().ok_or("the transaction has ended")?;
        if let Some(why) = &self.spoiled {
            return Err(why.clone());
        }
        let calls = calls_for(self.backend)?;
        calls.with(|c| op(c, &self.parts, stream)).map_err(|f| {
            if f.abandoned() {
                let _ = calls.with(|c| c.cancel(&self.parts, stream));
            }
            if f.abandoned() || f.lost {
                self.spoiled = Some(format!("the transaction ended with its connection ({})", f.reason));
            }
            f.reason
        })
    }

    /// `with`, inside a savepoint: one that fails leaves the transaction one
    /// that goes on, as a refused statement does on SQLite.
    fn apart<T>(&mut self, savepoint: &str, op: impl FnOnce(&dyn Calls, &str, &CrowStream) -> Result<T, Failure>) -> Result<T, String> {
        self.exec(&format!("SAVEPOINT {}", savepoint), &[])?;
        let done = self.with(op);
        if done.is_err() {
            self.exec(&format!("ROLLBACK TO SAVEPOINT {}", savepoint), &[]).ok();
        }
        self.exec(&format!("RELEASE SAVEPOINT {}", savepoint), &[]).ok();
        done
    }
}

impl ScopeTx for DrivenScope {
    fn query(&mut self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String> {
        let p = Driven::params_json(params);
        self.with(|c, parts, s| c.query(parts, s, sql, &p))
    }

    fn exec(&mut self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String> {
        let p = Driven::params_json(params);
        self.with(|c, parts, s| c.exec(parts, s, sql, &p))
    }

    fn describe(&mut self, sql: &str) -> Result<Vec<(String, String)>, String> {
        columns_of(&self.apart("crow_describe", |c, parts, s| c.describe(parts, s, sql))?)
    }

    /// The driver's own bulk insert, a statement as any other: its failure
    /// writes none of the rows.
    fn insert(&mut self, table: &str, frame: &CrowFrame) -> Result<i64, String> {
        if frame.nrows() == 0 {
            return Ok(0);
        }
        self.apart("crow_insert", |c, parts, s| c.insert(parts, s, table, frame))
    }

    fn finish(mut self: Box<Self>, commit: bool) -> Result<(), String> {
        let end = if commit { "COMMIT" } else { "ROLLBACK" };
        // (the server rolled back a transaction whose connection went)
        if !commit && self.spoiled.is_some() {
            return Ok(());
        }
        let begun = self.spoiled.is_none();
        let ended = self.with(|c, parts, s| c.exec(parts, s, end, "[]"));
        if self.spoiled.is_none()
            && let Some(s) = self.stream.take()
        {
            self.idle.lock().unwrap_or_else(|p| p.into_inner()).push(s);
        }
        // (the server may have committed what it could not say it had)
        let asked = begun && self.spoiled.is_some();
        ended.map(|_| ()).map_err(|e| format!("postgres {}: {}", end.to_lowercase(), if asked { lost_midway(&e, !commit) } else { e }))
    }
}

/// A transaction let go without an end, or spoiled: its connection closed,
/// which rolls it back.
impl Drop for DrivenScope {
    fn drop(&mut self) {
        if let Some(s) = self.stream.take() {
            crow_runtime::sys::close(&s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_is_read_into_its_parts() {
        let u = Url::parse("clickhouse://user:pw@db.example.com:8443/finch").unwrap();
        assert_eq!((u.backend, u.user.as_str(), u.pass.as_str(), u.host.as_str(), u.port, u.database.as_str()), ("clickhouse", "user", "pw", "db.example.com", 8443, "finch"));
        let u = Url::parse("clickhouse://localhost/finch_trading").unwrap();
        assert_eq!((u.user.as_str(), u.port, u.database.as_str()), ("default", 8123, "finch_trading"));
        // the native port is read as the HTTP interface's
        assert_eq!(Url::parse("clickhouse://localhost:9000/finch_trading").unwrap().port, 8123);
        let u = Url::parse("postgresql://vijay@127.0.0.1:5433/postgres").unwrap();
        assert_eq!((u.backend, u.user.as_str(), u.port, u.database.as_str()), ("postgres", "vijay", 5433, "postgres"));
        assert_eq!(Url::parse("postgres://h").unwrap().database, "postgres");
        assert!(Url::parse("mysql://h/d").unwrap_err().starts_with("unknown database URL scheme"));
        // what a user, a password or a database holds of the URL's own
        // characters is written by its bytes; an IPv6 address in brackets
        let u = Url::parse("postgres://a%40b:p%40ss%2Fw%3Ard%25@h/my%20db?sslmode=disable").unwrap();
        assert_eq!((u.user.as_str(), u.pass.as_str(), u.host.as_str(), u.database.as_str()), ("a@b", "p@ss/w:rd%", "h", "my db"));
        assert_eq!(Url::parse("postgres://a:100%@h/d%zz").unwrap(), Url { backend: "postgres", user: "a".into(), pass: "100%".into(), host: "h".into(), port: 5432, database: "d%zz".into() });
        let u = Url::parse("postgres://a:b@[::1]:5433/d").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("::1", 5433));
        assert_eq!(Url::parse("clickhouse://[fe80::1]/d").unwrap().port, 8123);
        assert_eq!(Url::parse("postgres://ada:hunter2@h:port/d").unwrap_err(), "the port in postgres://ada@h:port/d is no number: port");
        assert!(Url::parse("clickhouse://:x/d").is_err());
        let parts: serde_json::Value = serde_json::from_str(&u.parts()).unwrap();
        assert_eq!(parts["host"], "::1");
        assert_eq!(parts["port"], 5433);
        assert_eq!(parts["tls"], false);
    }

    /// A driver that answers from Rust, for the handle's own logic: a
    /// connection the first call loses is let go and the call made again
    /// on a fresh one; a call a stop abandoned is cancelled; the server's
    /// own refusal keeps its connection
    struct Fake {
        opened: Mutex<usize>,
        lose_first: bool,
        cancelled: Mutex<usize>,
    }

    impl Calls for Fake {
        fn open(&self, _parts: &str) -> Result<CrowStream, Failure> {
            *self.opened.lock().unwrap() += 1;
            Ok(CrowStream::closed())
        }
        fn check(&self, _parts: &str, _s: &CrowStream) -> Result<(), Failure> {
            Ok(())
        }
        fn query(&self, _parts: &str, _s: &CrowStream, sql: &str, params: &str) -> Result<CrowFrame, Failure> {
            if sql == "SELECT lost" && self.lose_first && *self.opened.lock().unwrap() == 1 {
                return Err(Failure::new("broken pipe", true));
            }
            if sql == "refused" {
                return Err(Failure::new("Code: 60. no such table", false));
            }
            if sql == "slow" {
                return Err(Failure::new("cancelled: nobody waits for this query any more", false));
            }
            Ok(describe_frame(&[("sql".into(), sql.into()), ("params".into(), params.into())]))
        }
        fn exec(&self, _parts: &str, _s: &CrowStream, _sql: &str, _params: &str) -> Result<i64, Failure> {
            Ok(0)
        }
        fn insert(&self, _parts: &str, _s: &CrowStream, _table: &str, frame: &CrowFrame) -> Result<i64, Failure> {
            Ok(frame.nrows() as i64)
        }
        fn describe(&self, _parts: &str, _s: &CrowStream, _sql: &str) -> Result<CrowFrame, Failure> {
            Ok(describe_frame(&[("n".into(), "int".into()), ("x".into(), "float?".into())]))
        }
        fn cancel(&self, _parts: &str, _s: &CrowStream) -> Result<(), Failure> {
            *self.cancelled.lock().unwrap() += 1;
            Ok(())
        }
    }

    /// A server that keeps what it was sent, on which connection, and drops
    /// the connection at the statements it is told to.
    struct Line {
        opened: Mutex<usize>,
        sent: Mutex<Vec<String>>,
        drops: Mutex<Vec<&'static str>>,
    }

    impl Line {
        fn on(backend: &str, drops: &[&'static str]) -> Arc<Line> {
            let line = Arc::new(Line { opened: Mutex::new(0), sent: Mutex::new(Vec::new()), drops: Mutex::new(drops.to_vec()) });
            register(backend, line.clone());
            line
        }

        fn take(&self, s: &CrowStream, sql: &str) -> Result<(), Failure> {
            self.sent.lock().unwrap().push(format!("{}: {}", crow_runtime::sys::noted(s, "n"), sql));
            let mut drops = self.drops.lock().unwrap();
            match drops.iter().position(|d| *d == sql) {
                Some(at) => {
                    drops.remove(at);
                    Err(Failure::new("broken pipe", true))
                }
                None if sql == "SLOW" => Err(Failure::new("cancelled: nobody waits for this query any more", false)),
                // (a server's own words)
                None if sql == "REFUSED" => Err(Failure::new("cancelled by the night's maintenance", false)),
                None if sql == "BEGIN; HALF; COMMIT" => {
                    crow_runtime::sys::note(s, "state", IN_FAILED);
                    Err(Failure::new("no table half", false))
                }
                None => Ok(()),
            }
        }

        fn sent(&self) -> Vec<String> {
            std::mem::take(&mut *self.sent.lock().unwrap())
        }
    }

    impl Calls for Line {
        fn open(&self, _: &str) -> Result<CrowStream, Failure> {
            let mut n = self.opened.lock().unwrap();
            *n += 1;
            let s = CrowStream::closed();
            crow_runtime::sys::note(&s, "n", &n.to_string());
            Ok(s)
        }
        fn check(&self, _: &str, _: &CrowStream) -> Result<(), Failure> {
            Ok(())
        }
        fn query(&self, _: &str, s: &CrowStream, sql: &str, _: &str) -> Result<CrowFrame, Failure> {
            self.take(s, sql).map(|_| describe_frame(&[]))
        }
        fn exec(&self, _: &str, s: &CrowStream, sql: &str, _: &str) -> Result<i64, Failure> {
            self.take(s, sql).map(|_| 0)
        }
        fn insert(&self, _: &str, s: &CrowStream, table: &str, frame: &CrowFrame) -> Result<i64, Failure> {
            self.take(s, &format!("COPY {}", table)).map(|_| frame.nrows() as i64)
        }
        fn describe(&self, _: &str, s: &CrowStream, sql: &str) -> Result<CrowFrame, Failure> {
            self.take(s, &format!("(describe {})", sql)).map(|_| describe_frame(&[]))
        }
        fn cancel(&self, _: &str, s: &CrowStream) -> Result<(), Failure> {
            self.take(s, "(cancel)")
        }
    }

    /// The backends' drivers are the process's: the tests that register one
    /// take turns.
    fn turn() -> std::sync::MutexGuard<'static, ()> {
        static TURN: Mutex<()> = Mutex::new(());
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A read whose connection is lost is made again on another; a write is
    /// not, since it may have landed (it had been sent twice, and an order
    /// placed twice), and says its outcome is not known
    #[test]
    fn a_write_is_sent_once() {
        let _turn = turn();
        const ADD: &str = "WITH x AS (SELECT 1) INSERT INTO orders SELECT * FROM x";
        let line = Line::on("postgres", &["SELECT 1", ADD]);
        let db = Driven::open("postgres://h/d", None).unwrap();
        db.query("SELECT 1", &[]).unwrap();
        assert_eq!(line.sent(), ["1: SELECT 1", "2: SELECT 1"]);
        assert_eq!(db.query(ADD, &[]).unwrap_err(), "the database does not answer: the connection was lost while the statement ran (broken pipe), and whether it took effect is not known");
        assert_eq!(line.sent(), [format!("2: {}", ADD)]);
        db.query(ADD, &[]).unwrap();
        assert_eq!(line.sent(), [format!("3: {}", ADD)]);
    }

    /// The second try opens a connection: the pool's others went as the one
    /// that was lost, and the first of them had been the second try
    #[test]
    fn a_second_try_opens_a_connection() {
        let _turn = turn();
        let line = Line::on("postgres", &["SELECT 1", "BEGIN"]);
        let db = Driven::open("postgres://h/d", None).unwrap();
        let idle = |n: usize| (0..n).for_each(|_| db.idle.lock().unwrap().push(line.open("").unwrap()));
        idle(2);
        db.query("SELECT 1", &[]).unwrap();
        assert_eq!(line.sent(), ["3: SELECT 1", "4: SELECT 1"]);
        assert_eq!(db.idle.lock().unwrap().len(), 1, "the idle ones are let go");
        idle(2);
        db.transact(&|_| Ok(())).unwrap();
        assert_eq!(line.sent(), ["6: BEGIN", "7: BEGIN", "7: COMMIT"]);
    }

    /// A server's refusal is the statement's, whatever its first word: one
    /// that said "cancelled" was taken for a stop of the program's own. A
    /// connection a batch left in a failed transaction is not given back,
    /// where it refused every statement after.
    #[test]
    fn a_refusal_is_the_statements_and_a_broken_connection_is_let_go() {
        let _turn = turn();
        let line = Line::on("postgres", &[]);
        let db = Driven::open("postgres://h/d", Some(1)).unwrap();
        assert_eq!(db.query("REFUSED", &[]).unwrap_err(), "cancelled by the night's maintenance");
        assert_eq!(db.query("BEGIN; HALF; COMMIT", &[]).unwrap_err(), "no table half");
        db.query("SELECT 1", &[]).unwrap();
        assert_eq!(line.sent(), ["1: REFUSED", "1: BEGIN; HALF; COMMIT", "2: SELECT 1"]);
    }

    /// A statement is described on the transaction's own connection, inside
    /// a savepoint: with a pool of one it had waited for itself for good
    #[test]
    fn a_describe_in_a_transaction_is_one_of_its_statements() {
        let _turn = turn();
        let line = Line::on("postgres", &[]);
        let db = crate::DbHandle::new(Driven::open("postgres://h/d", Some(1)).unwrap());
        db.transact(&|tx| tx.exec("UPDATE a", &[]).and_then(|_| tx.describe("SELECT 1")).map(|_| ())).unwrap();
        assert_eq!(line.sent(), ["1: BEGIN", "1: UPDATE a", "1: SAVEPOINT crow_describe", "1: (describe SELECT 1)", "1: RELEASE SAVEPOINT crow_describe", "1: COMMIT"]);
    }

    /// A handler's commit whose answer was lost is told as one nobody knows
    /// the end of; it had been told as refused, and rolled back
    #[test]
    fn a_commit_that_was_not_answered_is_not_called_refused() {
        let _turn = turn();
        let line = Line::on("postgres", &["COMMIT"]);
        let db = crate::DbHandle::new(Driven::open("postgres://h/d", Some(1)).unwrap());
        crow_runtime::txn::begin();
        db.exec("UPDATE a", &[]).unwrap();
        let said = crow_runtime::txn::finish(true).unwrap_err();
        assert!(said.starts_with(crow_runtime::txn::COMMIT_UNANSWERED) && said.ends_with(crate::OUTCOME_UNKNOWN), "{}", said);
        assert_eq!(crow_runtime::txn::not_committed(&said), said);
        assert_eq!(crow_runtime::txn::not_committed("no such table: a"), "transaction rolled back: no such table: a");
        assert_eq!(line.sent(), ["1: BEGIN", "1: UPDATE a", "1: COMMIT"]);
    }

    /// A transaction not begun has done nothing, and is begun on another
    /// connection; one whose connection went is over: no statement of it is
    /// sent on another, its failure is the program's, and the connection is
    /// not pooled. A `COMMIT` that was not answered may have been done.
    #[test]
    fn a_transaction_keeps_to_its_connection() {
        let _turn = turn();
        let line = Line::on("postgres", &["BEGIN", "UPDATE b"]);
        let db = Driven::open("postgres://h/d", Some(1)).unwrap();
        db.transact(&|tx| tx.exec("UPDATE a", &[]).map(|_| ())).unwrap();
        assert_eq!(line.sent(), ["1: BEGIN", "2: BEGIN", "2: UPDATE a", "2: COMMIT"]);
        let said = db.transact(&|tx| {
            assert_eq!(tx.exec("UPDATE b", &[]).unwrap_err(), "broken pipe");
            tx.exec("UPDATE c", &[]).map(|_| ())
        });
        assert_eq!(said.unwrap_err(), "the transaction ended with its connection (broken pipe)");
        assert_eq!(line.sent(), ["2: BEGIN", "2: UPDATE b"]);
        // a statement a stop left is cancelled, and its connection let go:
        // the rest of its answer had been the next statement's
        assert!(db.transact(&|tx| tx.exec("SLOW", &[]).map(|_| ())).unwrap_err().starts_with("cancelled"));
        assert_eq!(line.sent(), ["3: BEGIN", "3: SLOW", "3: (cancel)"]);
        line.drops.lock().unwrap().push("COMMIT");
        let said = db.transact(&|tx| tx.exec("UPDATE d", &[]).map(|_| ())).unwrap_err();
        assert!(said.starts_with("postgres commit: the database does not answer") && said.ends_with("whether it took effect is not known"), "{}", said);
        assert_eq!(line.sent(), ["4: BEGIN", "4: UPDATE d", "4: COMMIT"]);
        // and the pool's one turn is given back by each of them
        db.query("SELECT 1", &[]).unwrap();
        assert_eq!(line.sent(), ["5: SELECT 1"]);
    }

    /// A stop inside a transaction rolls it back with its connection
    #[test]
    fn a_stop_in_a_transaction_leaves_it_undone() {
        let _turn = turn();
        let line = Line::on("postgres", &[]);
        let db = Driven::open("postgres://h/d", Some(1)).unwrap();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            db.transact(&|tx| {
                tx.exec("UPDATE a", &[]).unwrap();
                std::panic::resume_unwind(Box::new("a stop"))
            })
        }));
        assert!(stopped.is_err());
        assert_eq!(line.sent(), ["1: BEGIN", "1: UPDATE a"]);
        db.query("SELECT 1", &[]).unwrap();
        assert_eq!(line.sent(), ["2: SELECT 1"]);
    }

    /// A frame's rows go as the driver's bulk insert, inside a savepoint:
    /// a refused one undoes its own, and the transaction it is in goes on
    #[test]
    fn a_frames_rows_go_inside_a_savepoint() {
        let _turn = turn();
        let line = Line::on("postgres", &[]);
        let db = Driven::open("postgres://h/d", Some(1)).unwrap();
        let rows = CrowFrame::new(vec!["n".into()], vec![Column::Int(vec![1, 2])], vec![vec![true, true]]);
        db.transact(&|tx| tx.insert("t", &rows).map(|n| assert_eq!(n, 2))).unwrap();
        assert_eq!(line.sent(), ["1: BEGIN", "1: SAVEPOINT crow_insert", "1: COPY t", "1: RELEASE SAVEPOINT crow_insert", "1: COMMIT"]);
    }

    #[test]
    fn the_handle_reconnects_cancels_and_keeps_the_servers_words() {
        let _turn = turn();
        let fake = Arc::new(Fake { opened: Mutex::new(0), lose_first: true, cancelled: Mutex::new(0) });
        register("clickhouse", fake.clone());
        let db = Driven::open("clickhouse://localhost/d", None).unwrap();
        assert_eq!(*fake.opened.lock().unwrap(), 1);
        // the first connection is lost under the call: another opened, the
        // call, which only reads, made again
        let f = db.query("SELECT lost", &[serde_json::json!(1)]).unwrap();
        assert_eq!(columns_of(&f).unwrap()[1].1, "[1]");
        assert_eq!(*fake.opened.lock().unwrap(), 2);
        // the server's refusal is its words, and the connection stays
        assert_eq!(db.query("refused", &[]).unwrap_err(), "Code: 60. no such table");
        assert_eq!(*fake.opened.lock().unwrap(), 2);
        // a stop: cancelled on the server, the connection let go
        assert!(db.query("slow", &[]).unwrap_err().starts_with("cancelled"));
        assert_eq!(*fake.cancelled.lock().unwrap(), 1);
        assert_eq!(db.describe("x").unwrap(), vec![("n".to_string(), "int".to_string()), ("x".to_string(), "float?".to_string())]);
        assert!(db.transact(&|_| Ok(())).unwrap_err().contains("OLAP"));
        assert_eq!(db.backend_name(), "clickhouse");
    }
}
