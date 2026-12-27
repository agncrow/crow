//! `web.live` module — LiveView: server-rendered HTML with real-time updates.
//!
//! Two modes:
//! - **VNode mode**: separate render + handle functions, VNode tree diffing
//! - **Legacy mode**: single handler returning HTML string
//!
//! ```text
//! use web
//!
//! app = web.new[]
//!
//! fn render[state]
//!     count = state.count
//!     return div[h1['Count: {count}'], button[click = 'inc', '+'], button[click = 'dec', '-']]
//!
//! fn handle[state, event]
//!     if event eq 'inc'
//!         state.count = state.count + 1
//!     if event eq 'dec'
//!         state.count = state.count - 1
//!
//! live[app, '/', render, handle]
//! serve[app, 8080]
//! ```

use std::collections::HashMap;
use crate::view::tree::{self, Node};
use crate::view::{CrowVNode, Head};

pub mod drawn;
pub mod files;
pub mod signin;
pub mod test_control;
mod facts;
pub use facts::{facts_map, Facts, JsonFacts};
mod views;
pub use views::{key_of, key_within, mode as view_cache_mode, Mode as ViewCacheMode, Values, ViewCall, ViewRunning, ViewSpec, KEY_MAX as VIEW_KEY_MAX};

/// Internal action type for the WebSocket event loop.
enum LiveAction {
    /// A WebSocket message arrived from the client.
    Message(axum::extract::ws::Message),
    /// A polled source's time came — ask it.
    PollTick,
    /// A polled source answered: which, and what (nothing, when asking it
    /// failed in Rust).
    Polled(Option<(usize, Result<serde_json::Value, String>)>),
    /// A later[] background fn finished, or an upload is kept — land it.
    LaterDelta(LaterDone),
    /// The socket closed, or a tab asked whether it is there said nothing.
    Gone,
    /// Another socket brought this session's token: its tab is asked to
    /// answer, or, its own socket closed, the session is handed over.
    Asked,
    /// The serve[…, refresh = N] interval fired — re-render this session.
    RefreshTick,
    /// A minute passed: the page is open, and its kept session waits from now.
    KeepTick,
    /// A background recompute landed, or another session wrote a table
    /// this page reads — render again.
    Wake,
    /// The running handler ended: its working copy, to commit (none when it
    /// panicked).
    /// the handler's working copy, or what made it panic
    HandlerDone(Result<CrowLiveState, String>),
}

/// A data source that fetches from a URL — one-time or periodic.
#[derive(Debug, Clone)]
pub struct DataSource {
    /// URL to fetch from.
    pub url: String,
    /// State key to store the result under.
    pub key: String,
    /// If Some, poll every N seconds. If None, fetch once on mount.
    pub interval_secs: Option<u64>,
    /// The columns the program reads of it — each name, its kind and the
    /// read that decided it (the lowering's `Fact::held`) — held where the
    /// answer arrives.
    pub expected: Vec<(String, String, String)>,
}

/// What a derivation reads (derive-design.md §3.2), fixed at compile time
/// by the same analysis the interpreter uses.
pub struct DeriveSpec {
    pub name: &'static str,
    pub facts: &'static [&'static str],
    pub derives: &'static [&'static str],
    pub tables: &'static [&'static str],
    pub now: bool,
    pub external: bool,
    pub fresh: f64,
    /// reads no fact a handler writes and no per-session derivation: one
    /// value for the app, computed once and shared by every session
    pub shared: bool,
    /// the tables it reads only a slice of, each with the column its
    /// queries fix and the fact that fixes it: a write that says it touched
    /// no row of the slice leaves the derivation as it is
    /// (session-layer-design.md §3.5)
    pub keys: &'static [(&'static str, &'static str, &'static str)],
}

/// A derivation's cached value and the input versions it was computed from.
#[derive(Clone)]
pub struct DerivedSlot {
    value: std::sync::Arc<dyn std::any::Any + Send + Sync>,
    version: u64,
    facts_seen: Vec<(&'static str, u64)>,
    derives_seen: Vec<(&'static str, u64)>,
    tables_seen: Vec<(&'static str, u64)>,
    tick_seen: u64,
    computed_at: f64,
    /// when the computation that produced it started, in the app's count:
    /// a recompute that started earlier never replaces a later one
    stamp: u64,
    /// the session's count of the reader's actions when it was computed
    /// (`CrowLiveState::acted`); none for a shared value, which no one
    /// reader's action moves
    acted_seen: u64,
}

impl std::fmt::Debug for DerivedSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DerivedSlot(v{})", self.version)
    }
}

/// Where a derivation's inputs stand at a read.
struct Inputs {
    facts: Vec<(&'static str, u64)>,
    tables: Vec<(&'static str, u64)>,
    derives: Vec<(&'static str, u64)>,
    now: f64,
}

impl Inputs {
    /// What the inputs are, apart from the clock: a recompute started from
    /// other inputs is superseded.
    fn signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.facts.hash(&mut h);
        self.tables.hash(&mut h);
        self.derives.hash(&mut h);
        h.finish()
    }
}

/// What the cache holds for a derivation at a read.
enum Found<T> {
    Fresh(T),
    /// A value whose inputs have moved, with the reader's actions it had
    /// seen (`DerivedSlot::acted_seen`).
    Stale(T, u64),
    Missing,
}

/// How a read of a derivation behaves. A render goes ahead with what it
/// has while a slow value catches up; a handler, a scheduled function and
/// a background recompute compute what is stale before reading it.
const MODE_FRESH: u8 = 0;
const MODE_RENDER: u8 = 1;

/// What a session's last render read: the derivations and the tables
/// under them — whom a landed recompute or another session's write wakes.
#[derive(Default)]
struct ReadSet {
    derives: std::collections::HashSet<&'static str>,
    tables: std::collections::HashSet<&'static str>,
}

/// A live session as the rest of the app sees it: the signal that wakes
/// its loop, and what its page last read.
pub struct SessionHandle {
    id: u64,
    wake: tokio::sync::Notify,
    reads: std::sync::Mutex<ReadSet>,
    /// the sign-in this session's reader came from (empty: nobody)
    reader_sid: std::sync::Mutex<String>,
}

/// A session gone — its page closed, its wait for a socket over — stops
/// the recomputes it started: nobody will read them.
impl Drop for SessionHandle {
    fn drop(&mut self) {
        files::forget_uploads(self.id);
        let inflight = INFLIGHT.lock().unwrap_or_else(|p| p.into_inner());
        for ((holder, _), job) in inflight.iter() {
            if *holder == self.id {
                job.flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SessionHandle({})", self.id)
    }
}

/// Every live session, by id; a session gone is a dead weak reference,
/// swept as the registry is walked.
static SESSIONS: std::sync::LazyLock<std::sync::Mutex<HashMap<u64, std::sync::Weak<SessionHandle>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// A recompute in flight: the flag that stops it, and the inputs it was
/// started from.
struct InFlightJob {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    inputs: u64,
}

/// Recomputes in flight, by holder and derivation: the holder is the
/// session, or 0 for a derivation the app shares. One at a time each.
static INFLIGHT: std::sync::LazyLock<std::sync::Mutex<HashMap<(u64, &'static str), InFlightJob>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// The order computations start in, app-wide.
static STAMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Versions of facts and tables, unique app-wide: a version names one value,
/// so a working copy a handler threw away can never pass for a later one.
static VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_version() -> u64 {
    VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// An effect a handler asked for whose answer it does not use: performed
/// when the handler commits, in program order; dropped when it stops.
#[derive(Clone)]
enum Held {
    Notice(String),
    Later(String, fn(&mut CrowLiveState)),
    /// sign_in[record] (Some) or sign_out[] (None)
    Sign(Option<std::collections::BTreeMap<String, String>>),
    /// download[value, name]: the file's name and bytes
    Download(String, Vec<u8>),
    /// mail[mailer, to, subject, body]: the message, and how to send it
    Mail(SentMail, MailSender),
}

/// A message `mail[…]` sent: what a test reads back (`mails[a]`).
#[derive(Clone, Debug, PartialEq)]
pub struct SentMail {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// How a message is sent: the mailer's blocking send, with its message.
pub type MailSender = std::sync::Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Whether the program answers a test (`crow test --compiled`): then a
/// message is recorded, and nothing is sent.
fn under_test() -> bool {
    std::env::var("CROW_TEST_CONTROL").is_ok()
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Held::Notice(t) => write!(f, "notice {:?}", t),
            Held::Later(n, _) => write!(f, "later {}", n),
            Held::Sign(r) => write!(f, "sign {}", if r.is_some() { "in" } else { "out" }),
            Held::Download(n, b) => write!(f, "download {} ({} bytes)", n, b.len()),
            Held::Mail(m, _) => write!(f, "mail to {} ({:?})", m.to, m.subject),
        }
    }
}

/// The session's signed-in reader, and the sign-in it came from — kept with
/// its facts, so a kept session keeps them; no input binds either.
const READER: &str = "reader";
const READER_SID: &str = "__reader_sid";
/// The page each paged table shows, kept with the session's facts.
const PAGES: &str = "__pages";
/// The column each sorted table is sorted by, kept with the session's facts.
const SORTS: &str = "__sorts";

/// How long a handler may run before its page shows it working: a quick
/// one is answered by one render, a slow one by two.
const HANDLER_GRACE: std::time::Duration = std::time::Duration::from_millis(100);

/// How long the runtime's toast stays on a page that shows no notice itself.
const NOTICE_SECS: f64 = 4.0;

/// A table write lands for the app: every derivation over the table, in
/// every session, is stale, and every other session whose page read one is
/// woken to catch up.
fn publish_table(table: &str, version: u64, except: u64) {
    TABLE_VERSIONS.write().unwrap_or_else(|p| p.into_inner()).insert(table.to_string(), version);
    TABLE_MOVES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    wake_sessions(except, |reads| reads.tables.contains(table));
}

/// Wake every live session whose last render passes `reads`, except one.
fn wake_sessions(except: u64, reads: impl Fn(&ReadSet) -> bool) {
    let live: Vec<std::sync::Arc<SessionHandle>> = {
        let mut sessions = SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, w| w.strong_count() > 0);
        sessions.values().filter_map(|w| w.upgrade()).collect()
    };
    for h in live {
        if h.id != except && reads(&h.reads.lock().unwrap_or_else(|p| p.into_inner())) {
            h.wake.notify_one();
        }
    }
}

/// Wake every live session holding a sign-in, except one: it has ended.
fn wake_holders(sid: &str, except: u64) {
    let live: Vec<std::sync::Arc<SessionHandle>> = {
        let mut sessions = SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
        sessions.retain(|_, w| w.strong_count() > 0);
        sessions.values().filter_map(|w| w.upgrade()).collect()
    };
    for h in live {
        if h.id != except && *h.reader_sid.lock().unwrap_or_else(|p| p.into_inner()) == sid {
            h.wake.notify_one();
        }
    }
}

/// A new session from the app's initial state: its own facts, its own
/// derivation cache, and a handle the app can wake it through.
pub fn start_session(init: &CrowLiveState) -> CrowLiveState {
    let mut state = init.clone();
    state.session_id = next_session_id();
    let sid = state.get(READER_SID).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let handle = std::sync::Arc::new(SessionHandle {
        id: state.session_id,
        wake: tokio::sync::Notify::new(),
        reads: std::sync::Mutex::new(ReadSet::default()),
        reader_sid: std::sync::Mutex::new(sid),
    });
    register_session(state.session_id, &handle);
    state.handle = Some(handle);
    state
}

/// A session listed where the app can wake it. The ones that have ended
/// are dropped from the list as it grows — each time it doubles since the
/// last time — so the ended never outnumber the live by much: a page that
/// loads and is never opened ends a session, and an app that writes no
/// table had kept every one of them (a soak's memory grew a few KB a
/// second, each listed session's handle kept by the list).
fn register_session(id: u64, handle: &std::sync::Arc<SessionHandle>) {
    static PRUNED_AT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    use std::sync::atomic::Ordering::SeqCst;
    let mut sessions = SESSIONS.lock().unwrap_or_else(|p| p.into_inner());
    if sessions.len() >= (2 * PRUNED_AT.load(SeqCst)).max(64) {
        sessions.retain(|_, w| w.strong_count() > 0);
        PRUNED_AT.store(sessions.len(), SeqCst);
    }
    sessions.insert(id, std::sync::Arc::downgrade(handle));
}

/// Server-side component state.
#[derive(Debug)]
pub struct CrowLiveState {
    /// the session's facts, in the store the program provides (a compiled
    /// page program's struct; the runtime's JSON otherwise)
    facts: Box<dyn Facts>,
    /// one version per fact key, bumped by every set — what derivations
    /// compare their inputs against
    pub versions: HashMap<String, u64>,
    /// how many times the reader has changed this session's facts (a
    /// handler's commit, a bound input): a derivation computed before the
    /// last one is behind the reader, and a view waiting on it shows so
    pub acted: u64,
    /// the render this session is at, taken from the app-wide counter:
    /// what "as fresh as the loop" means
    pub tick: u64,
    /// the derivation cache of this session, shared with its background
    /// recomputes; derivations over sources, constants and the clock alone
    /// live in SHARED_DERIVED instead
    derived: std::sync::Arc<std::sync::RwLock<HashMap<String, DerivedSlot>>>,
    /// Registered data sources (fetch/poll).
    pub sources: Vec<DataSource>,
    /// Session-scoped channel delivering later[] state deltas to the live loop.
    pub later_tx: Option<tokio::sync::mpsc::UnboundedSender<LaterDone>>,
    /// Distinguishes sessions in the later[] in-flight registry.
    pub session_id: u64,
    /// MODE_RENDER while a render reads, MODE_FRESH otherwise
    mode: std::sync::atomic::AtomicU8,
    /// how the app wakes this session's loop (none outside a served page)
    handle: Option<std::sync::Arc<SessionHandle>>,
    /// a background recompute's way back to its session, which it does not
    /// keep alive: a session gone stops its recomputes
    waker: Option<std::sync::Weak<SessionHandle>>,
    /// the tables the current event wrote: a derivation over one is part of
    /// the event's answer and is recomputed before its render
    tables_written: std::sync::Mutex<std::collections::HashSet<String>>,
    /// one entry per view being rendered: whether it read a value still
    /// being recomputed, which marks its root `data-crow-stale`
    view_stale: std::sync::Mutex<Vec<bool>>,
    /// how deep the reads under way are inside a derivation's own reading
    /// (its inputs brought up to date, its body computed): what a
    /// derivation reads is its own, never the view's that read it
    /// (`deriving`, one-view-design.md §7, 2026-11-16)
    deriving: std::sync::atomic::AtomicUsize,
    /// a handler's working copy (core-design.md §1): its writes land when it
    /// commits, as one, or not at all
    copy: bool,
    /// tables the working copy wrote, with their new versions, published
    /// when it commits
    local_tables: std::sync::Mutex<HashMap<String, u64>>,
    /// the working copy's writes with what each says about its rows, logged
    /// when it commits
    local_writes: std::sync::Mutex<Vec<(u64, crow_runtime::sql::WriteKeys)>>,
    /// the reason the handler stopped, if it did
    stopped: Option<String>,
    /// effects held to the commit
    held: Vec<Held>,
    /// the session's notice and the moment it landed
    pub notice: Option<(String, f64)>,
    /// a working copy's fact versions when it was taken: what the handler
    /// changed is what commits, so a value that landed meanwhile (a
    /// schedule's, a poll's) is not overwritten
    base_versions: HashMap<String, u64>,
    /// whether the render read `notice` (a page that does not gets the
    /// runtime's toast)
    notice_read: std::sync::atomic::AtomicBool,
    /// the question a `confirm =` click asked and the page is showing: the
    /// handler, the arguments its click froze, the text
    asking: Option<(String, Option<String>, String)>,
    /// a sign-in (its sealed cookie) or a sign-out (none) the last commit
    /// made, for the page to trade for its cookie
    pub(crate) signing: Option<Option<String>>,
    /// paged tables drawn so far in the render under way
    tables_drawn: std::sync::atomic::AtomicUsize,
    /// sorted tables drawn so far in the render under way
    sorts_drawn: std::sync::atomic::AtomicUsize,
    /// the views the last render ran, each with what it read (views.rs)
    views: std::sync::Mutex<views::ViewCache>,
    /// how long the last render took, the views alone (the dev panel's)
    pub(crate) render_ms: f64,
    /// the page's nodes of the subtrees kept views hold (tree::vnode_memo)
    vnode_memo: std::sync::Mutex<tree::VnodeMemo>,
    /// what the subtrees kept views hold offer (Offers::of_tree_memo)
    offers_memo: std::sync::Mutex<OffersMemo>,
    /// the page's tree as the last render or values turn made it, its head
    /// taken out: what a drawn renderer's `tree` message carries
    /// (one-view-design.md 5a)
    drawn_tree: std::sync::Mutex<Option<Node>>,
    /// a drawn renderer reads this session (its socket asked, `drawn=1`):
    /// only then is the tree kept
    drawn: std::sync::atomic::AtomicBool,
    /// files the last commits handed the reader, for the page to fetch
    pub(crate) downloads: Vec<(String, Vec<u8>)>,
    /// the messages the session sent, kept for a test (`mails[a]`)
    pub(crate) mails: Vec<SentMail>,
    /// the app's own state (`hold_app`), which a route's handler reads the
    /// derivations the app holds through: no session, and each read a moment
    /// of its own
    app: bool,
}

/// Derivations shared by every session (derive-design.md §3.5): one value
/// for the app, whichever session computed it.
static SHARED_DERIVED: std::sync::LazyLock<std::sync::RwLock<HashMap<String, DerivedSlot>>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(HashMap::new()));
/// Tables this program wrote, versioned app-wide: a write in any session
/// is a write every session's derivations see.
/// How many table writes have landed in the app, and how many times a
/// derivation's value moved, anywhere: a render that finds both where the
/// last left them, and the session's facts too, finds every derivation
/// where it was (`views::settle`).
pub(crate) static TABLE_MOVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) static DERIVE_MOVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The derivations each session computed since the dev panel last said so
/// (only under `CROW_DEV`): its word on a turn says how many times each
/// was computed in it, the handler's run and the render after it.
static COMPUTED: std::sync::LazyLock<std::sync::Mutex<HashMap<u64, std::collections::BTreeMap<String, u64>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// The derivations the session computed since this was last asked, by
/// name (a name the interpreter tags with its program, `3#rows`, is told
/// as `rows`), and how many times each.
pub fn derived_counted(session: u64) -> std::collections::BTreeMap<String, u64> {
    crow_runtime::lock(&COMPUTED).remove(&session).unwrap_or_default()
}


static TABLE_VERSIONS: std::sync::LazyLock<std::sync::RwLock<HashMap<String, u64>>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(HashMap::new()));

/// The app's own state (`hold_app`): the facts as the program declared
/// them, which no session moves — what a route's handler, which has no
/// session, reads the derivations the app holds through.
static APP: std::sync::OnceLock<CrowLiveState> = std::sync::OnceLock::new();

/// Hold the program's state as declared for the app's own reads: a route's
/// handler reads a derivation the app holds over it. Main holds it once its
/// facts are set, before anything is served; a later hold changes nothing.
pub fn hold_app(state: &CrowLiveState) {
    let _ = APP.set(app_state_from(state));
}

/// The app's own state made from the program's state as declared: no
/// session, and each read a moment of its own. The interpreter keeps one
/// per program it serves; a compiled program holds one (`hold_app`).
pub fn app_state_from(state: &CrowLiveState) -> CrowLiveState {
    let mut held = state.snapshot();
    held.derived = std::sync::Arc::new(std::sync::RwLock::new(HashMap::new()));
    held.session_id = 0;
    held.waker = None;
    held.app = true;
    held
}

/// The app's own state: the one main held, or one holding none of the
/// program's facts (the interpreter's, whose derivations read the program's
/// own values).
pub fn app() -> &'static CrowLiveState {
    APP.get_or_init(|| {
        let mut held = CrowLiveState::new();
        held.app = true;
        held
    })
}

/// Writes made where no session is — a route's handler, the program's top
/// level before it serves — landed for the app: every derivation over a
/// table they wrote, the app's and every session's, is stale, and every page
/// that read one is woken to catch up. Each write is logged with what it
/// says about its rows; each table is published once, at its last write.
/// The files written on this thread since the last call, as the write
/// they are to what a derivation reads (`crow_runtime::io::FILES`): a
/// program that opens no database takes them here, where one that does
/// takes them with its tables' (`crow_db::take_write_keys`).
pub fn file_writes() -> Vec<crow_runtime::sql::WriteKeys> {
    if crow_runtime::io::take_file_write() {
        vec![crow_runtime::sql::WriteKeys { table: crow_runtime::io::FILES.to_string(), known: vec![], changed: vec![], exact: false }]
    } else {
        vec![]
    }
}

pub fn publish_writes(writes: Vec<crow_runtime::sql::WriteKeys>) {
    let mut last: Vec<(String, u64)> = Vec::new();
    for keys in writes {
        let v = next_version();
        match last.iter_mut().find(|(t, _)| *t == keys.table) {
            Some(entry) => entry.1 = v,
            None => last.push((keys.table.clone(), v)),
        }
        log_write(v, keys);
    }
    for (table, v) in last {
        publish_table(&table, v, 0);
    }
}

/// A shared derivation being computed for a reader who waits for it — a
/// handler's read, a route's: a reader arriving with the same inputs waits
/// for that value instead of computing it again, so a burst of requests,
/// or the readers after a write, run one query and not one each.
struct Flight {
    inputs: u64,
    /// none while it runs; then its value, or none when it stopped and each
    /// waiter computes for itself
    landed: std::sync::Mutex<Option<Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>>>,
    done: std::sync::Condvar,
}

static FLIGHTS: std::sync::LazyLock<std::sync::Mutex<HashMap<&'static str, std::sync::Arc<Flight>>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// A flight's end, however its computation ends (a stop unwinds through
/// it): its waiters are handed what it landed, and it leaves the list.
struct Landing<'a> {
    name: &'static str,
    flight: &'a std::sync::Arc<Flight>,
    value: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

impl Drop for Landing<'_> {
    fn drop(&mut self) {
        {
            let mut flights = FLIGHTS.lock().unwrap_or_else(|p| p.into_inner());
            if flights.get(self.name).is_some_and(|f| std::sync::Arc::ptr_eq(f, self.flight)) {
                flights.remove(self.name);
            }
        }
        *self.flight.landed.lock().unwrap_or_else(|p| p.into_inner()) = Some(self.value.take());
        self.flight.done.notify_all();
    }
}

/// Each table's recent writes, newest last, with what each says about the
/// rows it touched: what a derivation over a slice of the table asks
/// (invalidation by key, session-layer-design.md §3.5). A log keeps the
/// last `WRITE_LOG_LEN` writes, and remembers the newest one it dropped: a
/// reader counts every dropped write as touching it.
struct WriteLog {
    writes: std::collections::VecDeque<(u64, std::sync::Arc<crow_runtime::sql::WriteKeys>)>,
    dropped: u64,
}

const WRITE_LOG_LEN: usize = 1024;

static WRITE_LOGS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, WriteLog>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

fn log_write(version: u64, keys: crow_runtime::sql::WriteKeys) {
    TABLE_MOVES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let mut logs = WRITE_LOGS.lock().unwrap_or_else(|p| p.into_inner());
    let log = logs.entry(keys.table.clone()).or_insert_with(|| WriteLog { writes: std::collections::VecDeque::new(), dropped: 0 });
    log.writes.push_back((version, std::sync::Arc::new(keys)));
    while log.writes.len() > WRITE_LOG_LEN {
        if let Some((v, _)) = log.writes.pop_front() {
            log.dropped = log.dropped.max(v);
        }
    }
}

/// Whether two key values are the same key: numbers by value (a fact of
/// 7.0 is the row of 7), a number and its text alike, as a database
/// compares them. Too wide is a recompute; too narrow would be a stale
/// value.
fn same_key(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value as V;
    let num = |v: &V| match v {
        V::Number(n) => n.as_f64(),
        V::String(s) => s.trim().parse::<f64>().ok(),
        V::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    };
    if a == b {
        return true;
    }
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Whether a write may have touched the rows whose `column` is `value`.
fn touches(keys: &crow_runtime::sql::WriteKeys, column: &str, value: &serde_json::Value) -> bool {
    // (`SET Board = 3` sets the column `board`)
    if !keys.exact || keys.changed.iter().any(|c| c.eq_ignore_ascii_case(column)) {
        return true;
    }
    let mut said = false;
    for (c, v) in &keys.known {
        if c == column {
            said = true;
            if same_key(v, value) {
                return true;
            }
        }
    }
    // a write that says nothing of the column may have any value there
    !said
}

/// The newest write to `table` that may have touched the rows whose
/// `column` is `value`: the version a derivation over that slice compares.
fn keyed_version(table: &str, column: &str, value: &serde_json::Value) -> u64 {
    let logs = WRITE_LOGS.lock().unwrap_or_else(|p| p.into_inner());
    match logs.get(table) {
        None => 0,
        Some(log) => log.writes.iter().rev().find(|(_, k)| touches(k, column, value)).map(|(v, _)| *v).unwrap_or(0).max(log.dropped),
    }
}
/// The render counter every session advances.
static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// serve[port, refresh = secs, budget = ms] configuration — set once before
/// serve, read by every session loop. 0 = unset.
static REFRESH_SECS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static BUDGET_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The look `serve[..., theme, density, accent, wide]` asked for, as the
/// attributes of the page's `<html>` element.
static LOOK_ATTRS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// serve[…, theme = 'dark', density = 'compact', accent = '#c60', wide = true]:
/// remember the look for every page shell. A bad value is a startup error.
pub fn configure_look(theme: &str, density: &str, accent: &str, wide: bool) {
    match crow_runtime::layout::look_attrs(theme, density, accent) {
        Ok(mut attrs) => {
            if wide { attrs.push_str(" data-wide=\"true\""); }
            *LOOK_ATTRS.lock().unwrap_or_else(|p| p.into_inner()) = attrs;
        }
        Err(e) => {
            eprintln!("error: serve[]: {}", e);
            std::process::exit(1);
        }
    }
}

fn look_attrs() -> String {
    LOOK_ATTRS.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

pub fn configure(refresh_secs: i64, budget_ms: i64) {
    REFRESH_SECS.store(refresh_secs.max(0) as u64, std::sync::atomic::Ordering::SeqCst);
    BUDGET_MS.store(budget_ms.max(0) as u64, std::sync::atomic::Ordering::SeqCst);
}

/// serve[…, keep = true]: sessions survive a restart.
static KEEP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn configure_keep(on: bool) {
    KEEP.store(on, std::sync::atomic::Ordering::SeqCst);
}

fn keeping() -> bool {
    KEEP.load(std::sync::atomic::Ordering::SeqCst) || dev_token().is_some()
}

/// The token `crow dev` hands the program it serves (`CROW_DEV`); none
/// outside `crow dev`. Under it sessions are kept across restarts, pages
/// carry the dev part of the page, and the dev routes answer.
pub fn dev_token() -> Option<&'static str> {
    static TOKEN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| std::env::var("CROW_DEV").ok().filter(|t| !t.is_empty())).as_deref()
}

/// `crow dev`'s last word for the pages, and how many words there have been.
static DEV_NOTE: std::sync::Mutex<(u64, Option<serde_json::Value>)> = std::sync::Mutex::new((0, None));

/// A word for every open page: kept, and every session woken to send it.
fn dev_note(note: serde_json::Value) {
    {
        let mut n = DEV_NOTE.lock().unwrap_or_else(|p| p.into_inner());
        n.0 += 1;
        n.1 = Some(note);
    }
    wake_sessions(u64::MAX, |_| true);
}

fn dev_note_now() -> (u64, Option<serde_json::Value>) {
    DEV_NOTE.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// `crow dev`'s routes, under `crow dev` alone, each taken only from the
/// `crow dev` that holds the token: a change's refusal for every page
/// (`/_dev/error`), and a reload of the tabs (`/_dev/reload`).
pub fn dev_router() -> Option<axum::Router> {
    let token = dev_token()?;
    let allowed = move |headers: &axum::http::HeaderMap| headers.get("x-crow-dev").and_then(|v| v.to_str().ok()) == Some(token);
    Some(
        axum::Router::new()
            .route(
                "/_dev/error",
                axum::routing::post(move |headers: axum::http::HeaderMap, body: String| async move {
                    if !allowed(&headers) {
                        return axum::http::StatusCode::FORBIDDEN;
                    }
                    dev_note(serde_json::json!({ "type": "dev", "error": body }));
                    axum::http::StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/_dev/reload",
                axum::routing::post(move |headers: axum::http::HeaderMap| async move {
                    if !allowed(&headers) {
                        return axum::http::StatusCode::FORBIDDEN;
                    }
                    dev_note(serde_json::json!({ "type": "dev", "reload": true }));
                    axum::http::StatusCode::NO_CONTENT
                }),
            ),
    )
}

/// How the dev panel names an event: a bound input by its fact, the
/// runtime's own by what they do, a handler by its name.
fn dev_label(event: &str) -> String {
    match event.strip_prefix("__field:").or_else(|| event.strip_prefix("__select:")) {
        Some(fact) => format!("{} ← input", fact),
        None => event.strip_prefix("__").unwrap_or(event).to_string(),
    }
}

/// The dev panel's word after a render: the session's facts (the runtime's
/// own left out), those that changed since the last word, before and after,
/// the events the render answers, and its time and size.
fn dev_panel(data: &HashMap<String, serde_json::Value>, before: &mut serde_json::Map<String, serde_json::Value>, events: Vec<String>, render_ms: f64, bytes: usize) -> serde_json::Value {
    let facts: serde_json::Map<String, serde_json::Value> = data.iter().filter(|(k, _)| !k.starts_with("__")).map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut changed = serde_json::Map::new();
    for (k, v) in &facts {
        if !before.is_empty() && before.get(k) != Some(v) {
            changed.insert(k.clone(), serde_json::json!([before.get(k).cloned().unwrap_or(serde_json::Value::Null), v]));
        }
    }
    *before = facts.clone();
    serde_json::json!({
        "type": "dev",
        "panel": { "facts": facts, "changed": changed, "events": events, "render_ms": (render_ms * 10.0).round() / 10.0, "bytes": bytes }
    })
}

/// A program `crow dev` started ends when `crow dev` does, however it
/// ended: it looks for its parent every half second.
pub fn end_with_parent() {
    #[cfg(unix)]
    {
        let parent = std::os::unix::process::parent_id();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            if std::os::unix::process::parent_id() != parent {
                std::process::exit(0);
            }
        });
    }
}

/// `crow dev`'s part of a page: a change's refusal over the page until a
/// change mends it (a click on it uncovers the last good page), and a
/// reload when what the page's shell carries changed.
const DEV_JS: &str = r#"<script>
(function() {
  var box = null;
  function hide() { if (box) { box.remove(); box = null; } }
  // the panel (Ctrl+Shift+D): it watches, and changes nothing
  var panel = null, shown = false, facts = {}, log = [], times = [];
  function esc(s) { return String(s).replace(/[&<>"]/g, function(c) { return {'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;'}[c]; }); }
  function brief(v) { var s = JSON.stringify(v); return s.length > 140 ? s.slice(0, 140) + '\u2026' : s; }
  function draw() {
    if (!shown) { if (panel) { panel.remove(); panel = null; } return; }
    if (!panel) {
      panel = document.createElement('div');
      panel.id = 'crow-dev-panel';
      panel.setAttribute('role', 'complementary');
      panel.setAttribute('aria-label', 'crow dev');
      panel.style.cssText = 'position:fixed;right:12px;bottom:12px;z-index:2147483646;width:min(440px,calc(100vw - 24px));max-height:70vh;overflow:auto;padding:10px 12px;background:#12161b;color:#dfe5ea;border:1px solid #2a323b;border-radius:8px;box-shadow:0 8px 28px rgba(0,0,0,.35);font:12px/1.5 ui-monospace,Menlo,monospace';
      document.body.appendChild(panel);
    }
    var last = times.length ? times[times.length - 1] : 0;
    var avg = times.length ? times.reduce(function(a, b) { return a + b; }, 0) / times.length : 0;
    var most = times.length ? Math.max.apply(null, times) : 0;
    var dim = 'color:#8d99a6';
    var h = '<div style="display:flex;justify-content:space-between;' + dim + '"><b>crow dev</b><span>Ctrl+Shift+D</span></div>';
    h += '<div style="margin-top:8px;' + dim + '">renders</div><div>last ' + last.toFixed(1) + ' ms \u00b7 average ' + avg.toFixed(1) + ' ms \u00b7 slowest ' + most.toFixed(1) + ' ms \u00b7 ' + times.length + '</div>';
    h += '<div style="margin-top:8px;' + dim + '">facts</div>';
    Object.keys(facts).sort().forEach(function(k) { h += '<div>' + esc(k) + ' = ' + esc(brief(facts[k])) + '</div>'; });
    h += '<div style="margin-top:8px;' + dim + '">events</div>';
    log.slice().reverse().forEach(function(e) {
      h += '<div style="border-top:1px solid #222a33;padding:3px 0"><span style="' + dim + '">' + esc(e.at) + '</span> ' + esc(e.what) + ' <span style="' + dim + '">' + e.ms.toFixed(1) + ' ms, ' + e.bytes + ' bytes</span>';
      Object.keys(e.changed).forEach(function(k) { h += '<div style="padding-left:12px">' + esc(k) + ': ' + esc(brief(e.changed[k][0])) + ' \u2192 ' + esc(brief(e.changed[k][1])) + '</div>'; });
      h += '</div>';
    });
    panel.innerHTML = h;
  }
  document.addEventListener('keydown', function(e) {
    if (e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && (e.key === 'D' || e.key === 'd')) { e.preventDefault(); shown = !shown; draw(); }
  });
  window.crowDev = {
    open: hide,
    message: function(msg) {
      if (msg.reload) { location.reload(); return; }
      if (msg.panel) {
        var p = msg.panel;
        facts = p.facts;
        times.push(p.render_ms);
        if (times.length > 1000) times.shift();
        if (p.events.length || Object.keys(p.changed).length) {
          log.push({at: new Date().toLocaleTimeString(), what: p.events.join(', ') || 'render', changed: p.changed, ms: p.render_ms, bytes: p.bytes});
          if (log.length > 200) log.shift();
        }
        draw();
        return;
      }
      if (!msg.error) return;
      if (!box) {
        box = document.createElement('div');
        box.id = 'crow-dev-error';
        box.setAttribute('role', 'alert');
        box.title = 'click to use the last good page';
        box.onclick = hide;
        box.style.cssText = 'position:fixed;inset:0;z-index:2147483647;overflow:auto;padding:24px 28px;white-space:pre-wrap;background:rgba(24,12,12,.94);color:#f7e3e3;font:13px/1.55 ui-monospace,Menlo,monospace';
        document.body.appendChild(box);
      }
      box.textContent = 'crow dev: this change was refused, and the last good program is serving\n\n' + msg.error;
    }
  };
})();
</script>"#;

/// Where kept sessions wait for a restarted program, one file per tab token.
const KEPT_DIR: &str = ".crow/sessions";

fn kept_path(dir: &std::path::Path, token: &str) -> Option<std::path::PathBuf> {
    // a token is hex, and names nothing but its own file
    (!token.is_empty() && token.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| dir.join(format!("{}.json", token)))
}

fn keep_session(token: &str, state: &CrowLiveState) {
    if keeping() {
        keep_session_in(std::path::Path::new(KEPT_DIR), token, state);
    }
}

/// Write a session's facts under the token its tab holds, for a restart to
/// find — atomically, in a directory that ignores itself in version control.
fn keep_session_in(dir: &std::path::Path, token: &str, state: &CrowLiveState) {
    let Some(path) = kept_path(dir, token) else { return };
    // (its owner's alone, the directory too: the file holds the reader, and
    // its name is the token that resumes the session)
    let tmp = format!("{}.tmp", token);
    let kept = signin::write_private_in(dir, &tmp, &serde_json::to_string(&state.facts_map()).unwrap_or_default());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    if kept.is_ok() {
        let _ = std::fs::rename(dir.join(tmp), &path);
    }
}

fn forget_kept(token: &str) {
    if let Some(path) = kept_path(std::path::Path::new(KEPT_DIR), token).filter(|_| keeping()) {
        let _ = std::fs::remove_file(path);
    }
}

/// A page is open: its kept session waits ten minutes from now, whether its
/// facts moved a minute ago or this morning. Once a minute, for the program,
/// the files no tab came back for go too. Answers whether its file was there.
fn keep_open(token: &str) -> bool {
    static SWEPT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let dir = std::path::Path::new(KEPT_DIR);
    let there = keep_open_in(dir, token);
    let mut swept = crow_runtime::lock(&SWEPT);
    if swept.is_none_or(|at| at.elapsed() > std::time::Duration::from_secs(60)) {
        *swept = Some(std::time::Instant::now());
        sweep_kept_in(dir);
    }
    there
}

fn keep_open_in(dir: &std::path::Path, token: &str) -> bool {
    kept_path(dir, token).is_some_and(|path| std::fs::File::options().append(true).open(path).and_then(|f| f.set_modified(std::time::SystemTime::now())).is_ok())
}

/// (twice the wait: no open page's file is that old, unless the machine
/// slept, and that page writes its file again)
fn sweep_kept_in(dir: &std::path::Path) {
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let age = file.metadata().and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
        if file.file_name() != ".gitignore" && age.is_some_and(|age| age > PendingSessions::GRACE * 2) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// The same kind of value: what a kept fact must still be to come back.
fn same_shape(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value as V;
    matches!((a, b), (V::Null, V::Null) | (V::Bool(_), V::Bool(_)) | (V::Number(_), V::Number(_)) | (V::String(_), V::String(_)) | (V::Array(_), V::Array(_)) | (V::Object(_), V::Object(_)))
}

/// A whole number, as a number or as the text of its digits.
fn whole(v: &serde_json::Value) -> bool {
    crow_runtime::int::Int::of_json(v).is_some()
}

/// A session a restarted program kept for a tab that comes back with its
/// token: its facts, where the program still declares them with the same
/// shape; the rest start from their declared values, and the log says so.
/// Good once, and only within the grace period.
fn kept_session(token: &str, init: &CrowLiveState) -> Option<CrowLiveState> {
    if !keeping() {
        return None;
    }
    kept_session_in(std::path::Path::new(KEPT_DIR), token, init)
}

fn kept_session_in(dir: &std::path::Path, token: &str, init: &CrowLiveState) -> Option<CrowLiveState> {
    let path = kept_path(dir, token)?;
    let age = std::fs::metadata(&path).ok()?.modified().ok()?.elapsed().ok()?;
    let body = std::fs::read_to_string(&path).ok();
    let _ = std::fs::remove_file(&path);
    if age > PendingSessions::GRACE {
        return None;
    }
    let facts: HashMap<String, serde_json::Value> = serde_json::from_str(&body?).ok()?;
    let mut state = start_session(init);
    for (key, value) in facts {
        // (a whole number past 64 bits is the text of its digits)
        let fits = init.get(&key).is_some_and(|declared| same_shape(&declared, &value) || (whole(&declared) && whole(&value)));
        if !fits || !state.set_held(&key, value) {
            eprintln!("crow live: a kept session's fact '{}' changed since it was kept; it starts from its declared value", key);
        }
    }
    Some(state)
}

fn refresh_secs() -> Option<u64> {
    match REFRESH_SECS.load(std::sync::atomic::Ordering::SeqCst) {
        0 => None,
        n => Some(n),
    }
}

fn budget_ms() -> Option<u128> {
    match BUDGET_MS.load(std::sync::atomic::Ordering::SeqCst) {
        0 => None,
        n => Some(n as u128),
    }
}

/// In-flight registry for later[] work, keyed "session:fn".
fn later_registry() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static R: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    R.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// The schedules asked for again while in flight: each runs once more when
/// it ends (spec §15, coalesced). Locked only while `later_registry` is
/// held, so "it ended with nothing asked" and "it was asked again" are one
/// decision.
fn later_pending() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static P: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    P.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// What a schedule's run sends the page's loop: its working copy, to land as
/// a handler's does, with its stop, if it stopped; and, when it was asked for
/// again while it ran, the function to run once more from the state as it
/// then stands. An upload sends its record alone.
#[derive(Default)]
pub struct LaterDone {
    pub delta: Vec<(String, serde_json::Value)>,
    pub ran: Option<(Box<CrowLiveState>, Option<Stopped>)>,
    pub again: Option<(String, fn(&mut CrowLiveState))>,
}

/// A bound field or slider always sends its value as text. Store it in the
/// shape the variable already has: an int var gets an int, a float var a
/// float, a bool var a bool, anything else the text. Text that does not
/// parse leaves a number or bool untouched (`None`), so a half-typed field
/// never resets a counter to zero — and so does a number the variable cannot
/// hold: `nan` and `1e999` had left a float with no value and every view
/// that read it failing, and `inf` an int at its largest.
pub fn coerce_field_value(current: Option<&serde_json::Value>, val: &str) -> Option<serde_json::Value> {
    use serde_json::Value;
    let t = val.trim();
    let number = || t.parse::<f64>().ok().filter(|f| f.is_finite());
    match current {
        // (digits past 64 bits as they are: a variable that grows takes them,
        // one that does not refuses them)
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => match crow_runtime::int::Int::parse(t) {
            Some(whole) => Some(whole.to_json_value()),
            // (an int's range ends just below 2^63)
            None => number().filter(|f| (-(2f64.powi(63))..2f64.powi(63)).contains(f)).map(|f| Value::from(f as i64)),
        },
        Some(Value::Number(_)) => number().map(|f| serde_json::json!(f)),
        Some(Value::Bool(_)) => match t {
            "true" | "on" | "1" | "yes" => Some(Value::Bool(true)),
            "false" | "off" | "0" | "no" | "" => Some(Value::Bool(false)),
            _ => None,
        },
        _ => Some(Value::String(val.to_string())),
    }
}

/// A page's socket may open only from the app's own page. A browser always
/// names the page that opened a socket (`Origin`), so a page on another
/// site is refused before it can drive a handler; a client that is not a
/// browser sends no origin and is let through.
pub fn origin_allowed(origin: Option<&str>, host: Option<&str>) -> bool {
    match origin {
        None => true,
        Some(o) => {
            let authority = o.split_once("://").map(|(_, rest)| rest).unwrap_or(o).trim_end_matches('/');
            host.map(|h| authority.eq_ignore_ascii_case(h)).unwrap_or(false)
        }
    }
}

/// An attribute value as the browser reads it: the markup's escapes undone.
fn unescape_attr(v: &str) -> String {
    v.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// What a render let the page do: each click it carries, with the arguments
/// the render froze into it, and each bound input, select and form by its
/// event name. A session accepts an event only when a render it sent
/// offered it — a handler no button names, a helper, a confirmation's
/// second step without its first, or a fact no input binds are refused.
#[derive(Default, Clone, Debug)]
pub struct Offers {
    clicks: std::collections::HashSet<(String, Option<String>)>,
    named: std::collections::HashSet<String>,
    /// the file fields a render drew (`__field:name`)
    uploads: std::collections::HashSet<String>,
    /// the handlers a render's widgets name: each takes whatever value its
    /// widget sends, as a field's handler takes its text
    widget_handlers: std::collections::HashSet<String>,
    /// what a choice — a select's options, a radio's or a tab's — offers
    /// its fact: a value it did not draw is refused (a select had taken
    /// any text a forged event sent — crow check --self's state family)
    choices: HashMap<String, std::collections::HashSet<String>>,
    /// the bound inputs that take any text (a field), whose fact a choice
    /// beside them does not hold to its options
    free: std::collections::HashSet<String>,
    /// the handler each bound input's change runs then (`change = h`), by
    /// the input's event: the page sends it with the change
    thens: std::collections::HashSet<(String, String)>,
    /// what the subtrees a kept view holds offer, each read once while it is
    /// kept (`OffersMemo`): this render offers them too
    kept: Vec<std::sync::Arc<Offers>>,
}

/// What two renders offer is the same when every event one allows the other
/// does, however it was read (whole, or partly from kept subtrees).
impl PartialEq for Offers {
    fn eq(&self, other: &Offers) -> bool {
        let (a, b) = (self.flat(), other.flat());
        a.clicks == b.clicks && a.named == b.named && a.uploads == b.uploads && a.widget_handlers == b.widget_handlers && a.choices == b.choices && a.free == b.free && a.thens == b.thens
    }
}

/// What a served session's kept subtrees offer, by the subtree, as
/// `tree::VnodeMemo` keeps their page nodes: a subtree a kept view holds is
/// walked once while it is kept, not at every render (one-view-design.md
/// §7: on finchdash's ticks the walk had been 9–10% of a render's server
/// time, 3% after).
/// An entry holds its subtree weakly: the address that keys it is not
/// reused while it does, and it keeps alive nothing the view cache and the
/// page's nodes let go (a strong hold here and the page nodes' memo would
/// each count the other's, and keep every subtree for good).
#[derive(Default)]
pub struct OffersMemo {
    made: HashMap<usize, (std::sync::Weak<Node>, std::sync::Arc<Offers>)>,
    used: std::collections::HashSet<usize>,
}

impl std::fmt::Debug for OffersMemo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OffersMemo({} subtrees)", self.made.len())
    }
}

impl Offers {
    /// What a page's nodes offer, read from them: an element's event
    /// attributes, markup scanned. The page's own nodes (`Node::Html`) are
    /// read so; a view's tree is read as a tree (`of_tree`).
    pub fn of(node: &CrowVNode) -> Offers {
        let mut o = Offers::default();
        o.collect(node);
        o
    }

    /// What a view's tree offers, read from what it says: each element's
    /// events (a click that asks first offers the question), each bound
    /// control's fact, a select's and a radio's values, a file field's
    /// upload, each table row's click and actions, a sorted table's headers
    /// and a paged one's steps, a widget's handlers, a chart's seek bands.
    /// A closed layer or a hidden element offers nothing under it. Markup is
    /// scanned, as markup is all it is.
    pub fn of_tree(node: &Node) -> Offers {
        let mut o = Offers::default();
        o.tree(node, &mut None);
        o
    }

    /// `of_tree`, with what each subtree a kept view holds offers read from
    /// the memo, or read and kept there; the subtrees no render reached and
    /// nothing else holds are let go.
    pub fn of_tree_memo(node: &Node, memo: &mut OffersMemo) -> Offers {
        memo.used.clear();
        let mut o = Offers::default();
        o.tree(node, &mut Some(&mut *memo));
        let used = std::mem::take(&mut memo.used);
        memo.made.retain(|k, (held, _)| used.contains(k) || held.strong_count() > 0);
        memo.used = used;
        o
    }

    /// A child's offers: from the memo when something else holds it too (a
    /// kept view's subtree), as `tree::vnode_memo` decides which to share.
    fn child(&mut self, c: &std::sync::Arc<Node>, memo: &mut Option<&mut OffersMemo>) {
        let Some(m) = memo.as_deref_mut() else {
            return self.tree(c, memo);
        };
        if std::sync::Arc::strong_count(c) < 2 || !matches!(**c, Node::Element(_) | Node::Rows(_)) {
            return self.tree(c, memo);
        }
        let key = std::sync::Arc::as_ptr(c) as usize;
        m.used.insert(key);
        if let Some((held, o)) = m.made.get(&key)
            && held.strong_count() > 0
        {
            self.kept.push(o.clone());
            return;
        }
        let mut o = Offers::default();
        o.tree(c, memo);
        let o = std::sync::Arc::new(o);
        if let Some(m) = memo.as_deref_mut() {
            m.made.insert(key, (std::sync::Arc::downgrade(c), o.clone()));
        }
        self.kept.push(o);
    }

    /// Every offer in one, the kept subtrees' merged in.
    fn flat(&self) -> std::borrow::Cow<'_, Offers> {
        if self.kept.is_empty() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut all = Offers { kept: Vec::new(), ..self.clone() };
        for k in &self.kept {
            let k = k.flat();
            all.clicks.extend(k.clicks.iter().cloned());
            all.named.extend(k.named.iter().cloned());
            all.uploads.extend(k.uploads.iter().cloned());
            all.widget_handlers.extend(k.widget_handlers.iter().cloned());
            for (e, vs) in &k.choices {
                all.choices.entry(e.clone()).or_default().extend(vs.iter().cloned());
            }
            all.free.extend(k.free.iter().cloned());
            all.thens.extend(k.thens.iter().cloned());
        }
        std::borrow::Cow::Owned(all)
    }

    /// Whether this render, or a kept subtree in it, says so.
    fn any(&self, says: &dyn Fn(&Offers) -> bool) -> bool {
        says(self) || self.kept.iter().any(|k| k.any(says))
    }

    fn tree(&mut self, node: &Node, memo: &mut Option<&mut OffersMemo>) {
        match node {
            Node::Element(e) => {
                // (the element's attributes as the page writes them, where
                // it has events or can be closed: what the page sends back
                // is what they say)
                let says = !e.events.is_empty() || e.options.iter().any(|(k, _)| k == "open" || k == "hidden");
                if says {
                    let (tag, attrs) = tree::written(e);
                    let get = |name: &str| attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v);
                    if get("data-open").is_some_and(|v| v == "false") || get("hidden").is_some() {
                        return;
                    }
                    if let Some(h) = get("data-crow-click") {
                        self.clicks.insert((h.clone(), get("data-crow-args").cloned()));
                    }
                    for a in ["data-crow-input", "data-crow-change", "data-crow-submit"] {
                        if let Some(n) = get(a) {
                            self.named.insert(n.clone());
                        }
                    }
                    if let Some(event) = get("data-crow-change").or_else(|| get("data-crow-input")) {
                        match (tag.as_str(), get("type").map(String::as_str)) {
                            ("select", _) => {
                                let values = self.choices.entry(event.clone()).or_default();
                                for c in &e.children {
                                    if let Node::Element(o) = c.as_ref()
                                        && o.kind == "option"
                                        && let Some(v) = tree::written(o).1.into_iter().find(|(k, _)| k == "value")
                                    {
                                        values.insert(v.1);
                                    }
                                }
                            }
                            ("input", Some("radio")) => {
                                self.choices.entry(event.clone()).or_default().extend(get("value").cloned());
                            }
                            _ => {
                                self.free.insert(event.clone());
                            }
                        }
                    }
                }
                for c in &e.children {
                    self.child(c, memo);
                }
            }
            Node::Rows(r) => {
                let t = tree::table_of(r);
                for (h, args) in crow_runtime::layout::frame_table_clicks(&t) {
                    self.clicks.insert((h, Some(args)));
                }
            }
            Node::Control(c) => {
                // (a change that runs a handler then: the handler beside
                // the input's own event)
                if let Some(h) = c.own().and_then(|o| o.change.clone()) {
                    let event = match c {
                        tree::Control::Select { bind, .. } => format!("__select:{}", bind),
                        tree::Control::Field { bind, .. } | tree::Control::Slider { bind, .. } | tree::Control::Check { bind, .. } | tree::Control::Choice { bind, .. } => format!("__field:{}", bind),
                        tree::Control::Progress { .. } | tree::Control::Icon { .. } => String::new(),
                    };
                    self.thens.insert((event, h));
                }
                match c {
                    tree::Control::Field { bind, kind, .. } if kind == "file" => {
                        self.uploads.insert(format!("__field:{}", bind));
                    }
                    tree::Control::Field { bind, .. } | tree::Control::Slider { bind, .. } | tree::Control::Check { bind, .. } => {
                        let event = format!("__field:{}", bind);
                        self.named.insert(event.clone());
                        self.free.insert(event);
                    }
                    tree::Control::Choice { options, bind, .. } => {
                        if !options.is_empty() {
                            let event = format!("__field:{}", bind);
                            self.named.insert(event.clone());
                            self.choices.entry(event).or_default().extend(options.iter().cloned());
                        }
                    }
                    tree::Control::Select { options, bind, .. } => {
                        let event = format!("__select:{}", bind);
                        self.named.insert(event.clone());
                        self.choices.entry(event).or_default().extend(options.iter().cloned());
                    }
                    tree::Control::Progress { .. } | tree::Control::Icon { .. } => {}
                }
            }
            Node::Chart(c) => {
                if let Some(h) = &c.seek {
                    let ts = c.frame.col_native(&c.x).map(|col| col.to_f64_vec()).unwrap_or_default();
                    let spec = crow_runtime::chart::ChartSpec {
                        ts: &ts,
                        candles: (&[], &[], &[], &[]),
                        lines: vec![],
                        volume: &[],
                        marker: f64::NAN,
                        tz: &c.tz,
                        width: 0.0,
                        height: 0.0,
                        panes: vec![],
                        points: vec![],
                        seek: Some(h),
                    };
                    for (h, args) in crow_runtime::chart::seek_clicks(&spec) {
                        self.clicks.insert((h, Some(args)));
                    }
                }
            }
            Node::Widget(w) => {
                for (_, h) in &w.on {
                    self.widget_handlers.insert(h.clone());
                }
            }
            Node::Markup(m) => self.collect_markup(m),
            Node::Html(v) => self.collect(v),
            Node::Text(_) | Node::Failed(_) => {}
        }
    }

    fn collect(&mut self, node: &CrowVNode) {
        match node {
            CrowVNode::Element { attrs, children, .. } => {
                // a closed modal or a hidden element offers nothing: nobody
                // can press what the page does not show, so a confirmation's
                // second step is accepted only once its first opened it
                if attrs.get("data-open").map(|v| v == "false").unwrap_or(false) || attrs.contains_key("hidden") {
                    return;
                }
                if let Some(h) = attrs.get("data-crow-click") {
                    self.clicks.insert((h.clone(), attrs.get("data-crow-args").cloned()));
                }
                for a in ["data-crow-input", "data-crow-change", "data-crow-submit"] {
                    if let Some(n) = attrs.get(a) {
                        self.named.insert(n.clone());
                    }
                }
                if let Some(n) = attrs.get("data-crow-upload") {
                    self.uploads.insert(n.clone());
                }
                if let Some(on) = attrs.get("data-crow-on") {
                    self.note_widget(on);
                }
                // a bound input's change and the handler it runs then
                if let (Some(h), Some(event)) = (attrs.get("data-crow-then"), attrs.get("data-crow-change").or_else(|| attrs.get("data-crow-input"))) {
                    self.thens.insert((event.clone(), h.clone()));
                }
                // a choice's values: a select's options, a radio's value
                if let (CrowVNode::Element { tag, .. }, Some(event)) = (node, attrs.get("data-crow-change").or_else(|| attrs.get("data-crow-input"))) {
                    match (tag.as_str(), attrs.get("type").map(String::as_str)) {
                        ("select", _) => {
                            let values = self.choices.entry(event.clone()).or_default();
                            for c in children {
                                if let CrowVNode::Element { tag, attrs, .. } = c
                                    && tag == "option"
                                    && let Some(v) = attrs.get("value")
                                {
                                    values.insert(v.clone());
                                }
                            }
                        }
                        ("input", Some("radio")) => {
                            self.choices.entry(event.clone()).or_default().extend(attrs.get("value").cloned());
                        }
                        _ => {
                            self.free.insert(event.clone());
                        }
                    }
                }
                for c in children {
                    self.collect(c);
                }
            }
            CrowVNode::Raw(html) => self.collect_markup(html),
            CrowVNode::Text(_) => {}
            CrowVNode::Shared(sh) => self.collect(sh.node()),
        }
    }

    /// Markup built as text — a chart's seek bars, a table's rows and row
    /// buttons: each tag's event attributes, unescaped as the browser reads
    /// them before sending them back.
    pub fn collect_markup(&mut self, html: &str) {
        fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
            let key = format!(" {}=\"", name);
            let start = tag.find(&key)? + key.len();
            let len = tag[start..].find('"')?;
            Some(&tag[start..start + len])
        }
        // (a select's options follow its tag, up to its end)
        let mut select: Option<String> = None;
        for piece in html.split('<').skip(1) {
            let tag = piece.split('>').next().unwrap_or("");
            if tag.starts_with("/select") {
                select = None;
                continue;
            }
            if let Some(event) = &select
                && tag.starts_with("option")
            {
                if let Some(v) = attr(tag, "value") {
                    self.choices.entry(event.clone()).or_default().insert(unescape_attr(v));
                }
                continue;
            }
            if !tag.contains("data-crow-") {
                continue;
            }
            if let Some(event) = attr(tag, "data-crow-change").or_else(|| attr(tag, "data-crow-input")).map(unescape_attr) {
                if tag.starts_with("select") {
                    self.choices.entry(event.clone()).or_default();
                    select = Some(event);
                } else if tag.starts_with("input") && attr(tag, "type") == Some("radio") {
                    self.choices.entry(event).or_default().extend(attr(tag, "value").map(unescape_attr));
                } else {
                    self.free.insert(event);
                }
            }
            if let Some(h) = attr(tag, "data-crow-click") {
                self.clicks.insert((unescape_attr(h), attr(tag, "data-crow-args").map(unescape_attr)));
            }
            for a in ["data-crow-input", "data-crow-change", "data-crow-submit"] {
                if let Some(n) = attr(tag, a) {
                    self.named.insert(unescape_attr(n));
                }
            }
            if let Some(n) = attr(tag, "data-crow-upload") {
                self.uploads.insert(unescape_attr(n));
            }
            if let Some(on) = attr(tag, "data-crow-on") {
                self.note_widget(&unescape_attr(on));
            }
            if let (Some(h), Some(event)) = (attr(tag, "data-crow-then"), attr(tag, "data-crow-change").or_else(|| attr(tag, "data-crow-input"))) {
                self.thens.insert((unescape_attr(event), unescape_attr(h)));
            }
        }
    }

    /// A widget's events: the handlers they reach.
    fn note_widget(&mut self, on: &str) {
        if let Ok(serde_json::Value::Object(events)) = serde_json::from_str::<serde_json::Value>(on) {
            for h in events.values().filter_map(|h| h.as_str()) {
                self.widget_handlers.insert(h.to_string());
            }
        }
    }

    /// Whether this render offered `handler` to run after the bound input's
    /// change `event` (`change = handler`).
    pub fn allows_then(&self, event: &str, handler: &str) -> bool {
        let pair = (event.to_string(), handler.to_string());
        self.any(&|o| o.thens.contains(&pair))
    }

    /// Whether this render offered the event: a bound input, select or form
    /// by name; a click by its handler and exactly the arguments it froze.
    pub fn allows(&self, event: &str, value: Option<&str>) -> bool {
        // (a choice takes one of the values it drew, in any part of the page)
        if self.any(&|o| o.choices.contains_key(event)) && !self.any(&|o| o.free.contains(event)) {
            return value.is_some_and(|v| self.any(&|o| o.choices.get(event).is_some_and(|values| values.contains(v))));
        }
        if self.any(&|o| o.named.contains(event)) {
            return true;
        }
        // what a widget the page drew sends its handler
        if self.any(&|o| o.widget_handlers.contains(event)) {
            return true;
        }
        // a file for a file field the page drew
        if event == "__upload" {
            let field = value.and_then(|v| serde_json::from_str::<Vec<serde_json::Value>>(v).ok()).and_then(|v| v.first().and_then(|f| f.as_str().map(|s| s.to_string())));
            return field.is_some_and(|f| self.any(&|o| o.uploads.contains(&f)));
        }
        if event.starts_with("__field:") || event.starts_with("__select:") {
            return false;
        }
        let click = (event.to_string(), value.map(|v| v.to_string()));
        self.any(&|o| o.clicks.contains(&click))
    }
}

/// Sessions a page request rendered, each waiting for its page's socket.
/// The page carries a token; the socket that brings it adopts the session
/// — its state, its derivations and the render the page already shows — so
/// a page loads with one render, not one for the page and another for the
/// socket. A socket without a live token (a reconnect, a restarted server)
/// starts a fresh session and is sent its render at once.
#[derive(Default)]
struct PendingSessions {
    parked: std::sync::Mutex<HashMap<String, Parked>>,
    /// the sessions a socket holds, by the token their tab comes back with
    /// (and the one it came with last, which it still has until the new one
    /// reaches it: `true`)
    held: std::sync::Mutex<HashMap<String, (std::sync::Arc<Attached>, bool)>>,
}

/// A handler at work: its name, the number of the click it answers, and its
/// task.
type Running = (String, Option<u64>, tokio::task::JoinHandle<CrowLiveState>);

/// A session waiting for a socket: a page's, until its socket opens; or one
/// whose socket closed, until its tab comes back.
struct Parked {
    until: std::time::Instant,
    state: CrowLiveState,
    vnode: CrowVNode,
    head: Head,
    /// what the render it holds offered
    offers: Offers,
    /// a session that had a page before: its tab shows an old render, so it
    /// is sent its render when it comes back
    resumed: bool,
    /// its facts moved after that render, its socket closed by then: it is
    /// rendered anew before it is sent
    behind: bool,
    /// where its `later` runs and its uploads land
    later: Option<tokio::sync::mpsc::UnboundedReceiver<LaterDone>>,
    /// a session handed from its closed socket to its tab's next one: the
    /// handler at work, and the events that wait for it
    running: Option<Running>,
    queue: std::collections::VecDeque<String>,
    /// the token its tab came with, where the new one may not have reached
    /// it: the socket closed at once, the page having said nothing
    earlier: Option<String>,
}

impl Parked {
    /// A session as its render left it, waiting so long.
    fn new(wait: std::time::Duration, state: CrowLiveState, vnode: CrowVNode, head: Head, offers: Offers) -> Parked {
        let until = std::time::Instant::now() + wait;
        Parked { until, state, vnode, head, offers, resumed: false, behind: false, later: None, running: None, queue: Default::default(), earlier: None }
    }
}

/// A socket's session, as another socket that brings its token sees it.
#[derive(Default)]
struct Attached {
    /// OPEN or CLOSED, once the page's loop has begun
    stage: std::sync::atomic::AtomicU8,
    /// another socket brought its token
    asked: tokio::sync::Notify,
    /// …and waits to be handed the session: BY_TOKEN or BY_EARLIER
    wanted: std::sync::atomic::AtomicU8,
    /// how often the session was kept from another socket: its tab answered
    kept: std::sync::atomic::AtomicU64,
    /// its page has answered this socket, so it has the token it brought
    heard: std::sync::atomic::AtomicBool,
}

/// The page's loop runs, its socket open.
const OPEN: u8 = 1;
/// The socket closed, and what the page asked for before is being done.
const CLOSED: u8 = 2;
/// Asked for with the token its tab was last given.
const BY_TOKEN: u8 = 1;
/// Asked for with the token its tab came with.
const BY_EARLIER: u8 = 2;

/// The tokens a session is known by while a socket has it, let go as the
/// socket's task ends — the session waits for its tab by then.
struct Holding {
    sessions: std::sync::Arc<PendingSessions>,
    tokens: Vec<String>,
    held: std::sync::Arc<Attached>,
}

impl Holding {
    fn new(sessions: &std::sync::Arc<PendingSessions>) -> Holding {
        Holding { sessions: sessions.clone(), tokens: Vec::new(), held: std::sync::Arc::default() }
    }

    fn under(&mut self, token: &str, earlier: bool) {
        crow_runtime::lock(&self.sessions.held).insert(token.to_string(), (self.held.clone(), earlier));
        self.tokens.push(token.to_string());
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        let mut held = crow_runtime::lock(&self.sessions.held);
        // (the tab's next socket may have it under the same token by now)
        for token in &self.tokens {
            if held.get(token).is_some_and(|(by, _)| std::sync::Arc::ptr_eq(by, &self.held)) {
                held.remove(token);
            }
        }
    }
}

/// Send the page a message, while its socket is open. One that cannot be sent
/// says the socket is gone, and so does one the page takes nothing of while
/// another socket asks for the session.
async fn tell(socket: &mut axum::extract::ws::WebSocket, gone: &mut bool, held: &Attached, msg: &serde_json::Value) {
    if !*gone {
        hand(socket, gone, held, axum::extract::ws::Message::Text(msg.to_string().into())).await;
    }
}

/// `tell`, of a frame of any kind.
async fn hand(socket: &mut axum::extract::ws::WebSocket, gone: &mut bool, held: &Attached, frame: axum::extract::ws::Message) {
    if *gone {
        return;
    }
    let send = futures_util::SinkExt::send(socket, frame);
    *gone = tokio::select! {
        sent = send => sent.is_err(),
        _ = async {
            held.asked.notified().await;
            tokio::time::sleep(PendingSessions::SILENCE * 5).await;
        } => true,
    };
}

/// A fresh token: 128 random bits, the credential a tab resumes with.
fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

impl PendingSessions {
    /// How long a rendered page waits for its socket.
    const WAIT: std::time::Duration = std::time::Duration::from_secs(60);
    /// How long a session whose socket closed waits for its tab.
    const GRACE: std::time::Duration = std::time::Duration::from_secs(600);
    /// At most this many sessions wait at once; the soonest to expire give way.
    const MAX: usize = 1000;
    /// How long a tab asked whether it is still there has to answer.
    const SILENCE: std::time::Duration = std::time::Duration::from_secs(2);

    /// A page's session, rendered and waiting for its socket.
    fn park(&self, session: Parked) -> String {
        let token = new_token();
        self.park_as(token.clone(), session);
        token
    }

    fn park_as(&self, token: String, session: Parked) {
        let now = std::time::Instant::now();
        let mut parked = self.parked.lock().unwrap_or_else(|p| p.into_inner());
        parked.retain(|_, p| p.until > now);
        while parked.len() >= Self::MAX {
            let soonest = parked.iter().min_by_key(|(_, p)| p.until).map(|(k, _)| k.clone());
            match soonest {
                Some(k) => { parked.remove(&k); }
                None => break,
            }
        }
        parked.insert(token, session);
    }

    /// Whether a socket of this program has the session the token names.
    fn holds(&self, token: &str) -> bool {
        crow_runtime::lock(&self.held).contains_key(token)
    }

    /// Take a waiting session by its token — once: a token is good once.
    fn claim(&self, token: &str) -> Option<Parked> {
        let mut parked = self.parked.lock().unwrap_or_else(|p| p.into_inner());
        let session = match parked.remove(token) {
            Some(p) => p,
            None => {
                let under = parked.iter().find(|(_, p)| p.earlier.as_deref() == Some(token)).map(|(k, _)| k.clone())?;
                parked.remove(&under)?
            }
        };
        (session.until > std::time::Instant::now()).then_some(session)
    }

    /// The session a tab comes back to with its token. The socket the tab had
    /// before may still have it: closed, with a handler at work, it hands the
    /// session over as it stands; still open, it asks whether its tab is
    /// there — a connection lost without a word (a phone that changed
    /// networks) says nothing, and a tab that answers keeps its session, the
    /// token having come with a copy of the tab.
    async fn returned(self: &std::sync::Arc<Self>, token: &str) -> Option<(Parked, Holding)> {
        use std::sync::atomic::Ordering::SeqCst;
        let by = std::time::Instant::now() + Self::WAIT;
        // the socket that has it, how often it had kept it as this one began
        // to ask, and since when it is seen open with its token known
        let mut asked: Option<(std::sync::Arc<Attached>, u64, Option<std::time::Instant>)> = None;
        loop {
            let (held, earlier) = {
                let mut holding = Holding::new(self);
                let mut all = crow_runtime::lock(&self.held);
                if let Some(session) = self.claim(token) {
                    all.insert(token.to_string(), (holding.held.clone(), true));
                    drop(all);
                    holding.tokens.push(token.to_string());
                    return Some((session, holding));
                }
                all.get(token).cloned()?
            };
            let now = std::time::Instant::now();
            let (stage, times) = (held.stage.load(SeqCst), held.kept.load(SeqCst));
            // (the tab's next socket may have it by now, and is asked anew)
            if !asked.as_ref().is_some_and(|(of, _, _)| std::sync::Arc::ptr_eq(of, &held)) {
                asked = Some((held.clone(), times, None));
            }
            let Some((_, kept, open_since)) = asked.as_mut() else { return None };
            if *kept != times || (now >= by && stage != CLOSED) {
                return None;
            }
            match stage {
                // (it answers at once, and only to one that waits: the
                // handler it hands over is never left with nobody)
                CLOSED => {
                    held.wanted.store(if earlier { BY_EARLIER } else { BY_TOKEN }, SeqCst);
                    held.asked.notify_one();
                }
                // its tab has another token since, and has shown so: this is a
                // copy's, unless the socket closed and its loop has yet to see it
                OPEN if earlier && held.heard.load(SeqCst) => {
                    if now.duration_since(*open_since.get_or_insert(now)) > std::time::Duration::from_millis(200) {
                        return None;
                    }
                }
                // (a socket whose page is still being sent is asked too: the
                // tab had waited a minute for one lost while it was)
                _ => held.asked.notify_one(),
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

/// A new session's number, distinguishing sessions in the later[] registry.
fn next_session_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

/// An element the runtime draws, by the one builder.
fn drawn(kind: &str, options: &[(&str, &str)], events: &[(&str, &str)], children: Vec<Node>) -> Node {
    let mut given: Vec<(String, tree::Given)> = options.iter().map(|(k, v)| (k.to_string(), tree::Given::Text(v.to_string()))).collect();
    given.extend(events.iter().map(|(k, h)| (k.to_string(), tree::Given::Handler(h.to_string()))));
    given.sort_by(|a, b| a.0.cmp(&b.0));
    let kids = children.into_iter().map(tree::Given::node).collect();
    tree::element(kind, given, kids, tree::TableState::default()).unwrap_or_else(Node::Text)
}

/// The runtime's toast, added to a page that shows no notice itself: the
/// session's latest notice, fading after a few seconds — the page's last
/// child, inside its root element.
fn with_toast(page: Node, text: &str) -> Node {
    let toast = drawn("div", &[("class", "crow-notice"), ("role", "status")], &[], vec![Node::Text(text.to_string())]);
    tree::with_child(page, toast)
}

/// The runtime's dialog for a click that asks first: the question, and the
/// two buttons that answer it — offered only while it is open.
fn with_dialog(page: Node, text: &str) -> Node {
    let cancel = drawn("button", &[("aria-keyshortcuts", "Escape")], &[("click", "__cancel")], vec![Node::Text("Cancel".to_string())]);
    let confirm = drawn("button", &[("class", "primary")], &[("click", "__confirm")], vec![Node::Text("Confirm".to_string())]);
    let actions = drawn("div", &[("class", "crow-confirm-actions")], &[], vec![cancel, confirm]);
    let question = drawn("p", &[], &[], vec![Node::Text(text.to_string())]);
    let boxed = drawn("div", &[("class", "crow-confirm-box")], &[], vec![question, actions]);
    let dialog = drawn("div", &[("aria-modal", "true"), ("class", "crow-confirm"), ("role", "dialog")], &[], vec![boxed]);
    tree::with_child(page, dialog)
}

/// Run a session's registered fetch[] sources once, so its first render has
/// their data.
async fn fetch_sources(state: &mut CrowLiveState, dev_events: &mut Vec<String>) {
    for source in &state.sources.clone() {
        let got = ask_source(source).await;
        arrive(state, source, got, dev_events);
    }
}

/// A source before its answer arrives: the table with no rows yet, in the
/// columns the program reads (so a render before the answer reads an
/// empty column, not a missing one), in the frame's own form.
fn not_yet(expected: &[(String, String, String)]) -> serde_json::Value {
    let names: Vec<String> = expected.iter().map(|(n, _, _)| n.clone()).collect();
    let kinds: Vec<String> = expected.iter().map(|(_, k, _)| k.clone()).collect();
    serde_json::to_value(crow_runtime::frames::empty_with(&names, &kinds)).unwrap_or(serde_json::Value::Null)
}

/// A source's URL as the session asks it: one written as a path of its
/// own (`fetch['/api/rows']`) is this server's.
fn resolved(url: &str) -> String {
    match crate::server::base_url() {
        Some(base) if url.starts_with('/') => format!("{}{}", base, url),
        _ => url.to_string(),
    }
}

/// What a source answers, as the session keeps it: the records as a frame
/// (the runtime's one conversion), held to the columns the program reads
/// (`DataSource::expected`, the lowering's uses), in the frame's own form,
/// as every frame fact is; or why there is none — no answer within a
/// reader's time (spec, Files, URLs and S3), a server's refusal, no JSON, a
/// column missing or of another kind. It reads no session, so a page's loop
/// goes on while a slow source answers.
async fn ask_source(source: &DataSource) -> Result<serde_json::Value, String> {
    let url = resolved(&source.url);
    let secs = std::time::Duration::from_secs;
    let answer = match reqwest::Client::builder().connect_timeout(secs(30)).timeout(secs(600)).build() {
        Ok(client) => client.get(&url).send().await,
        Err(e) => Err(e),
    };
    let answer = answer.map_err(|e| format!("no answer from {} — {}", url, e))?;
    // (a refusal whose body reads as rows had been taken for the data)
    if !answer.status().is_success() {
        return Err(format!("cannot read {}: the server answered {}", url, answer.status()));
    }
    let json = answer.json::<serde_json::Value>().await.map_err(|e| format!("{} did not answer JSON — {}", url, e))?;
    let names: Vec<String> = source.expected.iter().map(|(n, _, _)| n.clone()).collect();
    let kinds: Vec<String> = source.expected.iter().map(|(_, k, _)| k.clone()).collect();
    let hows: Vec<String> = source.expected.iter().map(|(_, _, h)| h.clone()).collect();
    let frame = crow_runtime::frame::of_records(&json).and_then(|f| crow_runtime::frames::expect(&f, &names, &kinds, &hows))?;
    serde_json::to_value(&frame).map_err(|e| e.to_string())
}

/// A source's answer, taken by the session: its rows are the fact's, or
/// what it did not answer stops the session where it arrives, with the
/// column, what it holds, what the program reads and the read that asked:
/// the reason in the log, the stop told to the reader, the same in both
/// modes.
fn arrive(state: &mut CrowLiveState, source: &DataSource, got: Result<serde_json::Value, String>, dev_events: &mut Vec<String>) {
    match got {
        Ok(rows) => state.set(&source.key, rows),
        Err(why) => log_stop(&state.stopped_by(&source.key, &why), dev_events),
    }
}

/// The handler a bound input's change asks to run once the change is
/// written (`then`: its `change = h`), as the page sends it.
fn then_of(text: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(text).ok()?.get("then")?.as_str().map(str::to_string)
}

/// A message from the page: the event, the value it carries, and the
/// click's number, when it is a click the page marked busy.
fn parse_event(text: &str) -> (String, Option<String>, Option<u64>) {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) => (v["event"].as_str().unwrap_or("unknown").to_string(), v["value"].as_str().map(|s| s.to_string()), v["seq"].as_u64()),
        Err(_) => (text.to_string(), None, None),
    }
}

/// The most a page may leave waiting behind its handler at work: what a
/// client sent meanwhile was kept without bound.
const MOST_WAITING: usize = 16 << 20;

/// What a page is refused, in the log: a socket's first hundred, so that one
/// client that sends on and on does not fill the disk.
fn log_refused(so_far: &mut usize, words: impl FnOnce() -> String) {
    const LOGGED: usize = 100;
    *so_far += 1;
    if *so_far <= LOGGED {
        eprintln!("crow live: {}", words());
    } else if *so_far == LOGGED + 1 {
        eprintln!("crow live: what else this page is refused is not logged");
    }
}

/// What a client sent, as the log shows it: on one line, and its start
/// alone (an event's name can hold lines of its own, and 4 MB).
fn sent_text(t: &str) -> String {
    let start: String = t.chars().take(80).flat_map(char::escape_debug).collect();
    if t.chars().nth(80).is_some() { format!("{}…", start) } else { start }
}

/// A bound input's value, kept in the variable's shape: a tiny transaction
/// of its own.
fn apply_field(state: &mut CrowLiveState, event: &str, value: Option<&str>) -> bool {
    let Some(key) = event.strip_prefix("__field:").or_else(|| event.strip_prefix("__select:")) else { return false };
    // the reader is the runtime's, whatever a page offers
    if key == READER || key.starts_with("__") {
        eprintln!("crow live: refused '{}' — no input writes it", sent_text(event));
        return true;
    }
    if let Some(val) = value {
        if let Some(v) = coerce_field_value(state.get(key).as_ref(), val) {
            state.set(key, v);
            state.acted += 1;
        }
    }
    true
}

/// A handler's stop as the session took it: its reason (`apply stopped:
/// no quote`), which the server's log keeps, and the id the reader is told
/// in its place (spec, The notice). A reason is the runtime's own words —
/// a database's error, a file's path — so it goes no further than the log,
/// as a failed route's does (Vijay, 2026-10-01).
#[derive(Debug, Clone, PartialEq)]
pub struct Stopped {
    pub reason: String,
    pub id: String,
}

impl Stopped {
    /// A stop, given its id.
    pub fn new(reason: String) -> Self {
        Stopped { reason, id: crate::core::response::failure_id() }
    }

    /// What the reader is told: that it stopped, that nothing changed — or
    /// that nobody knows, where the database never answered the commit — and
    /// the id the log has its reason under.
    pub fn told(&self) -> String {
        let (who, why) = stop_parts(&self.reason);
        let left = if why.starts_with(crow_runtime::txn::COMMIT_UNANSWERED) { "whether its writes landed is not known" } else { "nothing changed" };
        format!("{} stopped, and {} — {}{}", who.unwrap_or("it"), left, crate::core::response::LOG_HAS_WHY, self.id)
    }

    /// The server's log line, a failed route's form: `apply stopped
    /// [3f9a1c07]: no quote`.
    pub fn logged(&self) -> String {
        match stop_parts(&self.reason) {
            (Some(who), why) => format!("{} stopped [{}]: {}", who, self.id, why),
            (None, why) => format!("stopped [{}]: {}", self.id, why),
        }
    }
}

/// The handler a stop's reason names, and why it stopped (`apply stopped:
/// no quote`); no handler when the reason names none.
fn stop_parts(reason: &str) -> (Option<&str>, &str) {
    match reason.split_once(" stopped: ") {
        Some((who, why)) if !who.is_empty() && !who.contains(char::is_whitespace) => (Some(who), why),
        _ => (None, reason),
    }
}

/// A stop the session took: the server's log has its reason beside the id
/// the reader was told, and under `crow dev` the panel lists it with the
/// events its render answers.
fn log_stop(stopped: &Stopped, dev_events: &mut Vec<String>) {
    eprintln!("crow live: {}", stopped.logged());
    if dev_token().is_some() {
        dev_events.push(stopped.logged());
    }
}

/// Run a handler on its working copy as one event and one transaction:
/// its database writes commit with it, or roll back when it stopped, and a
/// commit the database refuses is a stop too. The copy comes back for the
/// session to commit.
fn run_handler<H>(copy: CrowLiveState, event: &str, value: Option<&str>, handle: &H) -> CrowLiveState
where
    H: Fn(&mut CrowLiveState, &str, Option<&str>),
{
    run_handler_at(copy, event, value, handle, crow_runtime::moments::clock())
}

/// `run_handler`, as one event that began at `moment` (a test's session
/// holds its own clock).
fn run_handler_at<H>(mut copy: CrowLiveState, event: &str, value: Option<&str>, handle: &H, moment: f64) -> CrowLiveState
where
    H: Fn(&mut CrowLiveState, &str, Option<&str>),
{
    let t0 = std::time::Instant::now();
    copy = as_one_event(copy, event, moment, |copy| handle(copy, event, value));
    if let Some(budget) = budget_ms() {
        let ms = t0.elapsed().as_millis();
        if ms > budget {
            eprintln!("crow live: handler '{}' took {}ms (budget {}ms)", event, ms, budget);
        }
    }
    copy
}

/// Run a handler, or a scheduled function, on its working copy as one event
/// and one transaction.
fn as_one_event(mut copy: CrowLiveState, name: &str, moment: f64, run: impl FnOnce(&mut CrowLiveState)) -> CrowLiveState {
    // (one that breaks off rolls back too: its transaction had stayed open
    // on its thread, and the database locked)
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            if std::thread::panicking() {
                let _ = crow_runtime::txn::finish(false);
            }
        }
    }
    let _open = Open;
    crow_runtime::txn::begin();
    crow_runtime::moments::at(moment, || run(&mut copy));
    if let Err(e) = crow_runtime::txn::finish(!copy.is_stopped()) {
        copy.stop(format!("{} stopped: {}", name, e));
    }
    copy.name_stop(name);
    copy
}

/// A running handler shows on the page: every element that offers it is
/// disabled and marked busy until it ends (session-layer-design.md §3.3).
/// A form whose `submit = h` runs is marked busy, and so is each button
/// that submits it: a form's button had looked dead for the seconds its
/// handler took (finchdash's Scan, Quote, Start session).
fn mark_running(node: CrowVNode, handler: &str) -> CrowVNode {
    mark_running_in(node, handler, false)
}

fn mark_running_in(node: CrowVNode, handler: &str, in_form: bool) -> CrowVNode {
    match node {
        CrowVNode::Element { tag, mut attrs, children } => {
            let submits = in_form && submits_its_form(&tag, &attrs);
            if submits || attrs.get("data-crow-click").map(|h| h == handler).unwrap_or(false) {
                attrs.insert("disabled".to_string(), String::new());
                attrs.insert("aria-busy".to_string(), "true".to_string());
            }
            let form = attrs.get("data-crow-submit").map(|h| h == handler).unwrap_or(false);
            if form {
                attrs.insert("aria-busy".to_string(), "true".to_string());
            }
            let children = children.into_iter().map(|c| mark_running_in(c, handler, in_form || form)).collect();
            CrowVNode::Element { tag, attrs, children }
        }
        CrowVNode::Raw(html) => {
            let needle = format!("data-crow-click=\"{}\"", handler);
            let form = format!("data-crow-submit=\"{}\"", handler);
            CrowVNode::Raw(html.replace(&needle, &format!("{} disabled aria-busy=\"true\"", needle)).replace(&form, &format!("{} aria-busy=\"true\"", form)))
        }
        // a shared node is marked only where it holds what is running
        CrowVNode::Shared(sh) => {
            let html = sh.html();
            if html.contains(&format!("data-crow-click=\"{}\"", handler)) || html.contains(&format!("data-crow-submit=\"{}\"", handler)) || (in_form && (html.contains("<button") || html.contains("type=\"submit\""))) {
                mark_running_in(sh.node().clone(), handler, in_form)
            } else {
                CrowVNode::Shared(sh)
            }
        }
        text => text,
    }
}

/// Whether an element inside a form submits it: a button of no type or
/// of type submit, or a submit input.
fn submits_its_form(tag: &str, attrs: &std::collections::HashMap<String, String>) -> bool {
    let ty = attrs.get("type").map(|t| t.to_ascii_lowercase());
    match tag {
        "button" => ty.as_deref().is_none_or(|t| t == "submit"),
        "input" => ty.as_deref() == Some("submit"),
        _ => false,
    }
}

/// Apply one message from the page if a render the session sent offered
/// it: a bound input's value, kept in the variable's shape, or a handler
/// run with the arguments the render froze. Returns whether state moved; a
/// refused event is logged and changes nothing.
#[cfg(test)]
fn apply_event<H>(state: &mut CrowLiveState, text: &str, offered: &[&Offers], handle: &H) -> (bool, Option<u64>)
where
    H: Fn(&mut CrowLiveState, &str, Option<&str>),
{
    let (event, value, seq) = parse_event(text);
    if !offered.iter().any(|o| o.allows(&event, value.as_deref())) {
        eprintln!("crow live: refused '{}' — the page did not offer it", sent_text(&event));
        return (false, seq);
    }
    let (event, value) = if apply_field(state, &event, value.as_deref()) {
        match then_of(text).filter(|h| offered.iter().any(|o| o.allows_then(&event, h))) {
            Some(h) => (h, None),
            None => return (true, seq),
        }
    } else {
        (event, value)
    };
    let copy = run_handler(state.working_copy(), &event, value.as_deref(), handle);
    if let Some(stopped) = state.commit(copy) {
        eprintln!("crow live: {}", stopped.logged());
    }
    (true, seq)
}

impl CrowLiveState {
    /// Create a new empty state.
    pub fn new() -> Self {
        Self {
            facts: Box::new(JsonFacts::default()),
            versions: HashMap::new(),
            acted: 0,
            tick: 0,
            derived: std::sync::Arc::new(std::sync::RwLock::new(HashMap::new())),
            sources: Vec::new(),
            later_tx: None,
            session_id: 0,
            mode: std::sync::atomic::AtomicU8::new(MODE_FRESH),
            handle: None,
            waker: None,
            tables_written: std::sync::Mutex::new(std::collections::HashSet::new()),
            view_stale: std::sync::Mutex::new(Vec::new()),
            deriving: std::sync::atomic::AtomicUsize::new(0),
            copy: false,
            local_tables: std::sync::Mutex::new(HashMap::new()),
            local_writes: std::sync::Mutex::new(Vec::new()),
            stopped: None,
            held: Vec::new(),
            notice: None,
            notice_read: std::sync::atomic::AtomicBool::new(false),
            base_versions: HashMap::new(),
            asking: None,
            signing: None,
            tables_drawn: std::sync::atomic::AtomicUsize::new(0),
            sorts_drawn: std::sync::atomic::AtomicUsize::new(0),
            views: std::sync::Mutex::new(views::ViewCache::default()),
            render_ms: 0.0,
            vnode_memo: std::sync::Mutex::new(tree::VnodeMemo::default()),
            offers_memo: std::sync::Mutex::new(OffersMemo::default()),
            drawn_tree: std::sync::Mutex::new(None),
            drawn: std::sync::atomic::AtomicBool::new(false),
            downloads: Vec::new(),
            mails: Vec::new(),
            app: false,
        }
    }

    /// A table this program wrote: derivations over it, in every session,
    /// are stale. This session's are part of the current event's answer;
    /// every other session whose page read one is woken to catch up.
    pub fn note_table_write(&self, table: &str) {
        self.note_write(crow_runtime::sql::WriteKeys { table: table.to_string(), known: vec![], changed: vec![], exact: false });
    }

    /// A write this program made, with what it says about the rows it
    /// touched (`crow_db::take_write_keys`): a derivation over a slice of
    /// the table that the write says it did not touch keeps its value.
    pub fn note_write(&self, keys: crow_runtime::sql::WriteKeys) {
        let v = next_version();
        let table = keys.table.clone();
        self.tables_written.lock().unwrap_or_else(|p| p.into_inner()).insert(table.clone());
        if self.copy {
            // the handler sees its own write at once; everyone else when it commits
            self.local_tables.lock().unwrap_or_else(|p| p.into_inner()).insert(table, v);
            self.local_writes.lock().unwrap_or_else(|p| p.into_inner()).push((v, keys));
        } else {
            log_write(v, keys);
            publish_table(&table, v, self.session_id);
        }
    }

    /// The files written on this thread since the last call, noted as the
    /// write they are to what a derivation reads (`file_writes`): a
    /// compiled handler's in a program that opens no database.
    pub fn note_file_writes(&self) {
        self.note_writes(file_writes());
    }

    /// Every write made on this thread since the last call, noted.
    pub fn note_writes(&self, writes: Vec<crow_runtime::sql::WriteKeys>) {
        for w in writes {
            self.note_write(w);
        }
    }

    /// A working copy for a handler: the session's facts to write, its
    /// derivation cache shared, its writes kept until `commit`.
    pub fn working_copy(&self) -> CrowLiveState {
        let mut copy = self.snapshot();
        copy.copy = true;
        copy.sources = self.sources.clone();
        copy.later_tx = self.later_tx.clone();
        copy.waker = None;
        copy.base_versions = self.versions.clone();
        copy
    }

    /// The handler ended: its writes land as one — its facts, the tables it
    /// wrote (every other reader of them is woken now), then its held
    /// effects in program order. A stopped handler lands nothing: the
    /// reader is told it stopped, with an id, as the session's notice, and
    /// the stop — its reason beside the id — is returned for the log.
    pub fn commit(&mut self, mut copy: CrowLiveState) -> Option<Stopped> {
        let stopped = copy.stopped.take().map(Stopped::new);
        self.commit_as(copy, stopped)
    }

    /// `commit`, of a copy whose stop has its id.
    fn commit_as(&mut self, copy: CrowLiveState, stopped: Option<Stopped>) -> Option<Stopped> {
        let tables: Vec<(String, u64)> = copy.local_tables.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
        // what each write said lands before its table's readers look again —
        // on a stop too: a store without transactions kept what it was given
        for (v, keys) in copy.local_writes.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            log_write(v, keys);
        }
        // a message the handler sent at once was sent, stop or not
        self.mails.extend(copy.mails);
        if let Some(stopped) = stopped {
            // its transactions rolled back, but a store without them
            // (ClickHouse) kept what it was given: its readers look again
            for (t, v) in tables {
                publish_table(&t, v, self.session_id);
            }
            self.notice = Some((stopped.told(), crow_runtime::moments::now()));
            return Some(stopped);
        }
        // the facts the handler changed land; the rest stay as they are now
        let mut moved = false;
        for key in copy.facts.names() {
            let version = copy.versions.get(&key).copied();
            if version.is_some() && version != copy.base_versions.get(&key).copied() {
                self.facts.copy_fact(&*copy.facts, &key);
                self.versions.insert(key, version.unwrap_or_default());
                moved = true;
            }
        }
        if moved {
            self.acted += 1;
        }
        for (t, v) in tables {
            self.tables_written.lock().unwrap_or_else(|p| p.into_inner()).insert(t.clone());
            publish_table(&t, v, self.session_id);
        }
        for effect in copy.held {
            match effect {
                // (with the moment it lands: work of over four seconds had
                // its notice faded before it was drawn)
                Held::Notice(text) => self.notice = Some((text, crow_runtime::moments::now())),
                Held::Later(name, f) => {
                    self.spawn_later(&name, f);
                }
                Held::Sign(record) => self.apply_sign(record),
                Held::Download(name, bytes) => self.downloads.push((name, bytes)),
                Held::Mail(mail, send) => {
                    let _ = self.deliver(mail, send, false);
                }
            }
        }
        None
    }

    /// What a `later` run, or an upload, sent the session lands: a run's
    /// writes and effects as a handler's do, nothing of one that stopped —
    /// and one asked for again while it ran runs once more, from here.
    fn land(&mut self, done: LaterDone, dev_events: &mut Vec<String>) {
        for (k, v) in done.delta {
            self.set(&k, v);
        }
        if let Some((copy, stopped)) = done.ran {
            // (no act of the reader's: a page that schedules its own work
            // each second does not show itself catching up each time)
            let acted = self.acted;
            if let Some(stopped) = self.commit_as(*copy, stopped)
                && dev_token().is_some()
            {
                dev_events.push(stopped.logged());
            }
            self.acted = acted;
        }
        if let Some((name, f)) = done.again {
            self.rerun_later(&name, f);
        }
    }

    /// What a scheduled run did past its page, which may be gone, or away
    /// for minutes, is done as the run ends: other pages look again at the
    /// tables it wrote, and, unless it stopped, its mail goes out. Returns
    /// what it scheduled.
    fn reach_out(&mut self) -> Vec<(String, fn(&mut CrowLiveState))> {
        for (v, keys) in self.local_writes.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            log_write(v, keys);
        }
        for (t, v) in self.local_tables.lock().unwrap_or_else(|p| p.into_inner()).drain() {
            publish_table(&t, v, self.session_id);
        }
        let mut scheduled = Vec::new();
        for effect in std::mem::take(&mut self.held) {
            match effect {
                _ if self.is_stopped() => {}
                Held::Mail(mail, send) => {
                    let _ = self.deliver(mail, send, false);
                }
                Held::Later(name, f) => scheduled.push((name, f)),
                of_the_page => self.held.push(of_the_page),
            }
        }
        scheduled
    }

    /// The page's signed-in reader: a map of strings, empty when nobody is.
    pub fn reader(&self) -> std::collections::BTreeMap<String, String> {
        match self.get(READER) {
            Some(serde_json::Value::Object(m)) => m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect(),
            _ => std::collections::BTreeMap::new(),
        }
    }

    /// `sign_in[record]`: the reader, from when the handler commits. A record
    /// too big for its cookie, or an app with no secret to seal it, stops
    /// the handler.
    pub fn sign_in(&mut self, record: &std::collections::BTreeMap<String, String>) {
        if let Err(e) = crow_runtime::signin::check(record).and_then(|_| signin::secret().map(|_| ())) {
            self.stop(e);
            return;
        }
        if self.copy {
            self.held.push(Held::Sign(Some(record.clone())));
        } else {
            self.apply_sign(Some(record.clone()));
        }
    }

    /// `download[value, name]`: hand the reader a file when the handler
    /// commits (the modes turn the value into its bytes: a frame's CSV, a
    /// string, a picked file's contents).
    pub fn download(&mut self, name: &str, bytes: Vec<u8>) {
        if self.copy {
            self.held.push(Held::Download(name.to_string(), bytes));
        } else {
            self.downloads.push((name.to_string(), bytes));
        }
    }

    /// `mail[mailer, to, subject, body]` whose answer the handler does not
    /// use: sent when the handler commits, on a thread of its own so the
    /// session never waits on the mail server, and not at all when it stops.
    pub fn mail(&mut self, mail: SentMail, send: MailSender) {
        if self.copy {
            self.held.push(Held::Mail(mail, send));
        } else {
            // a send that is not waited for says its failure in the log
            let _ = self.deliver(mail, send, false);
        }
    }

    /// `sent = mail[…]`: sent when asked, answering whether the server took it.
    pub fn mail_now(&mut self, mail: SentMail, send: MailSender) -> Result<(), String> {
        self.deliver(mail, send, true)
    }

    fn deliver(&mut self, mail: SentMail, send: MailSender, wait: bool) -> Result<(), String> {
        if under_test() {
            self.mails.push(mail);
            return Ok(());
        }
        if wait {
            return send();
        }
        let to = mail.to.clone();
        std::thread::spawn(move || {
            if let Err(e) = send() {
                eprintln!("crow live: mail to {} failed: {}", to, e);
            }
        });
        Ok(())
    }

    /// `sign_out[]`: nobody, from when the handler commits — and the sign-in
    /// ended everywhere it is held.
    pub fn sign_out(&mut self) {
        if self.copy {
            self.held.push(Held::Sign(None));
        } else {
            self.apply_sign(None);
        }
    }

    fn apply_sign(&mut self, record: Option<std::collections::BTreeMap<String, String>>) {
        let old = self.get(READER_SID).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        // a sign-in replaces the one before it, which ends — in every session
        // that holds it, woken now to find it gone
        if !old.is_empty() {
            signin::end(&old);
            wake_holders(&old, self.session_id);
        }
        match record {
            Some(r) => {
                let sid = crow_runtime::signin::random_hex(16).unwrap_or_default();
                match signin::seal(&r, &sid) {
                    Ok(cookie) => self.signing = Some(Some(cookie)),
                    Err(e) => eprintln!("crow live: the sign-in holds for this session only — its cookie could not be sealed: {}", e),
                }
                self.set_reader(r, sid);
            }
            None => {
                self.signing = Some(None);
                self.set_reader(std::collections::BTreeMap::new(), String::new());
            }
        }
    }

    /// `table[frame, page = n]` drawn: which paged table of this render it
    /// is, and the page the session is on (the writer clamps it to the
    /// frame).
    pub fn table_page(&self, size: usize, _rows: usize) -> crow_runtime::layout::Paging {
        let index = self.tables_drawn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let at = self.table_pages().get(&index).copied().unwrap_or(0);
        crow_runtime::layout::Paging { size, index, at }
    }

    /// The page each paged table is on, by its place among the render's.
    pub fn table_pages(&self) -> HashMap<usize, usize> {
        match self.get(PAGES) {
            Some(serde_json::Value::Object(m)) => m
                .iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_u64()? as usize)))
                .collect(),
            _ => HashMap::new(),
        }
    }

    /// A page's pager pressed: the table shows that page from now on.
    fn turn_page(&mut self, index: usize, at: usize) {
        let mut pages = match self.get(PAGES) {
            Some(serde_json::Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        pages.insert(index.to_string(), serde_json::json!(at));
        self.set(PAGES, serde_json::Value::Object(pages));
    }

    /// `table[frame, sort = true]` drawn: which sorted table of this render
    /// it is, and the column the session sorts it by.
    pub fn table_sort(&self) -> crow_runtime::layout::Sorting {
        let index = self.sorts_drawn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crow_runtime::layout::Sorting { index, by: self.table_sorts().remove(&index) }
    }

    /// The column each sorted table is sorted by, and whether descending, by
    /// its place among the render's.
    pub fn table_sorts(&self) -> HashMap<usize, (String, bool)> {
        match self.get(SORTS) {
            Some(serde_json::Value::Object(m)) => m
                .iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, serde_json::from_value::<(String, bool)>(v.clone()).ok()?)))
                .collect(),
            _ => HashMap::new(),
        }
    }

    /// A sorted table's header pressed: the rows follow its column,
    /// ascending, or descending when they already followed it ascending.
    fn sort_table(&mut self, index: usize, column: String) {
        let desc = matches!(self.table_sorts().get(&index), Some((c, false)) if *c == column);
        let mut sorts = match self.get(SORTS) {
            Some(serde_json::Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        sorts.insert(index.to_string(), serde_json::json!([column, desc]));
        self.set(SORTS, serde_json::Value::Object(sorts));
    }

    /// The reader this session holds, and the sign-in it came from.
    pub fn set_reader(&mut self, record: std::collections::BTreeMap<String, String>, sid: String) {
        if let Some(h) = &self.handle {
            *h.reader_sid.lock().unwrap_or_else(|p| p.into_inner()) = sid.clone();
        }
        self.set(READER, serde_json::json!(record));
        self.set(READER_SID, serde_json::json!(sid));
    }

    /// A sign-in signed out elsewhere: this session's reader is nobody now.
    /// Whether it was.
    fn drop_ended_sign_in(&mut self) -> bool {
        let sid = self.get(READER_SID).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        if signin::is_ended(&sid) {
            self.set_reader(std::collections::BTreeMap::new(), String::new());
            return true;
        }
        false
    }

    /// A handler that failed outright (a key its map lacks, a panic in the
    /// runtime) stopped: nothing it did landed, and the reader is told so,
    /// as a stop is told — the interpreter's page says the same. The stop
    /// is returned for the log.
    fn stopped_by(&mut self, handler: &str, why: &str) -> Stopped {
        let stopped = Stopped::new(format!("{} stopped: {}", handler, why));
        self.notice = Some((stopped.told(), crow_runtime::moments::now()));
        stopped
    }

    /// A stop's reason names its handler (`apply stopped: …`); one the
    /// runtime made without it — a download that could not be handed on, a
    /// sign-in refused — is named for the event that ran.
    pub fn name_stop(&mut self, event: &str) {
        if let Some(reason) = self.stopped.as_mut()
            && stop_parts(reason).0.is_none()
        {
            *reason = format!("{} stopped: {}", event, reason);
        }
    }

    /// The handler stops: nothing it did lands (core-design.md §2).
    pub fn stop(&mut self, reason: String) {
        if self.stopped.is_none() {
            self.stopped = Some(reason);
        }
    }

    /// Whether the handler has stopped — a helper that stopped stops its caller.
    pub fn is_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    /// `notice[text]`: tell the reader, when the handler commits.
    pub fn notice(&mut self, text: String) {
        if self.copy {
            self.held.push(Held::Notice(text));
        } else {
            self.notice = Some((text, crow_runtime::moments::now()));
        }
    }

    /// `notice` read by a view: the session's latest notice and the moment it
    /// landed (empty text and 0.0 before the first).
    pub fn notice_record(&self) -> (String, f64) {
        self.notice_read.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notice.clone().unwrap_or((String::new(), 0.0))
    }

    /// The same session for a background recompute: its facts as they are
    /// now, its cache shared, so what the recompute stores the page reads.
    fn snapshot(&self) -> CrowLiveState {
        CrowLiveState {
            facts: self.facts.box_clone(),
            versions: self.versions.clone(),
            acted: self.acted,
            tick: self.tick,
            derived: self.derived.clone(),
            sources: Vec::new(),
            later_tx: None,
            session_id: self.session_id,
            mode: std::sync::atomic::AtomicU8::new(MODE_FRESH),
            handle: None,
            waker: self.handle.as_ref().map(std::sync::Arc::downgrade),
            tables_written: std::sync::Mutex::new(std::collections::HashSet::new()),
            view_stale: std::sync::Mutex::new(Vec::new()),
            deriving: std::sync::atomic::AtomicUsize::new(0),
            copy: false,
            local_tables: std::sync::Mutex::new(HashMap::new()),
            local_writes: std::sync::Mutex::new(Vec::new()),
            stopped: None,
            held: Vec::new(),
            notice: None,
            notice_read: std::sync::atomic::AtomicBool::new(false),
            base_versions: HashMap::new(),
            asking: None,
            signing: None,
            tables_drawn: std::sync::atomic::AtomicUsize::new(0),
            sorts_drawn: std::sync::atomic::AtomicUsize::new(0),
            views: std::sync::Mutex::new(views::ViewCache::default()),
            render_ms: 0.0,
            vnode_memo: std::sync::Mutex::new(tree::VnodeMemo::default()),
            offers_memo: std::sync::Mutex::new(OffersMemo::default()),
            drawn_tree: std::sync::Mutex::new(None),
            drawn: std::sync::atomic::AtomicBool::new(false),
            downloads: Vec::new(),
            mails: Vec::new(),
            app: false,
        }
    }

    fn rendering(&self) -> bool {
        self.mode.load(std::sync::atomic::Ordering::SeqCst) == MODE_RENDER
    }

    /// Whether a view's element built now holds its bindings: in a served
    /// render (a node a handler builds, which a fact may keep, holds none).
    pub fn binding(&self) -> bool {
        self.rendering() && !self.copy && !self.app
    }

    /// A render begins: reads go ahead with what they have, and what they
    /// read is recorded for the wakes.
    pub fn begin_render(&self) {
        self.mode.store(MODE_RENDER, std::sync::atomic::Ordering::SeqCst);
        self.tables_drawn.store(0, std::sync::atomic::Ordering::SeqCst);
        self.sorts_drawn.store(0, std::sync::atomic::Ordering::SeqCst);
        self.notice_read.store(false, std::sync::atomic::Ordering::SeqCst);
        self.view_stale.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.views_begin();
        if let Some(h) = &self.handle {
            let mut reads = h.reads.lock().unwrap_or_else(|p| p.into_inner());
            reads.derives.clear();
            reads.tables.clear();
        }
    }

    /// The render is done: the event it answered is over, and the next
    /// read is a handler's or a recompute's.
    pub fn end_render(&self) {
        self.views_end();
        self.mode.store(MODE_FRESH, std::sync::atomic::Ordering::SeqCst);
        self.tables_written.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// Render `render` against this session as a page render does.
    pub fn render_with<R: Render + ?Sized>(&self, render: &R) -> Node {
        // a render is one event: every view and derivation in it reads one
        // moment, the event's it runs inside (a test's held clock), else now
        let moment = crow_runtime::moments::event_moment().unwrap_or_else(crow_runtime::moments::clock);
        crow_runtime::moments::at(moment, || {
            self.begin_render();
            let vnode = render.render(self);
            self.end_render();
            // a page that shows no notice of its own gets the runtime's toast
            let toast = match &self.notice {
                Some((text, at)) if !self.notice_read.load(std::sync::atomic::Ordering::SeqCst)
                    && !text.is_empty()
                    && crow_runtime::moments::now() - at < NOTICE_SECS => Some(text.clone()),
                _ => None,
            };
            // (the page a values turn starts from: one view's node alone)
            self.views_page(&vnode, toast.is_some() || self.asking.is_some());
            let vnode = match toast {
                Some(text) => with_toast(vnode, &text),
                None => vnode,
            };
            // a question a click asked is part of the page until answered
            match &self.asking {
                Some((_, _, text)) => with_dialog(vnode, text),
                None => vnode,
            }
        })
    }

    fn note_read(&self, spec: &'static DeriveSpec) {
        if !self.rendering() {
            return;
        }
        self.view_note_spec(spec);
        if let Some(h) = &self.handle {
            let mut reads = h.reads.lock().unwrap_or_else(|p| p.into_inner());
            reads.derives.insert(spec.name);
            reads.tables.extend(spec.tables.iter().copied());
        }
    }

    /// The view being rendered read a value still being recomputed.
    fn mark_stale(&self) {
        if let Some(top) = self.view_stale.lock().unwrap_or_else(|p| p.into_inner()).last_mut() {
            *top = true;
        }
    }

    /// A view starts rendering; the depth it returns closes it.
    pub fn view_enter(&self) -> usize {
        let mut stack = self.view_stale.lock().unwrap_or_else(|p| p.into_inner());
        stack.push(false);
        stack.len() - 1
    }

    /// A view's result: marked `data-crow-stale` when the view read a value
    /// still being recomputed, so the page can show it is catching up — a
    /// view that showed a value it read as it caught up (`error: loading`,
    /// a derivation with none yet) is marked too, so the harness renders it
    /// again when the value lands (it had been taken as settled).
    pub fn view_exit(&self, depth: usize, node: impl Into<Node>) -> Node {
        let node = node.into();
        let stale = {
            let mut stack = self.view_stale.lock().unwrap_or_else(|p| p.into_inner());
            let s = stack.get(depth).copied().unwrap_or(false);
            stack.truncate(depth);
            s
        };
        if stale { tree::stale(node) } else { node }
    }

    /// What this render's session holds of a table the view draws
    /// (`tree::table_state`): which paged table it is and its page, which
    /// sorted one and its order, counted as the render draws them.
    pub fn table_state(&self, kind: &str, options: &[(String, tree::Given)]) -> tree::TableState {
        tree::table_state(
            kind,
            options,
            || {
                let index = self.tables_drawn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                (index, self.table_pages().get(&index).copied().unwrap_or(0))
            },
            || {
                let index = self.sorts_drawn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                (index, self.table_sorts().remove(&index))
            },
        )
    }

    /// `running[x]` for a derivation: is a recompute of it in flight?
    pub fn derive_running(&self, name: &str) -> bool {
        let inflight = INFLIGHT.lock().unwrap_or_else(|p| p.into_inner());
        inflight.keys().any(|(holder, n)| *n == name && (*holder == 0 || *holder == self.session_id))
    }

    /// Run `refresh` for `spec` on a worker thread unless one is already
    /// computing it from the same inputs; one computing it from inputs that
    /// have since moved is stopped and replaced. A time tick alone replaces
    /// nothing, so a query slower than the tick still lands. Whoever reads
    /// the value is woken when it lands.
    fn schedule<T: Clone + Send + Sync + 'static>(&self, spec: &'static DeriveSpec, refresh: fn(&CrowLiveState) -> T, inputs: u64) {
        use std::sync::atomic::Ordering::SeqCst;
        let holder = if spec.shared { 0 } else { self.session_id };
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let mut inflight = INFLIGHT.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(job) = inflight.get(&(holder, spec.name)) {
                if job.inputs == inputs {
                    return;
                }
                job.flag.store(true, SeqCst);
            }
            inflight.insert((holder, spec.name), InFlightJob { flag: flag.clone(), inputs });
        }
        let snap = self.snapshot();
        // the recompute answers the render that asked for it, at its moment
        let moment = crow_runtime::moments::now();
        let job = move || {
            struct Done((u64, &'static str), std::sync::Arc<std::sync::atomic::AtomicBool>);
            impl Drop for Done {
                fn drop(&mut self) {
                    let mut inflight = INFLIGHT.lock().unwrap_or_else(|p| p.into_inner());
                    if inflight.get(&self.0).map(|j| std::sync::Arc::ptr_eq(&j.flag, &self.1)).unwrap_or(false) {
                        inflight.remove(&self.0);
                    }
                }
            }
            let done = Done((holder, spec.name), flag.clone());
            crow_runtime::cancel::with_flag(flag.clone(), || {
                crow_runtime::moments::at(moment, || {
                    let _ = refresh(&snap);
                })
            });
            let stopped = flag.load(SeqCst);
            drop(done);
            // a stopped recompute stored nothing; its replacement wakes the readers
            if stopped {
                return;
            }
            if spec.shared {
                wake_sessions(u64::MAX, |reads| reads.derives.contains(spec.name));
            } else if let Some(h) = snap.waker.as_ref().and_then(|w| w.upgrade()) {
                h.wake.notify_one();
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn_blocking(job);
            }
            Err(_) => {
                std::thread::spawn(job);
            }
        }
    }

    /// A render is a tick: derivations that read the clock, or external
    /// sources at fresh = 0, recompute once per tick. The counter is the
    /// app's, so a shared derivation computed by another session's render
    /// counts as this tick's.
    pub fn next_tick(&mut self) {
        self.tick = TICK.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    }

    /// Where a derivation's slot lives: this session, or the app.
    fn cache_for(&self, spec: &DeriveSpec) -> &std::sync::RwLock<HashMap<String, DerivedSlot>> {
        if spec.shared { &SHARED_DERIVED } else { &*self.derived }
    }

    /// The version of a derivation wherever it lives — 0 before its first
    /// computation. Locks are taken one at a time, never nested.
    fn derive_version(&self, name: &str) -> u64 {
        if let Some(v) = self.derived.read().unwrap_or_else(|p| p.into_inner()).get(name).map(|s| s.version) {
            return v;
        }
        SHARED_DERIVED.read().unwrap_or_else(|p| p.into_inner()).get(name).map(|s| s.version).unwrap_or(0)
    }

    /// Read a derivation (derive-design.md §3.3): the cached value while
    /// every input it saw is unchanged, else `compute` runs and the value
    /// is cached with the versions it was computed from. Equal scalars
    /// keep their version (early cutoff). Inputs that are derivations must
    /// be refreshed by the caller first, so their versions are current.
    pub fn derive<T: Clone + Send + Sync + 'static>(
        &self,
        spec: &'static DeriveSpec,
        compute: impl Fn(&CrowLiveState) -> T,
        equal: impl Fn(&T, &T) -> bool,
    ) -> T {
        match self.derive_with(spec, |s| Ok::<T, std::convert::Infallible>(compute(s)), equal) {
            Ok(v) => v,
            Err(never) => match never {},
        }
    }

    /// Run `f` as a derivation's own reading: bringing its inputs up to
    /// date, or computing its body. A derivation read inside it is the
    /// derivation's input, not a read of the view being rendered: a view
    /// that reads D depends on D's version, and what D reads moving with D's
    /// value the same moves nothing the view read (one-view-design.md §7,
    /// "Three faults a real app found"). Both modes call it: the compiled
    /// `__derive_*` around its inputs, the interpreter's `served_read`, and
    /// `compute_now` around every body.
    pub fn deriving<R>(&self, f: impl FnOnce() -> R) -> R {
        struct Out<'a>(&'a std::sync::atomic::AtomicUsize);
        impl Drop for Out<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        self.deriving.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _out = Out(&self.deriving);
        f()
    }

    /// Whether a derivation's own reading is under way (`deriving`).
    pub(crate) fn in_derivation(&self) -> bool {
        self.deriving.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// `derive` with a computation that can stop instead of answering (the
    /// interpreter's, whose stops are values): a stop is cached nowhere, and
    /// the readers waiting for it compute for themselves.
    pub fn derive_with<T: Clone + Send + Sync + 'static, E>(
        &self,
        spec: &'static DeriveSpec,
        compute: impl FnOnce(&CrowLiveState) -> Result<T, E>,
        equal: impl Fn(&T, &T) -> bool,
    ) -> Result<T, E> {
        self.note_read(spec);
        let inputs = self.inputs_now(spec);
        let out = match self.lookup::<T>(spec, &inputs) {
            Found::Fresh(v) => Ok(v),
            _ => self.compute_and_store(spec, inputs, compute, equal),
        };
        self.view_read_derive(spec.name);
        out
    }

    /// Read a derivation that reaches out — its read set includes a table or
    /// an external source (session-layer-design.md §3.4). A handler or a
    /// recompute gets the recomputed value. A render gets it only when the
    /// current event wrote a table the derivation reads; otherwise the
    /// render goes ahead with the last value — or `pending` before the
    /// first — while `refresh` recomputes it on a worker thread, and the
    /// page renders again when it lands.
    pub fn derive_bg<T: Clone + Send + Sync + 'static>(
        &self,
        spec: &'static DeriveSpec,
        compute: fn(&CrowLiveState) -> T,
        equal: fn(&T, &T) -> bool,
        pending: Option<fn() -> T>,
        refresh: fn(&CrowLiveState) -> T,
    ) -> T {
        let v = self.derive_bg_read(spec, compute, equal, pending, refresh);
        self.view_read_derive(spec.name);
        v
    }

    fn derive_bg_read<T: Clone + Send + Sync + 'static>(
        &self,
        spec: &'static DeriveSpec,
        compute: fn(&CrowLiveState) -> T,
        equal: fn(&T, &T) -> bool,
        pending: Option<fn() -> T>,
        refresh: fn(&CrowLiveState) -> T,
    ) -> T {
        self.note_read(spec);
        let inputs = self.inputs_now(spec);
        let found = self.lookup::<T>(spec, &inputs);
        if let Found::Fresh(v) = found {
            return v;
        }
        let own_write = || {
            let written = self.tables_written.lock().unwrap_or_else(|p| p.into_inner());
            spec.tables.iter().any(|t| written.contains(*t))
        };
        if self.rendering() && !own_write() {
            // the view shows it is catching up while it is behind something
            // the reader did — a value from before their last change, or
            // none yet. One behind only a moving clock is where a query
            // catching up with a playing clock always is: marked each tick,
            // the panes it feeds dimmed and brightened every second
            let waiting = match found {
                Found::Stale(v, acted_seen) => Some((v, acted_seen < self.acted)),
                _ => pending.map(|p| (p(), true)),
            };
            if let Some((v, behind)) = waiting {
                self.schedule(spec, refresh, inputs.signature());
                if behind {
                    self.mark_stale();
                }
                return v;
            }
        }
        match self.compute_and_store(spec, inputs, |s| Ok::<T, std::convert::Infallible>(compute(s)), equal) {
            Ok(v) => v,
            Err(never) => match never {},
        }
    }

    /// Where every input of `spec` stands now: facts in this session,
    /// tables app-wide, derivations wherever each one lives.
    fn inputs_now(&self, spec: &DeriveSpec) -> Inputs {
        let facts = spec.facts.iter()
            .map(|f| (*f, self.versions.get(*f).copied().unwrap_or(0))).collect();
        let tables = spec
            .tables
            .iter()
            .map(|t| {
                // a handler's own writes first: it reads what it wrote
                if self.copy {
                    let own = self.local_tables.lock().unwrap_or_else(|p| p.into_inner()).get(*t).copied();
                    if let Some(v) = own {
                        return (*t, v);
                    }
                }
                // a slice of the table: the newest write that may touch it
                let keyed = spec.keys.iter().find(|(kt, _, _)| kt == t).and_then(|(_, column, fact)| self.get(fact).map(|value| keyed_version(t, column, &value)));
                let v = keyed.unwrap_or_else(|| TABLE_VERSIONS.read().unwrap_or_else(|p| p.into_inner()).get(*t).copied().unwrap_or(0));
                (*t, v)
            })
            .collect();
        let derives = spec.derives.iter().filter(|d| **d != spec.name)
            .map(|d| (*d, self.derive_version(d))).collect();
        Inputs { facts, tables, derives, now: crow_runtime::moments::now() }
    }

    /// The cached value, and whether every input it saw is where it is now.
    fn lookup<T: Clone + 'static>(&self, spec: &DeriveSpec, inputs: &Inputs) -> Found<T> {
        // a shared slot computed during a later render than this session's
        // is as fresh as this tick; the app's own read (a route's) is a
        // moment of its own, so what moves with the clock, or is as fresh as
        // the loop, is computed for it
        let fresh_tick = |seen: u64| !self.app && if spec.shared { seen >= self.tick } else { seen == self.tick };
        let same = |seen: &[(&'static str, u64)], now: &[(&'static str, u64)]| now.iter()
            .all(|(n, v)| seen.iter().find(|(m, _)| m == n).map(|(_, s)| s == v).unwrap_or(false));
        // decided under the lock, which every reader of the app's value
        // takes; the value is copied after it is let go
        let (value, valid, acted_seen) = {
            let cache = self.cache_for(spec).read().unwrap_or_else(|p| p.into_inner());
            let Some(slot) = cache.get(spec.name) else { return Found::Missing };
            let valid = same(&slot.facts_seen, &inputs.facts)
                && same(&slot.derives_seen, &inputs.derives)
                && same(&slot.tables_seen, &inputs.tables)
                && (!spec.now || fresh_tick(slot.tick_seen))
                && (!spec.external || if spec.fresh > 0.0 { inputs.now - slot.computed_at <= spec.fresh } else { fresh_tick(slot.tick_seen) });
            (slot.value.clone(), valid, slot.acted_seen)
        };
        let Some(v) = value.downcast_ref::<T>() else { return Found::Missing };
        if valid { Found::Fresh(v.clone()) } else { Found::Stale(v.clone(), acted_seen) }
    }

    /// Compute the derivation and cache it with the inputs it saw — once
    /// for the readers of a shared one arriving together: a reader that
    /// finds it being computed from the inputs it sees waits for that value.
    fn compute_and_store<T: Clone + Send + Sync + 'static, E>(
        &self,
        spec: &DeriveSpec,
        inputs: Inputs,
        compute: impl FnOnce(&CrowLiveState) -> Result<T, E>,
        equal: impl Fn(&T, &T) -> bool,
    ) -> Result<T, E> {
        if !spec.shared {
            return self.compute_now(spec, inputs, compute, equal);
        }
        let signature = inputs.signature();
        let (flight, leads) = {
            let mut flights = FLIGHTS.lock().unwrap_or_else(|p| p.into_inner());
            match flights.get(spec.name) {
                Some(f) if f.inputs == signature => (f.clone(), false),
                _ => {
                    let f = std::sync::Arc::new(Flight { inputs: signature, landed: std::sync::Mutex::new(None), done: std::sync::Condvar::new() });
                    flights.insert(spec.name, f.clone());
                    (f, true)
                }
            }
        };
        if !leads {
            let landed = {
                let mut landed = flight.landed.lock().unwrap_or_else(|p| p.into_inner());
                while landed.is_none() {
                    landed = flight.done.wait(landed).unwrap_or_else(|p| p.into_inner());
                }
                landed.clone().flatten()
            };
            if let Some(v) = landed.as_ref().and_then(|v| v.downcast_ref::<T>()) {
                return Ok(v.clone());
            }
            // the computation stopped: this reader computes for itself
            return self.compute_now(spec, inputs, compute, equal);
        }
        let mut landing = Landing { name: spec.name, flight: &flight, value: None };
        let r = self.compute_now(spec, inputs, compute, equal);
        if let Ok(v) = &r
            && !crow_runtime::cancel::current_stopped()
        {
            landing.value = Some(std::sync::Arc::new(v.clone()));
        }
        drop(landing);
        r
    }

    /// Compute the derivation here and cache it with the inputs it saw.
    /// Equal scalars keep their version (early cutoff); a computation that
    /// started before the one already cached never replaces it.
    fn compute_now<T: Clone + Send + Sync + 'static, E>(
        &self,
        spec: &DeriveSpec,
        inputs: Inputs,
        compute: impl FnOnce(&CrowLiveState) -> Result<T, E>,
        equal: impl Fn(&T, &T) -> bool,
    ) -> Result<T, E> {
        let stamp = STAMP.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if dev_token().is_some() {
            let name = spec.name.split_once('#').map_or(spec.name, |(_, n)| n).to_string();
            *crow_runtime::lock(&COMPUTED).entry(self.session_id).or_default().entry(name).or_insert(0) += 1;
        }
        let value = self.deriving(|| compute(self))?;
        // a recompute stopped under its query answers nobody: its value
        // (the query's "cancelled") is never cached
        if crow_runtime::cancel::current_stopped() {
            return Ok(value);
        }
        let mut cache = self.cache_for(spec).write().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = cache.get(spec.name) {
            if slot.stamp > stamp {
                return Ok(value);
            }
        }
        let (old_version, changed) = match cache.get(spec.name) {
            Some(slot) => (slot.version, !slot.value.downcast_ref::<T>().map(|old| equal(old, &value)).unwrap_or(false)),
            None => (0, true),
        };
        if changed {
            DERIVE_MOVES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        cache.insert(spec.name.to_string(), DerivedSlot {
            value: std::sync::Arc::new(value.clone()),
            version: if changed { old_version + 1 } else { old_version },
            facts_seen: inputs.facts,
            derives_seen: inputs.derives,
            tables_seen: inputs.tables,
            // the app's read counts for the render under way: a session at
            // this tick takes it as its own
            tick_seen: if self.app { TICK.load(std::sync::atomic::Ordering::SeqCst) } else { self.tick },
            computed_at: inputs.now,
            stamp,
            acted_seen: if spec.shared { u64::MAX } else { self.acted },
        });
        Ok(value)
    }

    /// Schedule a background fn for this session, coalesced (spec §15): the
    /// fn runs against a working copy of the state on its own thread, and
    /// the copy is sent back to the live loop, which lands it as it lands a
    /// handler's and re-renders — state never mutates concurrently. Asked
    /// for again while it runs, it runs once more when it ends, from the
    /// state as it then stands, however many ask meanwhile (a schedule
    /// skipped in flight had left a page with the earlier run's answer,
    /// where the interpreter, running each inline, showed the latest).
    pub fn spawn_later(&mut self, name: &str, f: fn(&mut CrowLiveState)) -> bool {
        // a handler's schedule waits for its commit, and a stop drops it
        if self.copy {
            self.held.push(Held::Later(name.to_string(), f));
        } else {
            self.start_later(name, f);
        }
        true
    }

    fn start_later(&self, name: &str, f: fn(&mut CrowLiveState)) {
        let key = format!("{}:{}", self.session_id, name);
        {
            let mut reg = crow_runtime::lock(later_registry());
            if reg.contains(&key) {
                crow_runtime::lock(later_pending()).insert(key);
                return;
            }
            reg.insert(key.clone());
        }
        self.run_later(key, name.to_string(), f);
    }

    /// The run a schedule asked for again starts, from the loop's state as
    /// it stands once the last run's writes landed (its key still in
    /// flight).
    pub fn rerun_later(&mut self, name: &str, f: fn(&mut CrowLiveState)) {
        let key = format!("{}:{}", self.session_id, name);
        crow_runtime::lock(later_registry()).insert(key.clone());
        self.run_later(key, name.to_string(), f);
    }

    /// One run of a schedule, on a thread of its own, its stack as deep as a
    /// handler's: one event and one transaction, on a working copy, as a
    /// handler is. Its copy is sent before its key leaves the registry, so a
    /// reader that sees it no longer running has its writes (the harness's
    /// settle); a run asked for again meanwhile stays in flight and asks the
    /// loop for the next one.
    fn run_later(&self, key: String, name: String, f: fn(&mut CrowLiveState)) {
        // (what was asked of a run is let go with it, however it ends)
        struct InFlight(Option<String>);
        impl Drop for InFlight {
            fn drop(&mut self) {
                if let Some(k) = self.0.take() {
                    let mut reg = crow_runtime::lock(later_registry());
                    crow_runtime::lock(later_pending()).remove(&k);
                    reg.remove(&k);
                }
            }
        }
        let mut guard = InFlight(Some(key));
        let mut copy = self.working_copy();
        // (its derivations are its own: the page renders meanwhile)
        copy.derived = std::sync::Arc::new(std::sync::RwLock::new(self.derived.read().unwrap_or_else(|p| p.into_inner()).clone()));
        let tx = self.later_tx.clone();
        let thread = std::thread::Builder::new().name("crow-later".to_string()).stack_size(crow_runtime::stops::STACK);
        let started = thread.spawn(move || {
            let run = || as_one_event(copy, &name, crow_runtime::moments::clock(), f);
            let mut ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|p| {
                // (one that failed outright stopped)
                let why = crow_runtime::stops::panic_words(p.as_ref());
                CrowLiveState { stopped: Some(format!("{} stopped: {}", name, why)), ..CrowLiveState::new() }
            });
            let scheduled = ran.reach_out();
            let next = (!scheduled.is_empty()).then(|| ran.working_copy());
            let stopped = ran.stopped.take().map(Stopped::new);
            if let Some(stopped) = &stopped {
                eprintln!("crow live: {}", stopped.logged());
            }
            // (a page that is gone takes nothing, and what the run scheduled is
            // not begun: two that schedule each other had run for ever)
            let landed = tx.as_ref().is_none_or(|tx| tx.send(LaterDone { ran: Some((Box::new(ran), stopped)), ..LaterDone::default() }).is_ok());
            for (n, g) in scheduled.into_iter().filter(|_| landed) {
                next.iter().for_each(|from| from.start_later(&n, g));
            }
            let (Some(tx), Some(k)) = (tx, guard.0.take()) else { return };
            let again = {
                let mut reg = crow_runtime::lock(later_registry());
                let asked = crow_runtime::lock(later_pending()).remove(&k);
                if !asked {
                    reg.remove(&k);
                }
                asked
            };
            if again && tx.send(LaterDone { again: Some((name, f)), ..LaterDone::default() }).is_err() {
                // (the page's loop is gone: nothing will run it again)
                crow_runtime::lock(later_registry()).remove(&k);
            }
        });
        if let Err(e) = started {
            eprintln!("crow live: a schedule could not start — {}", e);
        }
    }

    /// Is a later[] schedule for this session still in flight?
    pub fn later_running(&self, name: &str) -> bool {
        crow_runtime::lock(later_registry()).contains(&format!("{}:{}", self.session_id, name))
    }

    /// A fact (or one of the runtime's own keys) as JSON.
    pub fn get(&self, key: &str) -> Option<serde_json::Value> {
        self.facts.get_json(key)
    }

    /// Whether there is a fact (or a runtime key) of this name.
    pub fn has(&self, key: &str) -> bool {
        self.facts.has(key)
    }

    /// Set a fact from JSON. Its version bumps only when the value changed,
    /// so a derivation recomputes when a fact it reads actually moved — a
    /// handler that rewrites a fact to the same value costs nothing
    /// downstream. A value the fact cannot hold changes nothing.
    pub fn set(&mut self, key: &str, value: serde_json::Value) {
        self.set_held(key, value);
    }

    /// `set`, answering whether the fact holds a value of this kind.
    fn set_held(&mut self, key: &str, value: serde_json::Value) -> bool {
        let changed = self.facts.get_json(key).as_ref() != Some(&value);
        let holds = self.facts.set_json(key, value);
        if holds && changed {
            self.versions.insert(key.to_string(), next_version());
        }
        holds
    }

    /// A fact the program wrote in place moved: its version bumps, as
    /// `set`'s does for a value that changed.
    pub fn touch(&mut self, key: &str) {
        self.versions.insert(key.to_string(), next_version());
    }

    /// The session's facts, as the program's code reads them in place.
    pub fn facts(&self) -> &dyn Facts {
        &*self.facts
    }

    /// The session's facts, as the program's code writes them in place
    /// (each write followed by `touch` when the value moved).
    pub fn facts_mut(&mut self) -> &mut dyn Facts {
        &mut *self.facts
    }

    /// The program's own store for its facts, taking what the state holds
    /// already (a compiled page program installs its struct as it starts).
    pub fn install_facts(&mut self, mut facts: Box<dyn Facts>) {
        for name in self.facts.names() {
            if let Some(v) = self.facts.get_json(&name) {
                facts.set_json(&name, v);
            }
        }
        self.facts = facts;
    }

    /// Every fact as JSON, by name: the edges (a kept session, the dev
    /// panel, the harness).
    pub fn facts_map(&self) -> HashMap<String, serde_json::Value> {
        facts_map(&*self.facts)
    }

    /// Get an i64 from state, with default.
    pub fn get_i64(&self, key: &str, default: i64) -> i64 {
        self.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
    }

    /// Get a string from state, with default.
    pub fn get_str(&self, key: &str, default: &str) -> String {
        self.get(key).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| default.to_string())
    }

    /// Get an f64 from state, with default.
    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.get(key).and_then(|v| v.as_f64()).unwrap_or(default)
    }

    /// A moment from state, with default (stored as its instant and offset).
    pub fn get_moment(&self, key: &str, default: crow_runtime::moments::Moment) -> crow_runtime::moments::Moment {
        self.get(key).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(default)
    }

    /// Get a bool from state, with default.
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
    }

    /// Register a one-time fetch: `fetch[url]` → stores result under `key`,
    /// held to the columns the program reads (`expected`).
    pub fn register_fetch(&mut self, key: &str, url: &str, expected: Vec<(String, String, String)>) {
        self.set(key, not_yet(&expected));
        self.sources.push(DataSource {
            url: url.to_string(),
            key: key.to_string(),
            interval_secs: None,
            expected,
        });
    }

    /// Register a polling fetch: `poll[url, secs]` → stores result under `key`, refetches every `secs`.
    pub fn register_poll(&mut self, key: &str, url: &str, interval_secs: u64, expected: Vec<(String, String, String)>) {
        self.set(key, not_yet(&expected));
        self.sources.push(DataSource {
            url: url.to_string(),
            key: key.to_string(),
            interval_secs: Some(interval_secs),
            expected,
        });
    }
}

impl Clone for CrowLiveState {
    /// A copy with a cache of its own: a new session from the app's initial
    /// state.
    fn clone(&self) -> Self {
        Self {
            facts: self.facts.box_clone(),
            versions: self.versions.clone(),
            acted: self.acted,
            tick: self.tick,
            derived: std::sync::Arc::new(std::sync::RwLock::new(self.derived.read().unwrap_or_else(|p| p.into_inner()).clone())),
            sources: self.sources.clone(),
            later_tx: self.later_tx.clone(),
            session_id: self.session_id,
            mode: std::sync::atomic::AtomicU8::new(MODE_FRESH),
            handle: self.handle.clone(),
            waker: self.waker.clone(),
            tables_written: std::sync::Mutex::new(std::collections::HashSet::new()),
            view_stale: std::sync::Mutex::new(Vec::new()),
            deriving: std::sync::atomic::AtomicUsize::new(0),
            copy: false,
            local_tables: std::sync::Mutex::new(HashMap::new()),
            local_writes: std::sync::Mutex::new(Vec::new()),
            stopped: None,
            held: Vec::new(),
            notice: None,
            notice_read: std::sync::atomic::AtomicBool::new(false),
            base_versions: HashMap::new(),
            asking: None,
            signing: None,
            tables_drawn: std::sync::atomic::AtomicUsize::new(0),
            sorts_drawn: std::sync::atomic::AtomicUsize::new(0),
            views: std::sync::Mutex::new(views::ViewCache::default()),
            render_ms: 0.0,
            vnode_memo: std::sync::Mutex::new(tree::VnodeMemo::default()),
            offers_memo: std::sync::Mutex::new(OffersMemo::default()),
            drawn_tree: std::sync::Mutex::new(None),
            drawn: std::sync::atomic::AtomicBool::new(false),
            downloads: Vec::new(),
            mails: Vec::new(),
            app: false,
        }
    }
}

impl Default for CrowLiveState {
    fn default() -> Self {
        Self::new()
    }
}

/// Generate the LiveView client-side JavaScript runtime.
/// Handles the WebSocket connection, applying a render's changes (or the
/// whole page), and event delegation.
pub fn live_js(ws_path: &str) -> String {
    live_js_for(ws_path, "")
}

/// The client for a page whose session waits under `page_token`: the tab
/// keeps the token of its session (`sessionStorage`), replaced at every
/// connect, and brings it back when it reconnects or reloads.
pub fn live_js_for(ws_path: &str, page_token: &str) -> String {
    page_js(None, ws_path, page_token)
}

/// The client for a page. With `ws_base`, the page's socket is its own
/// path after the base (`/_ws` + `/card/7`), taken from the tab's address
/// at each connect, so a page whose address moved reconnects at the new one.
fn page_js(ws_base: Option<&str>, ws_path: &str, page_token: &str) -> String {
    let socket_path = match ws_base {
        Some(base) => format!("'{}' + location.pathname", base),
        None => format!("'{}'", ws_path),
    };
    format!(r#"<script>
(function() {{
  var ws, reconDelay = 100, seq = 0, busy = [], first = true;
  // what the page told the server of each bound input: the number of its
  // last message, and the value it carried; and the highest number the
  // server has answered (it applies messages in the order they came)
  var sentAt = {{}}, said = {{}}, acked = 0;
  var pageToken = '{page_token}';
  // the tab's session is kept under its address's path
  function key() {{ return 'crow-session:' + location.pathname; }}
  // a page a link or a typed address opened starts from that address: its
  // first socket brings the page's session, not the tab's; a reload, the
  // back button and every reconnect bring the tab's own
  var navigated = false;
  try {{ var nav = performance.getEntriesByType('navigation')[0]; navigated = !!nav && nav.type === 'navigate'; }} catch (e) {{}}
  function tabToken() {{
    if (first && navigated) return '';
    try {{ return sessionStorage.getItem(key()) || ''; }} catch (e) {{ return ''; }}
  }}
  function wsUrl() {{
    var q = [], t = tabToken();
    first = false;
    if (t) q.push('t=' + t);
    if (pageToken) q.push('p=' + pageToken);
    // the address's query, which a fresh session starts from
    if (location.search.length > 1) q.push('q=' + encodeURIComponent(location.search.slice(1)));
    var path = {socket_path};
    return location.origin.replace('http','ws') + path + (q.length ? (path.indexOf('?') >= 0 ? '&' : '?') + q.join('&') : '');
  }}

  // A click is marked busy the moment it is made and stays marked until
  // the server's answer to it arrives: every click carries a number, every
  // answer the last number it applied.
  function answered(n) {{
    busy = busy.filter(function(b) {{
      if (b.n <= n) {{ b.el.removeAttribute('data-crow-busy'); return false; }}
      return true;
    }});
  }}
  function remark() {{
    for (var i = 0; i < busy.length; i++) busy[i].el.setAttribute('data-crow-busy', '');
  }}

  // While the socket is down the page says so and takes no input: a click
  // it could not deliver is never silently dropped. On reconnect the server
  // sends the session's render first, so the page never keeps showing what
  // the server no longer holds.
  function offline(on) {{
    var r = document.documentElement;
    if (on) r.setAttribute('data-crow-offline', ''); else r.removeAttribute('data-crow-offline');
    // no input from the keyboard either, and a screen reader is told
    var root = document.getElementById('crow-root');
    if (root) root.inert = on;
    var s = document.getElementById('crow-status');
    if (!s && document.body) {{
      s = document.createElement('div');
      s.id = 'crow-status';
      s.setAttribute('role', 'status');
      s.className = 'crow-sr';
      document.body.appendChild(s);
    }}
    if (s) s.textContent = on ? 'reconnecting\u2026' : '';
  }}
  function send(msg) {{
    if (ws && ws.readyState === 1) {{ ws.send(JSON.stringify(msg)); return true; }}
    offline(true);
    return false;
  }}

  // the head a render placed: its title, and its metas in place of the
  // last render's
  function applyHead(head) {{
    if (document.title !== head.title) document.title = head.title;
    var old = document.head.querySelectorAll('meta[data-crow-head]');
    for (var i = 0; i < old.length; i++) old[i].remove();
    (head.meta || []).forEach(function(attrs) {{
      var m = document.createElement('meta');
      m.setAttribute('data-crow-head', '');
      for (var k in attrs) m.setAttribute(k, attrs[k]);
      document.head.appendChild(m);
    }});
  }}

  function connect() {{
    ws = new WebSocket(wsUrl());
    ws.onopen = function() {{ reconDelay = 100; acked = seq; offline(false); answered(Infinity); if (window.crowDev) window.crowDev.open(); }};
    ws.onclose = function() {{
      offline(true);
      setTimeout(connect, Math.min(reconDelay, 5000));
      reconDelay *= 2;
    }};
    ws.onmessage = function(e) {{
      var msg = JSON.parse(e.data);
      if (msg.ack > acked) acked = msg.ack;
      if (msg.type === 'dev') {{ if (window.crowDev) window.crowDev.message(msg); return; }}
      if (msg.head) applyHead(msg.head);
      if (msg.type === 'head') return;
      if (msg.type === 'session') {{
        try {{ sessionStorage.setItem(key(), msg.token); }} catch (err) {{}}
        return;
      }}
      if (msg.type === 'upload') {{
        // the ticket for a file picked a moment ago: send it by it
        var f = picked[msg.field];
        delete picked[msg.field];
        if (f) fetch(msg.url, {{method: 'POST', body: f, credentials: 'same-origin'}});
        return;
      }}
      if (msg.type === 'download') {{
        // a file a handler handed the reader, saved under its name
        var link = document.createElement('a');
        link.href = msg.url;
        link.download = msg.name;
        document.body.appendChild(link);
        link.click();
        link.remove();
        return;
      }}
      if (msg.type === 'sign') {{
        // the cookie a sign-in (or sign-out) set, traded for its ticket
        fetch(msg.url, {{method: 'POST', credentials: 'same-origin'}});
        return;
      }}
      if (msg.type === 'url') {{
        var target = (msg.path || location.pathname) + (msg.query ? '?' + msg.query : '') + location.hash;
        if (target !== location.pathname + location.search + location.hash) {{
          // the tab's session moves with its address
          var before = key(), token = '';
          try {{ token = sessionStorage.getItem(before) || ''; }} catch (err) {{}}
          history.replaceState(null, '', target);
          if (token && key() !== before) {{
            try {{ sessionStorage.removeItem(before); sessionStorage.setItem(key(), token); }} catch (err) {{}}
          }}
        }}
        return;
      }}

      if (msg.type === 'html') {{
        // the whole page, morphed into place
        var root = document.getElementById('crow-root');
        if (root) {{
          var tmp = document.createElement('div');
          tmp.innerHTML = msg.html;
          morphChildren(root, tmp);
        }}
        resyncing = false;
      }} else if (msg.type === 'values' && !resyncing) {{
        // the bound places a turn set, no view run: each a text, or an
        // element's attributes; one that does not fit asks for the page
        var ok = true;
        for (var i = 0; ok && i < msg.set.length; i++) {{
          var v = msg.set[i];
          ok = applyChange(v.length === 4 ? {{op: 'attrs', path: v[0], tag: v[1], set: v[2], remove: v[3]}} : {{op: 'text', path: v[0], text: v[1], 'in': v[2]}});
        }}
        if (!ok) {{ resyncing = true; send({{event: '__resync'}}); }}
      }} else if (msg.type === 'patches' && !resyncing) {{
        // what changed; a change that does not fit this page, or would take
        // away the field being typed in, asks for the whole page instead
        var ok = !msg.patches.some(disturbs);
        for (var i = 0; ok && i < msg.patches.length; i++) ok = applyChange(msg.patches[i]);
        if (!ok) {{ resyncing = true; send({{event: '__resync'}}); }}
      }}
      if (msg.ack) answered(msg.ack);
      remark();
      widgets();
      dialogs();
    }};
  }}

  // Morph the live DOM into the server's render in place: nodes keep their
  // identity, so focus, caret and scroll survive a render. Children with an
  // id are matched by id — a keyed row moves instead of being rewritten —
  // and the rest by position.
  function morphChildren(target, source) {{
    var focused = document.activeElement;
    var focusKey = focused ? (focused.getAttribute('data-crow-input') || focused.getAttribute('data-crow-change')) : null;
    var draft = focusKey && focused.type !== 'radio' && focused.type !== 'checkbox'
      ? {{ value: focused.value, start: focused.selectionStart, end: focused.selectionEnd }} : null;
    // (what the server's last render put there, before this one moves it)
    var prior = draft ? shown(focused) : null;
    morphKids(target, source);
    // the input being typed in keeps its draft, even when its node moved,
    // unless the program set it another value (`programSet`); every other bound
    // input took the value the server rendered
    if (focusKey) {{
      var el = document.activeElement;
      var mine = el && (el.getAttribute('data-crow-input') === focusKey || el.getAttribute('data-crow-change') === focusKey);
      if (!mine) {{
        el = target.querySelector('[data-crow-input="' + focusKey + '"],[data-crow-change="' + focusKey + '"]');
        if (el) el.focus();
      }}
      if (el && draft) {{
        if (programSet(focusKey, draft.value, prior, shown(el))) {{
          if (el.value !== shown(el)) put(el, shown(el));
          else if (!mine) try {{ el.setSelectionRange(draft.start, draft.end); }} catch(e) {{}}
        }} else {{
          if (el.value !== draft.value) el.value = draft.value;
          try {{ el.setSelectionRange(draft.start, draft.end); }} catch(e) {{}}
        }}
      }}
    }}
  }}
  // A bound input's key: the event its typing or its choice sends.
  function bindKey(el) {{
    return el && el.getAttribute ? (el.getAttribute('data-crow-input') || el.getAttribute('data-crow-change')) : null;
  }}
  // What the server's last render put in a control: its attributes and
  // options, which the reader's typing does not move.
  function shown(el) {{
    if (el.tagName === 'SELECT') {{
      var o = el.querySelector('option[selected]') || el.options[0];
      return o ? o.value : '';
    }}
    return el.defaultValue;
  }}
  // A control before a change reaches it: what the last render put there
  // and what it holds (an option's is its select's).
  function before(el) {{
    if (el && el.tagName === 'OPTION') el = el.parentNode;
    return el && /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) ? {{ prior: shown(el), held: el.value }} : null;
  }}
  // Whether the value the server sent a bound input with the focus is the
  // program's, which the page shows: the server has answered every message
  // the page sent for that input (else it may be an echo of typing still on
  // its way), the value moved from what the last render put there (`prior`;
  // a render that left it alone says nothing of it), and the reader typed
  // nothing the server was not sent (the input holds what the last render
  // put there or what the page last sent).
  function programSet(k, held, prior, next) {{
    return !!k && !(sentAt[k] > acked) && next !== prior && (held === prior || (k in said && held === said[k]));
  }}
  // a control takes the value the server sent: any but the one with the
  // focus, and that one when the value is the program's
  function takes(el, was) {{
    return el !== document.activeElement || (!!was && programSet(bindKey(el), was.held, was.prior, shown(el)));
  }}
  // the value a control takes; where it replaces what the reader sees in
  // the focused one, the caret goes to its end
  function put(el, v) {{
    if (el.value === v) return;
    el.value = v;
    if (el !== document.activeElement) return;
    try {{ el.setSelectionRange(v.length, v.length); }} catch(e) {{}}
  }}
  function sameKind(a, b) {{
    return a.nodeType === b.nodeType && (a.nodeType !== 1 || a.tagName === b.tagName);
  }}
  // a child's key: its `key` (an element's `key = …`), else its id
  function kid(c) {{
    if (c.nodeType !== 1) return null;
    var k = c.getAttribute('key');
    return k !== null ? 'k:' + k : (c.id ? '#' + c.id : null);
  }}
  function morphKids(from, to) {{
    var byId = {{}}, wanted = {{}}, c, k;
    for (c = to.firstChild; c; c = c.nextSibling) if ((k = kid(c))) wanted[k] = true;
    for (c = from.firstChild; c; c = c.nextSibling) if ((k = kid(c))) byId[k] = c;
    var cur = from.firstChild;
    for (var n = to.firstChild; n; n = n.nextSibling) {{
      // a keyed child the new render dropped goes now, so its unkeyed
      // neighbours still line up by position
      while (cur && kid(cur) && !wanted[kid(cur)]) {{
        var gone = cur; cur = cur.nextSibling; from.removeChild(gone);
      }}
      var match = null, nk = kid(n);
      if (nk) {{
        if (byId[nk]) {{ match = byId[nk]; delete byId[nk]; }}
      }} else if (cur && !kid(cur) && sameKind(cur, n)) {{
        match = cur;
      }}
      if (match) {{
        if (match !== cur) from.insertBefore(match, cur);
        // taken before the morph, which may swap the node (a drawing)
        var after = match.nextSibling;
        morphNode(match, n);
        cur = after;
      }} else {{
        from.insertBefore(n.cloneNode(true), cur);
      }}
    }}
    while (cur) {{ var rest = cur.nextSibling; from.removeChild(cur); cur = rest; }}
  }}
  function morphNode(from, to) {{
    if (from.nodeType !== 1) {{
      if (from.nodeValue !== to.nodeValue) from.nodeValue = to.nodeValue;
      return;
    }}
    // a widget's insides are its module's: only its attributes follow
    if (from.hasAttribute('data-crow-widget') && to.getAttribute('data-crow-widget') === from.getAttribute('data-crow-widget')) {{
      var j, name;
      for (j = from.attributes.length - 1; j >= 0; j--) {{
        name = from.attributes[j].name;
        if (!to.hasAttribute(name)) from.removeAttribute(name);
      }}
      for (j = 0; j < to.attributes.length; j++) {{
        if (from.getAttribute(to.attributes[j].name) !== to.attributes[j].value) from.setAttribute(to.attributes[j].name, to.attributes[j].value);
      }}
      return;
    }}
    // a chart is one drawing: swapped whole when it changed
    if (from.tagName === 'svg' || from.tagName === 'SVG') {{
      if (from.outerHTML !== to.outerHTML) from.parentNode.replaceChild(to.cloneNode(true), from);
      return;
    }}
    var i, a;
    for (i = from.attributes.length - 1; i >= 0; i--) {{
      a = from.attributes[i].name;
      if (!to.hasAttribute(a)) from.removeAttribute(a);
    }}
    for (i = 0; i < to.attributes.length; i++) {{
      a = to.attributes[i];
      if (from.getAttribute(a.name) !== a.value) from.setAttribute(a.name, a.value);
    }}
    // form controls carry live state the attributes do not reach; the
    // control being typed in is left to morphChildren
    var tag = from.tagName;
    if (tag === 'INPUT') {{
      if (from.type === 'checkbox' || from.type === 'radio') {{ if (from.checked !== to.checked) from.checked = to.checked; }}
      else if (from !== document.activeElement && from.value !== to.value) from.value = to.value;
    }} else if (tag === 'TEXTAREA' || tag === 'SELECT') {{
      if (from !== document.activeElement && from.value !== to.value) from.value = to.value;
    }}
    morphKids(from, to);
  }}

  // A change the server sent, applied where its path says; false when the
  // page does not have that shape (the server then sends the whole page)
  var SVG = 'http://www.w3.org/2000/svg', resyncing = false;
  function fragment(html, parent) {{
    if (parent && parent.namespaceURI === SVG && parent.localName !== 'foreignObject') {{
      var holder = document.createElementNS(SVG, 'svg');
      holder.innerHTML = html;
      return holder.firstChild;
    }}
    // a template reads a row, a cell or an option in place
    var t = document.createElement('template');
    t.innerHTML = html;
    return t.content.firstChild;
  }}
  function disturbs(p) {{
    var active = document.activeElement;
    if (!active || active === document.body || (p.op !== 'replace' && p.op !== 'remove')) return false;
    var node = nodeAt(p.path);
    if (node && p.op === 'remove') node = node.childNodes[p.index];
    return !!node && node.contains(active);
  }}
  // a field shows what the server rendered, unless the reader is typing in
  // it and the value is not the program's (`takes`; `was` is the control
  // before the change); a tick or a choice, unless its own change is still
  // on its way. A select is set as a whole to the option the render marks,
  // else its first (`shown`): unmarking one option moves nothing, so a select
  // whose options were renamed in place kept its old index and showed the
  // renamed option there.
  function follow(el, was) {{
    if (!el) return;
    if (el.tagName === 'TEXTAREA') {{ if (takes(el, was)) put(el, el.defaultValue); }}
    else if (el.tagName === 'OPTION' && el.parentNode && el.parentNode.tagName === 'SELECT') {{ if (takes(el.parentNode, was)) mark(el.parentNode, el); }}
    else if (el.tagName === 'SELECT' && !el.multiple) {{ if (takes(el, was)) mark(el, null); }}
    else if (el.tagName === 'INPUT') {{
      if (el.type === 'checkbox' || el.type === 'radio') {{ if (el !== document.activeElement || !(sentAt[bindKey(el)] > acked)) el.checked = el.defaultChecked; }}
      else if (takes(el, was)) put(el, el.defaultValue);
    }}
  }}
  // a select shows the option its render marks, else its first; a select
  // of many takes the one option's mark
  function mark(sel, o) {{
    if (sel.multiple) {{ o.selected = o.defaultSelected; return; }}
    var m = sel.querySelector('option[selected]') || sel.options[0];
    if (m && sel.selectedIndex !== m.index) sel.selectedIndex = m.index;
  }}
  function applyChange(p) {{
    var node = nodeAt(p.path), k, j, fresh, was;
    if (!node) return false;
    if (p.tag && (node.nodeType !== 1 || node.nodeName.toLowerCase() !== p.tag.toLowerCase())) return false;
    if (p['in'] && (!node.parentNode || node.parentNode.nodeName.toLowerCase() !== p['in'].toLowerCase())) return false;
    switch (p.op) {{
      case 'text':
        if (node.nodeType !== 3) return false;
        was = before(node.parentNode);
        node.nodeValue = p.text;
        follow(node.parentNode, was);
        return true;
      case 'attrs':
        was = before(node);
        for (k in p.set) node.setAttribute(k, p.set[k]);
        for (j = 0; j < p.remove.length; j++) node.removeAttribute(p.remove[j]);
        follow(node, was);
        return true;
      case 'replace':
        if (!node.parentNode) return false;
        fresh = fragment(p.html, node.parentNode);
        if (!fresh) return false;
        was = before(node.parentNode);
        node.parentNode.replaceChild(fresh, node);
        follow(fresh.parentNode, was);
        return true;
      case 'insert':
        fresh = fragment(p.html, node);
        if (!fresh || p.index > node.childNodes.length) return false;
        was = before(node);
        node.insertBefore(fresh, node.childNodes[p.index] || null);
        follow(node, was);
        return true;
      case 'remove':
        if (!node.childNodes[p.index]) return false;
        was = before(node);
        node.removeChild(node.childNodes[p.index]);
        follow(node, was);
        return true;
      case 'move':
        // a keyed child, moved to where the render wants it (its own node,
        // with what the reader typed in it)
        if (!node.childNodes[p.from] || p.index > p.from) return false;
        node.insertBefore(node.childNodes[p.from], node.childNodes[p.index]);
        return true;
    }}
    return false;
  }}

  // Navigate to a DOM node by path (array of child indices)
  function nodeAt(path) {{
    var node = document.getElementById('crow-root');
    for (var i = 0; node && i < path.length; i++) {{
      node = node.childNodes[path[i]];
    }}
    return node;
  }}

  // A tip (`tip = '…'`, the element's title) on a touch screen, which
  // has no hover: a press held 500 ms without moving shows it beside the
  // element until the next touch, a scroll or 4 s; the click that ends
  // that press is not sent (a long press reads, it does not act)
  var tipTimer = null, tipShown = null, tipAt = null, tipAte = false;
  function hideTip() {{
    if (tipTimer) {{ clearTimeout(tipTimer); tipTimer = null; }}
    if (tipShown) {{ tipShown.remove(); tipShown = null; }}
  }}
  document.addEventListener('pointerdown', function(e) {{
    hideTip();
    tipAte = false;
    if (e.pointerType !== 'touch') return;
    var t = e.target && e.target.closest ? e.target.closest('[title]') : null;
    if (!t || !t.getAttribute('title')) return;
    tipAt = {{ x: e.clientX, y: e.clientY }};
    tipTimer = setTimeout(function() {{
      tipTimer = null;
      var box = t.getBoundingClientRect();
      var tip = document.createElement('div');
      tip.className = 'crow-tip';
      tip.setAttribute('role', 'tooltip');
      tip.textContent = t.getAttribute('title');
      document.body.appendChild(tip);
      var w = tip.offsetWidth, h = tip.offsetHeight;
      var left = Math.max(8, Math.min(box.left + box.width / 2 - w / 2, window.innerWidth - w - 8));
      var top = box.top - h - 8 >= 8 ? box.top - h - 8 : box.bottom + 8;
      tip.style.left = left + 'px';
      tip.style.top = top + 'px';
      tipShown = tip;
      tipAte = true;
      setTimeout(function() {{ if (tipShown === tip) hideTip(); }}, 4000);
    }}, 500);
  }}, true);
  document.addEventListener('pointermove', function(e) {{
    if (tipTimer && tipAt && Math.abs(e.clientX - tipAt.x) + Math.abs(e.clientY - tipAt.y) > 10) {{ clearTimeout(tipTimer); tipTimer = null; }}
  }}, true);
  ['pointerup', 'pointercancel'].forEach(function(n) {{
    document.addEventListener(n, function() {{ if (tipTimer) {{ clearTimeout(tipTimer); tipTimer = null; }} }}, true);
  }});
  window.addEventListener('scroll', hideTip, true);
  // (the browser's own menu on a long press would cover the tip)
  document.addEventListener('contextmenu', function(e) {{
    if (tipAte) e.preventDefault();
  }}, true);
  document.addEventListener('click', function(e) {{
    if (tipAte) {{ tipAte = false; e.preventDefault(); e.stopPropagation(); }}
  }}, true);

  // Event delegation: click
  document.addEventListener('click', function(e) {{
    var t = e.target;
    while (t && t !== document) {{
      var ev = t.getAttribute('data-crow-click');
      if (ev) {{
        e.preventDefault();
        var ar = t.getAttribute('data-crow-args');
        var n = ++seq;
        if (send(ar ? {{event: ev, value: ar, seq: n}} : {{event: ev, seq: n}})) {{
          t.setAttribute('data-crow-busy', '');
          busy.push({{n: n, el: t}});
        }}
        return;
      }}
      t = t.parentElement;
    }}
  }});

  // Keys: an element drawn with shortcut = … carries the browser's names
  // for its keys (aria-keyshortcuts), and pressing one presses the element
  // as a click does, while it can be pressed: drawn, visible, not disabled
  // or busy. An open dialog's elements come first. A key without ctrl, alt
  // or meta is the reader's while they type in a field (escape excepted),
  // and Enter and Space are a focused control's own.
  function keyName(e) {{
    var k = e.key;
    if (!k || /^(Control|Alt|Shift|Meta|Dead|Unidentified|Process)$/.test(k)) return null;
    k = {{' ': 'Space', 'Esc': 'Escape', 'Up': 'ArrowUp', 'Down': 'ArrowDown', 'Left': 'ArrowLeft', 'Right': 'ArrowRight'}}[k] || k;
    // alt makes another character of a letter or a digit on some keyboards
    if (e.altKey && /^(Key[A-Z]|Digit[0-9])$/.test(e.code || '')) k = e.code.slice(-1);
    var letter = k.length === 1 && k.toLowerCase() !== k.toUpperCase();
    var mods = [];
    if (e.ctrlKey) mods.push('Control');
    if (e.altKey) mods.push('Alt');
    if (e.shiftKey && (letter || k.length > 1)) mods.push('Shift');
    if (e.metaKey) mods.push('Meta');
    mods.push(letter ? k.toUpperCase() : k);
    return mods.join('+');
  }}
  function canSee(el) {{
    if (el.checkVisibility) return el.checkVisibility({{visibilityProperty: true}});
    return el.getClientRects().length > 0 && getComputedStyle(el).visibility !== 'hidden';
  }}
  function canPress(el) {{
    return !el.disabled && el.getAttribute('aria-busy') !== 'true' && canSee(el);
  }}

  // Dialogs: when one opens, focus moves into it and Tab stays inside it;
  // when it closes, focus goes back to where it was.
  var dialogOpen = null, dialogFrom = null;
  function openDialog() {{
    var all = document.querySelectorAll('[role=dialog][aria-modal=true]');
    for (var i = all.length - 1; i >= 0; i--) if (canSee(all[i])) return all[i];
    return null;
  }}
  function tabStops(d) {{
    return Array.prototype.filter.call(
      d.querySelectorAll('a[href], button, input, select, textarea, summary, [tabindex]:not([tabindex="-1"])'),
      function(el) {{ return !el.disabled && canSee(el); }});
  }}
  function dialogs() {{
    var d = openDialog();
    if (d && d !== dialogOpen) {{
      if (!dialogOpen) dialogFrom = document.activeElement;
      dialogOpen = d;
      if (!d.contains(document.activeElement)) {{
        var stops = tabStops(d);
        if (stops.length) stops[0].focus();
      }}
    }} else if (!d && dialogOpen) {{
      dialogOpen = null;
      if (dialogFrom && document.contains(dialogFrom) && canSee(dialogFrom)) dialogFrom.focus();
      dialogFrom = null;
    }}
  }}
  document.addEventListener('keydown', function(e) {{
    if (e.key !== 'Tab' || !dialogOpen) return;
    var stops = tabStops(dialogOpen);
    if (!stops.length) {{ e.preventDefault(); return; }}
    var first = stops[0], last = stops[stops.length - 1], at = document.activeElement;
    if (!dialogOpen.contains(at)) {{ e.preventDefault(); first.focus(); }}
    else if (e.shiftKey && at === first) {{ e.preventDefault(); last.focus(); }}
    else if (!e.shiftKey && at === last) {{ e.preventDefault(); first.focus(); }}
  }});
  document.addEventListener('keydown', function(e) {{
    if (e.defaultPrevented || e.isComposing) return;
    var name = keyName(e);
    if (!name) return;
    var t = document.activeElement;
    var plain = !(e.ctrlKey || e.altKey || e.metaKey);
    var typing = t && (t.isContentEditable || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' ||
      (t.tagName === 'INPUT' && !/^(button|submit|reset|checkbox|radio|range|color|file|image)$/i.test(t.type)));
    if (plain && typing && name !== 'Escape') return;
    // a focused element with a click the browser does not press: Enter and
    // Space press it
    if (plain && (name === 'Enter' || name === 'Space') && t && t.hasAttribute && t.hasAttribute('data-crow-click') &&
        !/^(A|BUTTON|INPUT|SELECT|TEXTAREA|SUMMARY|LABEL|OPTION)$/.test(t.tagName)) {{
      e.preventDefault();
      t.click();
      return;
    }}
    if (plain && (name === 'Enter' || name === 'Space') && t && t.closest && t.closest('button, a, summary')) return;
    var all = document.querySelectorAll('[aria-keyshortcuts]');
    var found = [];
    for (var i = 0; i < all.length; i++) {{
      var keys = all[i].getAttribute('aria-keyshortcuts').split(' ');
      for (var j = 0; j < keys.length; j++) {{
        if (keys[j].toLowerCase() === name.toLowerCase() && canPress(all[i])) {{ found.push(all[i]); break; }}
      }}
    }}
    if (!found.length) return;
    var layered = found.filter(function(el) {{ return el.closest('[role=dialog], .modal, .drawer'); }});
    e.preventDefault();
    (layered.length ? layered : found)[0].click();
  }});

  // Event delegation: input
  document.addEventListener('input', function(e) {{
    var ev = e.target.getAttribute('data-crow-input');
    if (ev) {{
      // (a tick or a choice whose change runs a handler sends it once, at
      // its change, below)
      if (e.target.hasAttribute('data-crow-then') && (e.target.type === 'checkbox' || e.target.type === 'radio')) return;
      var v = e.target.type === 'checkbox' ? (e.target.checked ? 'true' : 'false') : e.target.value;
      tell(ev, {{event: ev, value: v}});
    }}
  }});
  // a bound input's message, numbered, so the server's answer to it tells
  // its value from an echo of typing still on its way
  function tell(key, msg) {{
    var n = ++seq;
    msg.seq = n;
    sentAt[key] = n;
    said[key] = msg.value;
    send(msg);
  }}

  // Widgets: the program's own modules draw them (widgets/<name>.js). A
  // module is loaded once; mount(el, props, send) draws a widget, and
  // update(el, props) is called when a render changes its props. What it
  // sends reaches the handler the element names for the event.
  var widgetBase = '/_widget' + location.pathname;
  function widgets() {{
    var els = document.querySelectorAll('[data-crow-widget]');
    for (var i = 0; i < els.length; i++) (function(el) {{
      var props = el.getAttribute('data-crow-props');
      var w = el.__crow;
      if (!w) {{
        el.__crow = w = {{props: props, mod: null}};
        var sendFor = function(ev, value) {{
          var on = JSON.parse(el.getAttribute('data-crow-on') || '{{}}');
          if (on[ev]) send({{event: on[ev], value: JSON.stringify([value])}});
        }};
        import(widgetBase + '?m=' + encodeURIComponent(el.getAttribute('data-crow-widget'))).then(function(mod) {{
          w.mod = mod;
          mod.mount(el, JSON.parse(w.props), sendFor);
        }});
      }} else if (w.props !== props) {{
        w.props = props;
        if (w.mod && w.mod.update) w.mod.update(el, JSON.parse(props));
      }}
    }})(els[i]);
  }}

  // A file field: the file travels beside the socket — the page asks for a
  // ticket with what it is, then sends the bytes by it
  var picked = {{}};
  document.addEventListener('change', function(e) {{
    var field = e.target.getAttribute && e.target.getAttribute('data-crow-upload');
    if (!field || !e.target.files || !e.target.files[0]) return;
    var f = e.target.files[0];
    picked[field] = f;
    send({{event: '__upload', value: JSON.stringify([field, f.name, f.type || 'application/octet-stream', f.size])}});
  }});

  // Event delegation: change (select dropdowns)
  document.addEventListener('change', function(e) {{
    var ev = e.target.getAttribute('data-crow-change');
    // a bound input's change that runs a handler (`change = h`): its value
    // and the handler in one message, once the change is committed
    var then = e.target.getAttribute('data-crow-then');
    if (then) {{
      var v = e.target.type === 'checkbox' ? (e.target.checked ? 'true' : 'false') : e.target.value;
      var key = ev || e.target.getAttribute('data-crow-input');
      tell(key, {{event: key, value: v, then: then}});
    }} else if (ev) {{
      tell(ev, {{event: ev, value: e.target.value}});
    }}
  }});

  // Event delegation: submit
  document.addEventListener('submit', function(e) {{
    var ev = e.target.getAttribute('data-crow-submit');
    // a form never reloads the page: Enter in a field presses its first
    // button, and submit = h runs h (a form with an action posts as the
    // web does)
    if (!e.target.hasAttribute('action')) e.preventDefault();
    if (ev) {{
      e.preventDefault();
      var data = {{}};
      new FormData(e.target).forEach(function(v, k) {{ data[k] = v; }});
      // marked busy as a click is, until the answer to it arrives: the
      // button that submitted it, or (Enter in a field) the form's own
      var n = ++seq;
      if (send({{event: ev, form: data, seq: n}})) {{
        var by = e.submitter ? [e.submitter] : e.target.querySelectorAll('button:not([type]), button[type=submit], input[type=submit]');
        for (var i = 0; i < by.length; i++) {{
          by[i].setAttribute('data-crow-busy', '');
          busy.push({{n: n, el: by[i]}});
        }}
      }}
    }}
  }});

  connect();
  widgets();
  dialogs();
}})();
</script>"#, socket_path = socket_path, page_token = page_token)
}

/// The default stylesheet — Crow's whole styling story ships here.
/// Layer 0: elements look right with zero classes. Layer 1: the blessed
/// class vocabulary (card stats controls row primary up down stale).
/// Tokens are CSS custom properties; a project's css/app.css may
/// override just the tokens, or everything (see style-module-design.md).
pub use crow_runtime::layout::DEFAULT_CSS;

/// A project's own css/app.css, inlined after the defaults when present —
/// override tokens for a theme, or anything for a full custom look.
fn project_css() -> String {
    match std::fs::read_to_string("css/app.css") {
        Ok(css) => format!("<style>\n{}\n</style>", css),
        Err(_) => String::new(),
    }
}

/// The page's shell around its first render, with the head that render
/// placed: its title and its metas.
fn page_shell(body_html: &str, head: &Head, js: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en"{look}>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
{head}
<style>{css}</style>
<style>{offline}{live}{mobile}</style>
{project}
</head>
<body>
<div id="crow-root">{body}</div>
{js}{dev}{drawn}
</body>
</html>"#,
        look = look_attrs(),
        head = head.to_html(),
        css = format!("{}\n{}", DEFAULT_CSS, crow_runtime::layout::RESPONSIVE_CSS),
        project = project_css(),
        offline = OFFLINE_CSS,
        live = LIVE_CSS,
        mobile = crow_runtime::layout::mobile_css(),
        body = body_html,
        js = js,
        dev = if dev_token().is_some() { DEV_JS } else { "" },
        drawn = drawn::entry()
    )
}

/// A click the server has not answered yet, and a view still catching up
/// with a value being recomputed — dimmed after a moment, so a fast answer
/// never flashes.
const LIVE_CSS: &str = "[data-crow-busy]{cursor:progress;opacity:.75}\
.crow-sr{position:absolute;width:1px;height:1px;margin:-1px;padding:0;overflow:hidden;clip:rect(0 0 0 0);white-space:nowrap;border:0}\
.crow-confirm{position:fixed;inset:0;z-index:2147483645;display:flex;align-items:center;justify-content:center;background:rgba(0,0,0,.45)}\
.crow-confirm-box{max-width:min(440px,calc(100vw - 32px));padding:18px 20px;border-radius:10px;background:var(--crow-surface,#fff);\
color:var(--crow-text,#111);border:1px solid var(--crow-border,#ccc);box-shadow:0 8px 32px rgba(0,0,0,.3)}\
.crow-confirm-actions{display:flex;gap:8px;justify-content:flex-end;margin-top:14px}\
[data-crow-stale]{opacity:.55;transition:opacity .2s ease .3s}\
.crow-notice{position:fixed;right:16px;bottom:16px;z-index:2147483646;max-width:min(420px,calc(100vw - 32px));\
padding:10px 14px;border-radius:8px;font:500 14px/1.4 system-ui,sans-serif;background:var(--crow-surface,#222);\
color:var(--crow-text,#eee);border:1px solid var(--crow-border,#444);box-shadow:0 4px 16px rgba(0,0,0,.25);\
animation:crow-notice 4s ease forwards}\
@keyframes crow-notice{0%,85%{opacity:1}100%{opacity:0;visibility:hidden}}";

/// A page whose socket is down: dimmed, taking no input, and saying why.
const OFFLINE_CSS: &str = "html[data-crow-offline] #crow-root{opacity:.5;pointer-events:none;transition:opacity .2s}\
html[data-crow-offline]::after{content:'reconnecting\u{2026}';position:fixed;top:12px;right:12px;z-index:2147483647;\
padding:6px 12px;border-radius:999px;font:500 13px/1.3 system-ui,sans-serif;background:var(--crow-surface,#222);\
color:var(--crow-text,#eee);border:1px solid var(--crow-border,#444)}";


/// A LiveView endpoint with separate render and handle functions.
///
/// - `R`: render function `Fn(&CrowLiveState) -> Node` (`Render`)
/// - `H`: event handler `Fn(&mut CrowLiveState, &str, Option<&str>)` (event, optional value)
pub struct CrowLiveView<R, H>
where
    R: Render + Send + Sync + 'static,
    H: Fn(&mut CrowLiveState, &str, Option<&str>) + Send + Sync + 'static,
{
    pub initial_state: CrowLiveState,
    pub render: R,
    pub handle: H,
    pub ws_path: String,
    /// `page[…, url = …]`: the facts the page's address carries, as (the
    /// query's name, the fact)
    pub url: Vec<(String, String)>,
    /// `page[…, init = f]`: the handler a session starting on the page runs
    /// once, before its first render
    pub init: Option<String>,
    /// the program's bindings (`with_values`): a turn whose moved reads are
    /// all bound sets them on the page with no view run
    pub values: Option<std::sync::Arc<dyn Values>>,
}

/// `page[…, init = f]`: a session starting on the page runs f once, after
/// its address is read and before its first render, as a handler runs —
/// one event and one transaction on a working copy, committed as one; a
/// stop lands nothing and is the session's notice and the log's, as a
/// stopped handler's is. A kept session coming back, a reconnect that
/// claims its session, a tick and a render run nothing.
pub fn run_init<H>(mut state: CrowLiveState, init: Option<&str>, handle: &H) -> CrowLiveState
where
    H: Fn(&mut CrowLiveState, &str, Option<&str>),
{
    let Some(init) = init else { return state };
    let copy = state.working_copy();
    // (at the event's moment where one is held — a test's session — else now)
    let moment = crow_runtime::moments::now();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_handler_at(copy, init, None, handle, moment))) {
        Ok(copy) => {
            if let Some(stopped) = state.commit(copy) {
                log_stop(&stopped, &mut Vec::new());
            }
        }
        Err(p) => {
            let stopped = state.stopped_by(init, &crow_runtime::stops::panic_words(p.as_ref()));
            log_stop(&stopped, &mut Vec::new());
        }
    }
    state
}

/// Where a session's `later` runs and its uploads land, made before its
/// page's `init` runs, which may schedule some.
fn landing(state: &mut CrowLiveState) -> tokio::sync::mpsc::UnboundedReceiver<LaterDone> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    state.later_tx = Some(tx);
    rx
}

/// A fact as its address writes it: text as it stands, anything else as
/// JSON; none for a fact with no value.
fn address_text(state: &CrowLiveState, fact: &str) -> Option<String> {
    match state.get(fact)? {
        serde_json::Value::String(t) => Some(t.clone()),
        serde_json::Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// The page's address for a session: its `url` facts as a query string.
fn url_query(state: &CrowLiveState, url: &[(String, String)]) -> String {
    url.iter()
        .filter_map(|(name, fact)| {
            let text = address_text(state, fact)?;
            Some(format!("{}={}", crate::core::path::encode(name), crate::core::path::encode(&text)))
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// The facts a page's address carries (spec, Core (Server)): those its
/// path's `:name` segments name, and those its query string does.
#[derive(Clone, Default)]
struct Address {
    /// the page's path as the program wrote it (`/card/:card`)
    pattern: String,
    /// (the path's name, the fact)
    path: Vec<(String, String)>,
    /// (the query's name, the fact)
    query: Vec<(String, String)>,
}

impl Address {
    fn new(pattern: &str, facts: &[(String, String)]) -> Address {
        let names = crate::core::path::params(pattern);
        let (path, query) = facts.iter().cloned().partition(|(n, _)| names.contains(n));
        Address { pattern: pattern.to_string(), path, query }
    }

    fn is_empty(&self) -> bool {
        self.path.is_empty() && self.query.is_empty()
    }

    /// Set a session's facts from an address: the path's values by name,
    /// the query's, each read in its fact's shape. Whether the path's all
    /// fit their facts: a path names which thing a page shows, so one that
    /// does not (`/card/x` for a number) is no page; a query value that
    /// does not fit is passed over, its fact keeping its value.
    fn read_into(&self, state: &mut CrowLiveState, path: &HashMap<String, String>, query: &HashMap<String, String>) -> bool {
        let mut fits = true;
        for (name, fact) in &self.path {
            if let Some(text) = path.get(name) {
                match coerce_field_value(state.get(fact).as_ref(), text) {
                    Some(v) => fits &= state.set_held(fact, v),
                    None => fits = false,
                }
            }
        }
        for (name, fact) in &self.query {
            if let Some(text) = query.get(name)
                && let Some(v) = coerce_field_value(state.get(fact).as_ref(), text)
            {
                state.set(fact, v);
            }
        }
        fits
    }

    /// The address a session's facts make: its path with their values in
    /// place, and its query string.
    fn of(&self, state: &CrowLiveState) -> (String, String) {
        let path = crate::core::path::fill(&self.pattern, |name| {
            let (_, fact) = self.path.iter().find(|(n, _)| n == name)?;
            address_text(state, fact)
        });
        (path, url_query(state, &self.query))
    }

    /// The message that moves the page's address to a session's facts.
    fn message(&self, state: &CrowLiveState) -> ((String, String), serde_json::Value) {
        let (path, query) = self.of(state);
        let msg = serde_json::json!({ "type": "url", "path": path, "query": query });
        ((path, query), msg)
    }
}

/// A page's head as a message carries it (`head`): its title and its
/// metas. It rides with a render, or goes alone when only the head changed.
fn head_message(head: &Head) -> serde_json::Value {
    let metas: Vec<serde_json::Value> = head
        .metas
        .iter()
        .map(|attrs| serde_json::Value::Object(attrs.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect()))
        .collect();
    serde_json::json!({ "title": head.shown_title(), "meta": metas })
}

/// A page's render: the view's tree for a session (`Node`), or nodes a
/// program of crow_web's made as HTML (`CrowVNode`).
pub trait Render {
    fn render(&self, state: &CrowLiveState) -> Node;
}

impl<F, P> Render for F
where
    F: Fn(&CrowLiveState) -> P,
    P: Into<Node>,
{
    fn render(&self, state: &CrowLiveState) -> Node {
        self(state).into()
    }
}

/// A render as a served page takes it: its head taken out of the tree, the
/// events it offers read from the tree, and the tree as the page's nodes,
/// as the browser builds them.
fn served_render<R: Render + ?Sized>(state: &CrowLiveState, render: &R) -> (CrowVNode, Head, Offers) {
    served_tree(state, state.render_with(render))
}

/// A values turn's changes as the values they set, for the page's `values`
/// message: `[path, text]` (with the tag of the element holding the text
/// when the change names it: `[path, text, in]`) for a text, `[path, tag,
/// set, remove]` for an element's attributes. None when a change is any
/// other (the page takes the changes as `patches`): a text written with an
/// escape in it is replaced as markup, so it is set as the text it reads.
/// A text is set only where the page holds it as a text node of its own
/// (`own_text`): an empty text is no node in the browser's page, and two
/// texts side by side are one.
fn values_message(changes: &[serde_json::Value], last: &CrowVNode, page: &CrowVNode) -> Option<Vec<serde_json::Value>> {
    use serde_json::json;
    let mut out = Vec::with_capacity(changes.len());
    for c in changes {
        let path = c.get("path")?;
        let op = c["op"].as_str()?;
        if op != "attrs" {
            let at: Vec<usize> = path.as_array()?.iter().map(|i| i.as_u64().map(|n| n as usize)).collect::<Option<_>>()?;
            if !own_text(last, &at) {
                return None;
            }
        }
        match op {
            "text" => match c.get("in") {
                Some(within) => out.push(json!([path, c["text"], within])),
                None => out.push(json!([path, c["text"]])),
            },
            "attrs" => out.push(json!([path, c["tag"], c["set"], c["remove"]])),
            // markup replaced: a text written with an escape, set as the
            // text it reads (the page holds a text node there)
            "replace" if c.get("in").is_some() => {
                let at: Vec<usize> = path.as_array()?.iter().map(|i| i.as_u64().map(|n| n as usize)).collect::<Option<_>>()?;
                let CrowVNode::Raw(written) = page.node_at(&at)? else { return None };
                let text = crate::view::unescape_text(written)?;
                out.push(json!([path, text, c["in"]]));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Whether the node at `at` in the page last sent is a text the browser
/// holds as a node of its own: not empty, and neither sibling a text it
/// would have joined.
fn own_text(last: &CrowVNode, at: &[usize]) -> bool {
    fn text(n: &CrowVNode) -> Option<String> {
        match n {
            CrowVNode::Text(t) => Some(t.clone()),
            CrowVNode::Raw(w) => crate::view::unescape_text(w),
            _ => None,
        }
    }
    let Some((i, up)) = at.split_last() else { return false };
    let Some(CrowVNode::Element { children, .. }) = last.node_at(up) else { return false };
    let at_text = |j: usize| children.get(j).and_then(|c| text(c.plain()));
    at_text(*i).is_some_and(|t| !t.is_empty()) && (*i == 0 || at_text(*i - 1).is_none()) && at_text(*i + 1).is_none()
}

/// A `values` message's entries as the changes the page applies
/// (`values_message` the other way): a text set, an element's attributes.
/// None for an entry of no such shape.
pub fn values_changes(set: &serde_json::Value) -> Option<Vec<serde_json::Value>> {
    use serde_json::json;
    set.as_array()?
        .iter()
        .map(|v| {
            let e = v.as_array()?;
            match e.len() {
                2 => Some(json!({ "op": "text", "path": e[0], "text": e[1] })),
                3 => Some(json!({ "op": "text", "path": e[0], "text": e[1], "in": e[2] })),
                4 => Some(json!({ "op": "attrs", "path": e[0], "tag": e[1], "set": e[2], "remove": e[3] })),
                _ => None,
            }
        })
        .collect()
}

/// The page as a drawn renderer takes it (one-view-design.md 5a): the
/// tree the last render or values turn made, as data, with its bindings
/// (`tree::drawn_json`).
fn drawn_tree(state: &CrowLiveState) -> serde_json::Value {
    let held = state.drawn_tree.lock().unwrap_or_else(|p| p.into_inner());
    held.as_ref().map(tree::drawn_json).unwrap_or(serde_json::Value::Null)
}

/// What a drawn renderer was last sent of the page, which the next render
/// is sent as changes to: the tree as data, or — after a values turn,
/// whose bindings the renderer set into the tree it holds — the tree that
/// turn made, made data only when a render needs it (a tick computes no
/// tree as data).
enum DrawnHeld {
    Data(serde_json::Value),
    Tree(Option<tree::Node>),
}

impl DrawnHeld {
    fn data(self) -> serde_json::Value {
        match self {
            DrawnHeld::Data(v) => v,
            DrawnHeld::Tree(t) => t.as_ref().map(tree::drawn_json).unwrap_or(serde_json::Value::Null),
        }
    }
}

/// A render as a drawn renderer takes it: the changes to the tree it was
/// last sent (`tree::drawn_changes`) where it takes changes (`changes=1` on
/// its socket), it holds a tree, and they are smaller than the tree; else
/// the tree whole. What it now holds is kept in `held`.
fn drawn_message(state: &CrowLiveState, held: &mut Option<DrawnHeld>, takes_changes: bool) -> serde_json::Value {
    let tree = drawn_tree(state);
    let message = match held.take() {
        Some(before) if takes_changes => {
            let changes = tree::drawn_changes(&before.data(), &tree);
            let changes = serde_json::Value::Array(changes);
            if changes.to_string().len() * 4 < tree.to_string().len() * 3 {
                serde_json::json!({ "type": "changes", "changes": changes })
            } else {
                serde_json::json!({ "type": "tree", "tree": tree.clone() })
            }
        }
        _ => serde_json::json!({ "type": "tree", "tree": tree.clone() }),
    };
    *held = Some(DrawnHeld::Data(tree));
    message
}

/// A values turn as a drawn renderer takes it: each binding whose value is
/// not the one last sent, by id (`bound_json`). None when none moved.
fn ids_message(values: &[(u32, tree::Bound)], sent: &mut HashMap<u32, serde_json::Value>) -> Option<serde_json::Value> {
    let mut ids = serde_json::Map::new();
    for (id, v) in values {
        let v = tree::drawn_bound_json(v);
        if sent.get(id) != Some(&v) {
            sent.insert(*id, v.clone());
            ids.insert(id.to_string(), v);
        }
    }
    (!ids.is_empty()).then(|| serde_json::json!({ "type": "values", "ids": ids }))
}

/// A values turn as `values_render` makes it: the page's nodes, head and
/// offers, the bound places it set, and the bindings it computed by id.
type ValuesTurned = (CrowVNode, Head, Offers, usize, Vec<(u32, tree::Bound)>);

/// A values turn as a served page takes it (one-view-design.md 3.5): the
/// page's tree with the bindings that moved set, no view run, made into
/// the page's nodes as a render's tree is — or none, and the page renders.
/// Under `CROW_VIEW_CACHE=check` the page is rendered too, every view run,
/// and must be the page the turn made, node for node, with the same head
/// and offers.
fn values_render<R: Render + ?Sized>(state: &CrowLiveState, render: &R, values: &dyn Values) -> Option<ValuesTurned> {
    // (CROW_VALUES=off: every turn renders, as before phase 3 — to compare)
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *OFF.get_or_init(|| matches!(std::env::var("CROW_VALUES").as_deref(), Ok("off") | Ok("0"))) {
        return None;
    }
    // the runtime's toast and a question asked are a render's to place
    if state.asking.is_some() {
        return None;
    }
    let moment = crow_runtime::moments::event_moment().unwrap_or_else(crow_runtime::moments::clock);
    if let Some((text, at)) = &state.notice
        && !text.is_empty()
        && moment - *at < NOTICE_SECS
    {
        return None;
    }
    let turn = crow_runtime::moments::at(moment, || {
        // (its reads are a render's: a value still being computed is read
        // as it stands, and marks the turn, which a render then makes)
        state.mode.store(MODE_RENDER, std::sync::atomic::Ordering::SeqCst);
        let turn = state.values_turn(values);
        state.mode.store(MODE_FRESH, std::sync::atomic::Ordering::SeqCst);
        turn
    })?;
    let (v, head, offers) = served_tree(state, turn.page);
    if views::mode() == views::Mode::Check {
        let (full, full_head, full_offers) = served_render(state, render);
        assert!(
            CrowVNode::changes(&v, &full).is_empty() && v.to_html() == full.to_html(),
            "CROW_VIEW_CACHE=check: the page a values turn made differs from the page a render makes\nturn:   {}\nrender: {}",
            v.to_html(),
            full.to_html()
        );
        assert!(head == full_head, "CROW_VIEW_CACHE=check: a values turn's head differs from a render's");
        assert!(offers == full_offers, "CROW_VIEW_CACHE=check: a values turn's offers differ from a render's");
        state.views_counted_zero();
    }
    Some((v, head, offers, turn.set, turn.values))
}

/// A page's tree made into what a served page takes: its head taken out,
/// the events it offers read from it, and its nodes as the browser builds
/// them.
fn served_tree(state: &CrowLiveState, page: Node) -> (CrowVNode, Head, Offers) {
    let (body, head) = tree::split_head(page);
    // (an element's children are shared: keeping it costs its own options)
    if state.drawn.load(std::sync::atomic::Ordering::Relaxed) {
        *state.drawn_tree.lock().unwrap_or_else(|p| p.into_inner()) = Some(body.clone());
    }
    let offers = {
        let mut memo = state.offers_memo.lock().unwrap_or_else(|p| p.into_inner());
        match views::mode() {
            views::Mode::On => Offers::of_tree_memo(&body, &mut memo),
            views::Mode::Off => Offers::of_tree(&body),
            // (CROW_VIEW_CACHE=check: what the kept subtrees offer is what
            // they offer read anew)
            views::Mode::Check => {
                let kept = Offers::of_tree_memo(&body, &mut memo);
                assert!(kept == Offers::of_tree(&body), "CROW_VIEW_CACHE=check: the page's kept offers differ from its offers read anew");
                kept
            }
        }
    };
    let v = {
        let mut memo = state.vnode_memo.lock().unwrap_or_else(|p| p.into_inner());
        match views::mode() {
            views::Mode::On => tree::vnode_memo(&body, &mut memo),
            views::Mode::Off => tree::vnode(&body),
            // (CROW_VIEW_CACHE=check: the shared nodes are the nodes made anew)
            views::Mode::Check => {
                let shared = tree::vnode_memo(&body, &mut memo);
                let made = tree::vnode(&body);
                assert_eq!(shared.to_html(), made.to_html(), "CROW_VIEW_CACHE=check: the page's shared nodes differ from its nodes made anew");
                shared
            }
        }
    };
    let built = v.as_built();
    if std::env::var_os("CROW_CHECK_OFFERS").is_some() {
        // (a check the tests turn on: the tree offers what its page's nodes do)
        let read = Offers::of(&built);
        assert!(offers == read || !matches!(built, CrowVNode::Element { .. }), "the tree offers {:?}, its page {:?}", offers, read);
    }
    (built, head, offers)
}

impl<R, H> CrowLiveView<R, H>
where
    R: Render + Send + Sync + Clone + 'static,
    H: Fn(&mut CrowLiveState, &str, Option<&str>) + Send + Sync + Clone + 'static,
{
    pub fn new(ws_path: &str, initial: CrowLiveState, render: R, handle: H) -> Self {
        Self {
            initial_state: initial,
            render,
            handle,
            ws_path: ws_path.to_string(),
            url: Vec::new(),
            init: None,
            values: None,
        }
    }

    /// The program's bindings (one-view-design.md 3.5): after an event or a
    /// tick that moved only what the page's views read in their bindings,
    /// the page's bound places are set (a `values` message) and no view
    /// runs (`values_render`).
    pub fn with_values(mut self, values: std::sync::Arc<dyn Values>) -> Self {
        self.values = Some(values);
        self
    }

    /// `page[…, init = f]`: f, a handler of no parameters, runs once on
    /// each session that starts on the page (`run_init`).
    pub fn with_init(mut self, init: &str) -> Self {
        self.init = Some(init.to_string());
        self
    }

    /// `page[…, url = …]`: these facts come from the page's query string and
    /// the address follows them (query name, fact).
    pub fn with_url(mut self, pairs: Vec<(&str, &str)>) -> Self {
        self.url = pairs.into_iter().map(|(n, f)| (n.to_string(), f.to_string())).collect();
        self
    }

    /// Build an Axum router with:
    /// - GET `page_path` → initial HTML page with embedded JS
    /// - WS  `ws_path`   → event loop: receive events, mutate state, send diffs
    pub fn into_router(self, page_path: &str) -> axum::Router {
        if let Err(e) = signin::check_secret_env() {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }
        let ws_path = self.ws_path.clone();
        let values = self.values.clone();
        let render = std::sync::Arc::new(self.render);
        let handle = std::sync::Arc::new(self.handle);
        // every session holds its reader (nobody, to begin with) with its
        // facts, so a kept session keeps who it was
        let mut initial_state = self.initial_state;
        if !initial_state.has(READER) {
            initial_state.set(READER, serde_json::json!({}));
        }
        if !initial_state.has(READER_SID) {
            initial_state.set(READER_SID, serde_json::json!(""));
        }
        if !initial_state.has(PAGES) {
            initial_state.set(PAGES, serde_json::json!({}));
        }
        if !initial_state.has(SORTS) {
            initial_state.set(SORTS, serde_json::json!({}));
        }
        let init_state = std::sync::Arc::new(initial_state);
        // where a page trades its ticket for its cookie, and fetches a file
        let sign_path = format!("/_sign{}", page_path);
        let download_path = format!("/_download{}", page_path);
        let upload_path = format!("/_upload{}", page_path);
        let widget_path = format!("/_widget{}", page_path);
        let pending = std::sync::Arc::new(PendingSessions::default());
        // the facts the address carries: the path's `:name` segments name
        // some, the query string the rest
        let url = std::sync::Arc::new(Address::new(page_path, &self.url));
        // the socket's path follows the page's: the tab's own address, after
        // the prefix the socket's routes share
        let ws_base = ws_path.strip_suffix(page_path).map(|b| b.to_string());

        // GET page: the session rendered once and parked for its socket,
        // which the page's token claims
        let r1 = render.clone();
        let h1 = handle.clone();
        let opens = std::sync::Arc::new(self.init);
        let o1 = opens.clone();
        let s1 = init_state.clone();
        let p1 = pending.clone();
        let ws_p = ws_path.clone();
        let ws_b = ws_base.clone();
        let u1 = url.clone();
        let page_route = axum::routing::get(
            move |path: Option<axum::extract::Path<HashMap<String, String>>>,
                  uri: axum::http::Uri,
                  query: axum::extract::Query<HashMap<String, String>>,
                  headers: axum::http::HeaderMap| {
            let r1 = r1.clone();
            let h1 = h1.clone();
            let o1 = o1.clone();
            let s1 = s1.clone();
            let p1 = p1.clone();
            let ws_p = ws_p.clone();
            let ws_b = ws_b.clone();
            let u1 = u1.clone();
            async move {
                use axum::response::IntoResponse;
                let mut state = start_session(&s1);
                // who the reader is: the sign-in their cookie carries
                if let Some((record, sid)) = signin::from_headers(&headers) {
                    state.set_reader(record, sid);
                }
                // the address's facts, each in its fact's shape: a path its
                // facts cannot hold is no page
                let path = path.map(|p| p.0).unwrap_or_default();
                if !u1.read_into(&mut state, &path, &query) {
                    let shown = uri.path().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                    return (axum::http::StatusCode::NOT_FOUND, axum::response::Html(format!("<!DOCTYPE html><title>Not found</title><p>no page at {}</p>", shown))).into_response();
                }
                fetch_sources(&mut state, &mut Vec::new()).await;
                state.next_tick();
                let later = landing(&mut state);
                // a render runs off the threads that carry the sockets, and
                // the page's init before it
                let rendered = tokio::task::spawn_blocking(move || {
                    let state = run_init(state, o1.as_deref(), &*h1);
                    let (vnode, head, offers) = served_render(&state, &*r1);
                    (state, vnode, head, offers)
                })
                .await;
                let Ok((state, vnode, head, offers)) = rendered else {
                    return axum::response::Html("<p>the page failed to render; the server log says why</p>".to_string()).into_response();
                };
                let body_html = vnode.to_html();
                let token = p1.park(Parked { later: Some(later), ..Parked::new(PendingSessions::WAIT, state, vnode, head.clone(), offers) });
                let js = page_js(ws_b.as_deref(), &ws_p, &token);
                axum::response::Html(page_shell(&body_html, &head, &js)).into_response()
            }
        });

        // WS: the session's loop — events from the page, refresh ticks,
        // background deltas and wakes, each answered by one render, sent
        // when it changed. Handlers and renders run on worker threads.
        let r2 = render.clone();
        let v2 = values.clone();
        let h2 = handle.clone();
        let o2 = opens.clone();
        let s2 = init_state.clone();
        let p2 = pending.clone();
        let u2 = url.clone();
        let ws_route = axum::routing::get(
            move |ws: axum::extract::WebSocketUpgrade,
                  path: Option<axum::extract::Path<HashMap<String, String>>>,
                  headers: axum::http::HeaderMap,
                  query: axum::extract::Query<HashMap<String, String>>| {
                let r2 = r2.clone();
                let v2 = v2.clone();
                let h2 = h2.clone();
                let o2 = o2.clone();
                let s2 = s2.clone();
                let p2 = p2.clone();
                let u2 = u2.clone();
                async move {
                    use axum::response::IntoResponse;
                    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
                    let origin = header("origin");
                    if !origin_allowed(origin.as_deref(), header("host").as_deref()) {
                        eprintln!(
                            "crow live: refused a socket opened by {} — a page drives its own app only",
                            origin.unwrap_or_default()
                        );
                        return (axum::http::StatusCode::FORBIDDEN, "forbidden").into_response();
                    }
                    // the tab's own session, if it had one; else the page's
                    let tab_token = query.get("t").cloned();
                    let page_token = query.get("p").cloned();
                    // a drawn renderer (a Lory host) asks for the page as
                    // data: `tree` and id-keyed `values` in place of the
                    // page's HTML, its patches and its values by path
                    // (one-view-design.md 5a)
                    let drawn = query.get("drawn").is_some_and(|v| v == "1");
                    // …and is sent a render as the changes to the tree it
                    // holds where it says it takes them (`changes=1`)
                    let takes_changes = drawn && query.get("changes").is_some_and(|v| v == "1");
                    // the page's address, which a fresh session starts from:
                    // its path is the socket's, its query string handed on
                    let address_path = path.map(|p| p.0).unwrap_or_default();
                    let address_query: HashMap<String, String> =
                        crate::core::path::parse_query(query.get("q").map(|q| q.as_str()).unwrap_or("")).into_iter().collect();
                    let signed = signin::from_headers(&headers);
                    let sign_path = sign_path.clone();
                    let download_path = download_path.clone();
                    let upload_path = upload_path.clone();
                    // a page's events are small — a click, a field's text;
                    // its files come by their own request, under the
                    // uploads limit — so a message is at most 4 MB (axum's
                    // own bound was 64 MB), and a bigger one closes the
                    // socket, which the page opens again
                    let ws = ws.max_message_size(4 << 20).max_frame_size(4 << 20);
                    ws.on_upgrade(move |mut socket| async move {
                        use axum::extract::ws::Message;
                        // The page's own session when it brings a live token.
                        // Otherwise — a reconnect, a restarted server — a fresh
                        // session, whose render is sent at once: the page never
                        // keeps showing what the server no longer holds.
                        let back = match tab_token.as_deref() {
                            Some(t) => p2.returned(t).await,
                            None => None,
                        };
                        let came_back = back.is_some();
                        let claimed = back.or_else(|| page_token.as_deref().and_then(|t| p2.claim(t)).map(|p| (p, Holding::new(&p2))));
                        // a restarted program: the tab's session may have been
                        // kept (a kept copy is read once; a session still held
                        // here makes it stale — it had been forgotten before
                        // it was read, and no kept session came back)
                        let (c, mut holding) = match claimed {
                            // a session its tab comes back to is sent its
                            // render: the tab shows an old one
                            Some((c, holding)) => {
                                // (only the tab's own makes its kept copy stale:
                                // one the page's token brought is a copy's, and
                                // the kept one another open tab's)
                                if let Some(t) = tab_token.as_deref().filter(|_| came_back) {
                                    forget_kept(t);
                                }
                                (c, holding)
                            }
                            None => {
                                let kept = tab_token.as_deref().filter(|t| !p2.holds(t)).and_then(|t| kept_session(t, &s2));
                                let fresh = kept.is_none();
                                let mut state = match kept {
                                    Some(state) => state,
                                    None => {
                                        let mut state = start_session(&s2);
                                        if let Some((record, sid)) = signed {
                                            state.set_reader(record, sid);
                                        }
                                        // a fresh session starts from its address
                                        // (one its page could not show was a 404)
                                        let _ = u2.read_into(&mut state, &address_path, &address_query);
                                        fetch_sources(&mut state, &mut Vec::new()).await;
                                        state
                                    }
                                };
                                state.next_tick();
                                let later = landing(&mut state);
                                let r = r2.clone();
                                let (h, o) = (h2.clone(), o2.clone());
                                let rendered = tokio::task::spawn_blocking(move || {
                                    let state = if fresh { run_init(state, o.as_deref(), &*h) } else { state };
                                    let (vnode, head, offers) = served_render(&state, &*r);
                                    (state, vnode, head, offers)
                                })
                                .await;
                                let Ok((state, vnode, head, offers)) = rendered else { return };
                                (Parked { resumed: true, later: Some(later), ..Parked::new(PendingSessions::WAIT, state, vnode, head, offers) }, Holding::new(&p2))
                            }
                        };
                        let Parked { mut state, vnode: mut last_vnode, head: mut last_head, offers: mut last_offers, resumed: mut send_first, mut behind, later, mut running, mut queue, .. } = c;
                        // What the last two renders the page received offered:
                        // a click may cross the render that removed its button.
                        let mut offers_before = Offers::default();
                        // a drawn renderer: the tree is kept from here on, and the
                        // page it is first sent is a render it was kept from
                        if drawn {
                            state.drawn.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        // a sign-in signed out while the tab was away is gone:
                        // the tab is drawn again as nobody's — and as its facts
                        // are now, where they moved with its socket closed
                        if state.drop_ended_sign_in() | std::mem::take(&mut behind) || (drawn && state.drawn_tree.lock().unwrap_or_else(|p| p.into_inner()).is_none()) {
                            let r = r2.clone();
                            let busy = running.as_ref().map(|(h, _, _)| h.clone());
                            let rendered = tokio::task::spawn_blocking(move || {
                                let (mut vnode, head, offers) = served_render(&state, &*r);
                                if let Some(h) = &busy {
                                    vnode = mark_running(vnode, h);
                                }
                                (state, vnode, head, offers)
                            })
                            .await;
                            let Ok((s, vnode, head, offers)) = rendered else { return };
                            state = s;
                            last_vnode = vnode;
                            last_head = head;
                            offers_before = std::mem::replace(&mut last_offers, offers);
                            send_first = true;
                        }
                        // where its `later` runs land: a session that comes
                        // back has what landed while its tab was away
                        let mut later_rx = later.unwrap_or_else(|| landing(&mut state));
                        // what wakes this loop: a recompute landing, another
                        // session writing a table this page reads
                        let session = match state.handle.clone() {
                            Some(h) => h,
                            None => {
                                let fresh = start_session(&state);
                                let h = fresh.handle.clone();
                                state.session_id = fresh.session_id;
                                state.handle = h.clone();
                                match h { Some(h) => h, None => return }
                            }
                        };
                        // its socket closed: what the page sent before it did is
                        // still done, and then the session waits for its tab
                        let mut gone = false;
                        // the bindings' values a drawn renderer was last sent
                        let mut drawn_sent: HashMap<u32, serde_json::Value> = HashMap::new();
                        // what a drawn renderer holds of the page
                        let mut drawn_held: Option<DrawnHeld> = None;
                        if send_first || drawn {
                            // with its head: the tab shows another session's
                            // (a drawn renderer holds no page: it is sent the tree)
                            let payload = if drawn {
                                let mut m = drawn_message(&state, &mut drawn_held, false);
                                m["head"] = head_message(&last_head);
                                m
                            } else {
                                serde_json::json!({ "type": "html", "html": last_vnode.to_html(), "head": head_message(&last_head) })
                            };
                            tell(&mut socket, &mut gone, &holding.held, &payload).await;
                        }
                        // the token the tab resumes with: good once, replaced at
                        // every connect, sent only over this socket
                        let resume = new_token();
                        holding.under(&resume, false);
                        let hello = serde_json::json!({ "type": "session", "token": resume });
                        tell(&mut socket, &mut gone, &holding.held, &hello).await;
                        // a sign-in made, and files handed over, as the last
                        // socket closed are the tab's now
                        if !gone {
                            let sign = sign_message(&mut state, &sign_path);
                            for msg in sign.into_iter().chain(download_messages(&mut state, &download_path)) {
                                tell(&mut socket, &mut gone, &holding.held, &msg).await;
                            }
                        }
                        keep_session(&resume, &state);
                        let mut kept_versions = state.versions.clone();
                        // the address follows the facts it carries
                        let mut sent_address = (String::new(), String::new());
                        if !u2.is_empty() {
                            let (address, msg) = u2.message(&state);
                            sent_address = address;
                            tell(&mut socket, &mut gone, &holding.held, &msg).await;
                        }
                        let mut offers = std::mem::take(&mut last_offers);

                        // Each polled source is asked its own seconds apart, a
                        // second at least (one tick shared at the shortest had
                        // asked a source of 3 s beside one of 2 s every 6 s, and
                        // one of 0 s had ended the page's loop), and beside this
                        // loop, so a slow one keeps no click waiting; what comes
                        // due while its last answer is still out is skipped.
                        let polled: Vec<DataSource> = state.sources.iter().filter(|s| s.interval_secs.is_some()).cloned().collect();
                        let apart: Vec<std::time::Duration> = polled.iter().map(|s| std::time::Duration::from_secs(s.interval_secs.unwrap_or(1).max(1))).collect();
                        // (when each is asked next, and whether its answer is out)
                        let mut due: Vec<(tokio::time::Instant, bool)> = apart.iter().map(|every| (tokio::time::Instant::now() + *every, false)).collect();
                        let mut asked: tokio::task::JoinSet<(usize, Result<serde_json::Value, String>)> = tokio::task::JoinSet::new();

                        // serve[…, refresh = N]: re-render every N seconds. The
                        // interval always exists (a year-long period when unset)
                        // so the select! stays one shape; missed ticks are
                        // skipped — a slow render coalesces, never stacks.
                        let refresh_period = std::time::Duration::from_secs(
                            refresh_secs().unwrap_or(31_536_000),
                        );
                        let mut refresh_interval = tokio::time::interval_at(
                            tokio::time::Instant::now() + refresh_period,
                            refresh_period,
                        );
                        refresh_interval
                            .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                        let mut keep_interval = tokio::time::interval(std::time::Duration::from_secs(60));
                        keep_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                        // Events are applied one at a time, in arrival order; a
                        // handler runs off this loop on its working copy while
                        // the page stays live, and holds the queue until it ends
                        let session_id = state.session_id;
                        // (a session handed over brings both, their clicks
                        // numbered by a page that is gone)
                        for text in queue.iter_mut() {
                            if let Ok(serde_json::Value::Object(mut event)) = serde_json::from_str::<serde_json::Value>(text) {
                                event.remove("seq");
                                *text = serde_json::Value::Object(event).to_string();
                            }
                        }
                        if let Some((_, seq, _)) = running.as_mut() {
                            *seq = None;
                        }
                        // the bytes the queue holds, and the refusals logged
                        let mut waiting: usize = queue.iter().map(String::len).sum();
                        let mut refused = 0;
                        // the next render goes as the whole page (the page asked)
                        let mut whole_page = false;
                        let mut acks: Vec<u64> = Vec::new();
                        // crow dev's word for the pages: a refusal standing
                        // now is shown to a page that opens meanwhile; a later
                        // word goes to every page as it comes
                        let mut dev_seen = match dev_note_now() {
                            (seen, Some(note)) if note.get("error").is_some() => {
                                tell(&mut socket, &mut gone, &holding.held, &note).await;
                                seen
                            }
                            (seen, _) => seen,
                        };
                        // the dev panel's facts as last sent, and the events
                        // the next render answers (under crow dev alone)
                        let mut dev_facts = serde_json::Map::new();
                        let mut dev_events: Vec<String> = Vec::new();
                        if dev_token().is_some() {
                            let first = dev_panel(&state.facts_map(), &mut dev_facts, Vec::new(), 0.0, 0);
                            tell(&mut socket, &mut gone, &holding.held, &first).await;
                        }
                        // the page has said something, so it has its token
                        let mut heard = false;
                        // the tab may still have the token it came with: this
                        // socket was to bring it a new one, and the page has
                        // answered nothing — a browser answers the ping sent
                        // behind the token by itself
                        let unsure = |heard: bool| came_back && !heard;
                        if came_back {
                            hand(&mut socket, &mut gone, &holding.held, Message::Ping(Vec::new().into())).await;
                        }
                        // by when its tab answers, asked whether it is there
                        let mut silent_by: Option<tokio::time::Instant> = None;
                        let answers = |m: &Message| matches!(m, Message::Pong(_));

                        loop {
                            holding.held.stage.store(if gone { CLOSED } else { OPEN }, std::sync::atomic::Ordering::SeqCst);
                            // the socket closed: what the page asked for before is
                            // done, and then the session waits for its tab
                            if gone && running.is_none() && queue.is_empty() {
                                break;
                            }
                            let next_poll = due.iter().filter(|(_, out)| !out).map(|(at, _)| *at).min();
                            let action = tokio::select! {
                                msg = futures_util::StreamExt::next(&mut socket), if !gone => {
                                    match msg {
                                        Some(Ok(m)) => LiveAction::Message(m),
                                        _ => LiveAction::Gone,
                                    }
                                }
                                _ = holding.held.asked.notified(), if gone || silent_by.is_none() => LiveAction::Asked,
                                _ = tokio::time::sleep_until(silent_by.unwrap_or_else(tokio::time::Instant::now)), if silent_by.is_some() && !gone => {
                                    // (this loop, kept busy, may have the answer waiting)
                                    match futures_util::FutureExt::now_or_never(futures_util::StreamExt::next(&mut socket)) {
                                        Some(Some(Ok(m))) => LiveAction::Message(m),
                                        _ => LiveAction::Gone,
                                    }
                                }
                                _ = tokio::time::sleep_until(next_poll.unwrap_or_else(tokio::time::Instant::now)), if next_poll.is_some() && !gone => LiveAction::PollTick,
                                Some(got) = asked.join_next() => LiveAction::Polled(got.ok()),
                                delta = later_rx.recv() => {
                                    match delta {
                                        Some(d) => LiveAction::LaterDelta(d),
                                        None => continue,
                                    }
                                }
                                _ = refresh_interval.tick() => LiveAction::RefreshTick,
                                _ = keep_interval.tick(), if keeping() => LiveAction::KeepTick,
                                _ = session.wake.notified() => LiveAction::Wake,
                                done = async {
                                    match running.as_mut() {
                                        Some((_, _, job)) => job.await,
                                        None => std::future::pending().await,
                                    }
                                } => LiveAction::HandlerDone(done.map_err(panic_reason)),
                            };

                            if let (seen, Some(note)) = dev_note_now() {
                                let fresh = seen > dev_seen;
                                dev_seen = seen;
                                if fresh {
                                    tell(&mut socket, &mut gone, &holding.held, &note).await;
                                }
                            }

                            let mut render = false;
                            // A refresh tick is the clock (derive-design §3.3):
                            // a click's render is not a tick, so it recomputes only
                            // the derivations whose inputs the click moved.
                            let mut tick = false;
                            let mut answered = matches!(&action, LiveAction::Message(m) if answers(m));

                            match action {
                                LiveAction::Message(Message::Text(text)) => {
                                    heard = true;
                                    holding.held.heard.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let mut taken = text.len();
                                    let mut texts = vec![text.to_string()];
                                    // Input that queued while the last render ran is
                                    // taken now: a slider drag is a burst of events.
                                    loop {
                                        // (a client that sends on and on: its socket
                                        // closes, and its tab comes back by another)
                                        if waiting + taken > MOST_WAITING {
                                            eprintln!("crow live: a page left more than {} waiting behind its handler, and its socket is closed", files::describe_size(MOST_WAITING as u64));
                                            gone = true;
                                            break;
                                        }
                                        match futures_util::FutureExt::now_or_never(futures_util::StreamExt::next(&mut socket)) {
                                            Some(Some(Ok(Message::Text(more)))) => {
                                                taken += more.len();
                                                texts.push(more.to_string());
                                            }
                                            // (closed: what came before it is done)
                                            Some(Some(Err(_))) | Some(None) => {
                                                gone = true;
                                                break;
                                            }
                                            Some(Some(Ok(m))) => answered |= answers(&m),
                                            None => break,
                                        }
                                    }
                                    for text in texts {
                                        // a second click on the handler that is running
                                        // is dropped: the double-click
                                        let (event, _, seq) = parse_event(&text);
                                        // a page that could not place a change asks
                                        // for the whole page, at once
                                        if event == "__resync" {
                                            whole_page = true;
                                            render = true;
                                            continue;
                                        }
                                        if running.as_ref().map(|(h, _, _)| *h == event).unwrap_or(false) {
                                            acks.extend(seq);
                                            continue;
                                        }
                                        waiting += text.len();
                                        queue.push_back(text);
                                    }
                                }
                                LiveAction::Gone => gone = true,
                                LiveAction::Asked if gone => match holding.held.wanted.swap(0, std::sync::atomic::Ordering::SeqCst) {
                                    // its tab is back, and takes it as it stands
                                    BY_TOKEN => break,
                                    BY_EARLIER if unsure(heard) => break,
                                    0 => {}
                                    _ => { holding.held.kept.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }
                                },
                                LiveAction::Asked => {
                                    silent_by = Some(tokio::time::Instant::now() + PendingSessions::SILENCE);
                                    let ping = futures_util::SinkExt::send(&mut socket, Message::Ping(Vec::new().into()));
                                    gone = !matches!(tokio::time::timeout(PendingSessions::SILENCE, ping).await, Ok(Ok(())));
                                }
                                LiveAction::PollTick => {
                                    let now = tokio::time::Instant::now();
                                    for (i, (at, out)) in due.iter_mut().enumerate().filter(|(_, (at, out))| !out && *at <= now) {
                                        *at += apart[i];
                                        *out = true;
                                        let source = polled[i].clone();
                                        asked.spawn(async move { (i, ask_source(&source).await) });
                                    }
                                }
                                LiveAction::Polled(got) => {
                                    let now = tokio::time::Instant::now();
                                    for (i, (at, out)) in due.iter_mut().enumerate() {
                                        if got.as_ref().is_none_or(|(answered, _)| *answered == i) {
                                            *out = false;
                                            while *at <= now {
                                                *at += apart[i];
                                            }
                                        }
                                    }
                                    if let Some((i, got)) = got {
                                        // (a source that failed is told to the
                                        // reader now, not at the next render)
                                        arrive(&mut state, &polled[i], got, &mut dev_events);
                                        render = true;
                                    }
                                }
                                LiveAction::LaterDelta(done) => {
                                    state.land(done, &mut dev_events);
                                    render = true;
                                }
                                LiveAction::RefreshTick => {
                                    // Render-time derivations recompute — that's the point.
                                    render = true;
                                    tick = true;
                                }
                                // (its file may be gone: swept as the machine woke)
                                LiveAction::KeepTick => {
                                    if !keep_open(&resume) {
                                        keep_session(&resume, &state);
                                    }
                                }
                                LiveAction::Wake => {
                                    // a recompute landed, another session wrote a
                                    // table this page reads, or a sign-in ended
                                    state.drop_ended_sign_in();
                                    render = true;
                                }
                                LiveAction::HandlerDone(done) => {
                                    // only a running handler finishes
                                    let Some((handler, seq, _)) = running.take() else { continue };
                                    crow_runtime::lock(later_registry()).remove(&format!("{}:{}", state.session_id, handler));
                                    match done {
                                        Ok(copy) => {
                                            if let Some(stopped) = state.commit(copy) {
                                                log_stop(&stopped, &mut dev_events);
                                            }
                                        }
                                        Err(why) => log_stop(&state.stopped_by(&handler, &why), &mut dev_events),
                                    }
                                    acks.extend(seq);
                                    render = true;
                                }
                                _ => {}
                            }
                            if answered {
                                heard = true;
                                holding.held.heard.store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                            if answered && silent_by.take().is_some() {
                                holding.held.kept.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            }
                            // messages the events below hand the page (an upload's ticket)
                            let mut outgoing: Vec<serde_json::Value> = Vec::new();
                            // The next events, one at a time: bound inputs land at
                            // once; a click starts its handler, which holds the queue
                            while running.is_none() {
                                let Some(text) = queue.pop_front() else { break };
                                waiting -= text.len();
                                let (event, value, seq) = parse_event(&text);
                                if ![&offers, &offers_before].iter().any(|o| o.allows(&event, value.as_deref())) {
                                    log_refused(&mut refused, || format!("refused '{}' — the page did not offer it", sent_text(&event)));
                                    acks.extend(seq);
                                    continue;
                                }
                                if dev_token().is_some() {
                                    dev_events.push(dev_label(&event));
                                }
                                // (a bound input's change, written: the handler its
                                // `change = h` names runs then, in the same turn)
                                let (event, value) = if apply_field(&mut state, &event, value.as_deref()) {
                                    match then_of(&text) {
                                        Some(h) if [&offers, &offers_before].iter().any(|o| o.allows_then(&event, &h)) => (h, None),
                                        then => {
                                            if let Some(h) = then {
                                                log_refused(&mut refused, || format!("refused '{}' after '{}' — the page did not offer it", sent_text(&h), sent_text(&event)));
                                            }
                                            acks.extend(seq);
                                            render = true;
                                            continue;
                                        }
                                    }
                                } else {
                                    (event, value)
                                };
                                // a click that asks first: the question opens, the
                                // answer runs the handler or closes it
                                let (event, value) = match event.as_str() {
                                    "__ask" => {
                                        if let Some((h, args, text)) = value.as_deref().and_then(|v| serde_json::from_str::<(String, Option<String>, String)>(v).ok()) {
                                            state.asking = Some((h, args, text));
                                        }
                                        acks.extend(seq);
                                        render = true;
                                        continue;
                                    }
                                    "__cancel" => {
                                        state.asking = None;
                                        acks.extend(seq);
                                        render = true;
                                        continue;
                                    }
                                    // a file picked for a file field: refused over the
                                    // limit before it is sent, else a ticket to send it by
                                    "__upload" => {
                                        if let Some((field, name, kind, size)) = value.as_deref().and_then(|v| serde_json::from_str::<(String, String, String, u64)>(v).ok()) {
                                            let key = field.strip_prefix("__field:").unwrap_or(&field).to_string();
                                            if key == READER || key.starts_with("__") {
                                                log_refused(&mut refused, || format!("refused an upload into '{}' — no input writes it", sent_text(&key)));
                                            } else if size > files::upload_limit() {
                                                state.notice(format!("{} is {} — files up to {}", name, files::describe_size(size), files::describe_size(files::upload_limit())));
                                            } else if let Some(tx) = state.later_tx.clone() {
                                                let up = files::Upload { session: state.session_id, key: key.clone(), name, kind, size, tx };
                                                match files::expect_upload(up) {
                                                    Ok(t) => outgoing.push(serde_json::json!({ "type": "upload", "field": field, "url": format!("{}?t={}", upload_path, t) })),
                                                    Err(e) => eprintln!("crow live: an upload could not be expected — {}", e),
                                                }
                                            }
                                        }
                                        acks.extend(seq);
                                        render = true;
                                        continue;
                                    }
                                    // a paged table's previous or next page
                                    "__page" => {
                                        if let Some((index, at)) = value.as_deref().and_then(|v| serde_json::from_str::<(usize, usize)>(v).ok()) {
                                            state.turn_page(index, at);
                                        }
                                        acks.extend(seq);
                                        render = true;
                                        continue;
                                    }
                                    // a sorted table's header
                                    "__sort" => {
                                        if let Some((index, column)) = value.as_deref().and_then(|v| serde_json::from_str::<(usize, String)>(v).ok()) {
                                            state.sort_table(index, column);
                                        }
                                        acks.extend(seq);
                                        render = true;
                                        continue;
                                    }
                                    "__confirm" => match state.asking.take() {
                                        Some((h, args, _)) => (h, args),
                                        None => {
                                            acks.extend(seq);
                                            continue;
                                        }
                                    },
                                    _ => (event, value),
                                };
                                // running[event] reads true while it runs
                                let key = format!("{}:{}", state.session_id, event);
                                later_registry().lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone());
                                let copy = state.working_copy();
                                let h = h2.clone();
                                let (ev, val) = (event.clone(), value.clone());
                                let mut job = tokio::task::spawn_blocking(move || run_handler(copy, &ev, val.as_deref(), &*h));
                                // a quick handler is answered by one render; one still
                                // running after a moment shows the page it is working
                                match tokio::time::timeout(HANDLER_GRACE, &mut job).await {
                                    Ok(done) => {
                                        later_registry().lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
                                        match done {
                                            Ok(copy) => {
                                                if let Some(stopped) = state.commit(copy) {
                                                    log_stop(&stopped, &mut dev_events);
                                                }
                                            }
                                            Err(e) => log_stop(&state.stopped_by(&event, &panic_reason(e)), &mut dev_events),
                                        }
                                        acks.extend(seq);
                                    }
                                    Err(_) => running = Some((event, seq, job)),
                                }
                                render = true;
                            }

                            // nobody to send it to: the tab is sent the page when
                            // it comes back
                            if gone {
                                behind |= render;
                                continue;
                            }
                            // an upload's ticket, for the page to send its file by
                            for msg in outgoing {
                                tell(&mut socket, &mut gone, &holding.held, &msg).await;
                            }
                            // a commit signed the reader in or out: the page
                            // trades a ticket for its cookie
                            if let Some(msg) = sign_message(&mut state, &sign_path) {
                                tell(&mut socket, &mut gone, &holding.held, &msg).await;
                            }
                            // files a commit handed the reader: the page fetches each
                            for msg in download_messages(&mut state, &download_path) {
                                tell(&mut socket, &mut gone, &holding.held, &msg).await;
                            }
                            if !render {
                                if !acks.is_empty() {
                                    let n = acks.iter().copied().max().unwrap_or(0);
                                    acks.clear();
                                    tell(&mut socket, &mut gone, &holding.held, &serde_json::json!({ "type": "ack", "ack": n })).await;
                                }
                                continue;
                            }

                            // The render runs on a worker thread, from the committed
                            // facts: a handler running meanwhile is never seen halfway
                            let r = r2.clone();
                            let vals = v2.clone();
                            let busy = running.as_ref().map(|(h, _, _)| h.clone());
                            let mut state_out = std::mem::take(&mut state);
                            let render_began = std::time::Instant::now();
                            let turn = tokio::task::spawn_blocking(move || {
                                let mut state = std::mem::take(&mut state_out);
                                if tick {
                                    state.next_tick();
                                }
                                let t0 = std::time::Instant::now();
                                // only bound reads moved: the bindings set,
                                // no view run; else the page renders
                                let valued = vals.as_deref().and_then(|vals| values_render(&state, &*r, vals));
                                let (mut v, head, new_offers, set) = match valued {
                                    Some((v, head, offers, set, values)) => (v, head, offers, Some((set, values))),
                                    None => {
                                        let (v, head, offers) = served_render(&state, &*r);
                                        (v, head, offers, None)
                                    }
                                };
                                state.render_ms = t0.elapsed().as_secs_f64() * 1000.0;
                                if let Some(budget) = budget_ms() {
                                    let ms = t0.elapsed().as_millis();
                                    if ms > budget {
                                        eprintln!(
                                            "crow live: render took {}ms (budget {}ms) — move slow work out of the render path",
                                            ms, budget
                                        );
                                    }
                                }
                                if let Some(h) = &busy {
                                    v = mark_running(v, h);
                                }
                                (state, v, head, new_offers, set)
                            })
                            .await;
                            let (moved_state, new_vnode, new_head, new_offers, values_set) = match turn {
                                Ok(t) => t,
                                // a render panicked: the session is gone
                                Err(_) => break,
                            };
                            state = moved_state;
                            if keeping() && state.versions != kept_versions {
                                keep_session(&resume, &state);
                                kept_versions = state.versions.clone();
                            }

                            let ack = acks.iter().copied().max();
                            acks.clear();
                            // what changed, when that is smaller than the page and
                            // both renders are trees the browser builds as read
                            let changes = CrowVNode::changes(&last_vnode, &new_vnode);
                            let placeable = matches!((&last_vnode, &new_vnode), (CrowVNode::Element { .. }, CrowVNode::Element { .. }));
                            // a values turn's changes, each a text or an
                            // element's attributes, go as the values they set
                            let set_values = if values_set.is_some() && placeable && !whole_page && !drawn { values_message(&changes, &last_vnode, &new_vnode) } else { None };
                            let payload = if !changes.is_empty() || whole_page {
                                // a drawn renderer: a values turn's bindings by
                                // id, else the whole tree
                                let drawn_msg = drawn.then(|| {
                                    let by_id = match &values_set {
                                        Some((_, values)) if !whole_page => ids_message(values, &mut drawn_sent),
                                        _ => None,
                                    };
                                    match by_id {
                                        // (the renderer sets them into the tree it holds)
                                        Some(m) => {
                                            if drawn_held.is_some() {
                                                drawn_held = Some(DrawnHeld::Tree(state.drawn_tree.lock().unwrap_or_else(|p| p.into_inner()).clone()));
                                            }
                                            m
                                        }
                                        None => {
                                            drawn_sent.clear();
                                            // (asked for anew, the tree is sent whole)
                                            if whole_page {
                                                drawn_held = None;
                                            }
                                            drawn_message(&state, &mut drawn_held, takes_changes)
                                        }
                                    }
                                });
                                let mut msg = match drawn_msg.or_else(|| set_values.map(|set| serde_json::json!({ "type": "values", "set": set }))) {
                                    Some(m) => m,
                                    None => {
                                        let html = new_vnode.to_html();
                                        let patch = serde_json::Value::Array(changes);
                                        if placeable && !whole_page && patch.to_string().len() * 4 < html.len() * 3 {
                                            serde_json::json!({ "type": "patches", "patches": patch })
                                        } else {
                                            serde_json::json!({ "type": "html", "html": html })
                                        }
                                    }
                                };
                                whole_page = false;
                                if let Some(n) = ack {
                                    msg["ack"] = serde_json::json!(n);
                                }
                                offers_before = std::mem::replace(&mut offers, new_offers);
                                Some(msg)
                            } else {
                                // a click the page marked busy is answered even
                                // when its render changed nothing
                                ack.map(|n| serde_json::json!({ "type": "ack", "ack": n }))
                            };
                            last_vnode = new_vnode;
                            // a head the render changed rides with its answer,
                            // or goes alone
                            let payload = match (payload, new_head != last_head) {
                                (Some(mut msg), true) => {
                                    msg["head"] = head_message(&new_head);
                                    Some(msg)
                                }
                                (None, true) => Some(serde_json::json!({ "type": "head", "head": head_message(&new_head) })),
                                (payload, false) => payload,
                            };
                            last_head = new_head;
                            let render_ms = render_began.elapsed().as_secs_f64() * 1000.0;
                            let sent = payload.as_ref().map_or(0, |m| m.to_string().len());
                            if let Some(msg) = payload {
                                tell(&mut socket, &mut gone, &holding.held, &msg).await;
                            }
                            // the dev panel's word on this render
                            if dev_token().is_some() {
                                let mut word = dev_panel(&state.facts_map(), &mut dev_facts, std::mem::take(&mut dev_events), render_ms, sent);
                                // the views the render ran and kept, and the
                                // render's own time (the rest is the diff and
                                // the send)
                                let (ran, kept) = state.views_counted();
                                word["panel"]["views"] = serde_json::json!({ "ran": ran, "kept": kept });
                                // the derivations the turn computed, and how often
                                word["panel"]["derived"] = serde_json::json!(derived_counted(state.session_id));
                                // a values turn: the bound places it changed
                                if let Some((n, _)) = values_set {
                                    word["panel"]["values"] = serde_json::json!(n);
                                }
                                word["panel"]["view_ms"] = serde_json::json!((state.render_ms * 10.0).round() / 10.0);
                                tell(&mut socket, &mut gone, &holding.held, &word).await;
                            }
                            if !u2.is_empty() {
                                let (address, msg) = u2.message(&state);
                                if address != sent_address {
                                    tell(&mut socket, &mut gone, &holding.held, &msg).await;
                                    sent_address = address;
                                }
                            }
                        }
                        // a session lost to a panicking render has nothing to
                        // keep (its handler still at work lands all the same)
                        if state.session_id != session_id || session_id == 0 {
                            if let Some((handler, _, job)) = running {
                                if let Ok(copy) = job.await {
                                    if let Some(stopped) = state.commit(copy) {
                                        eprintln!("crow live: {}", stopped.logged());
                                    }
                                }
                                later_registry().lock().unwrap_or_else(|p| p.into_inner()).remove(&format!("{}:{}", session_id, handler));
                            }
                            return;
                        }
                        keep_session(&resume, &state);
                        let earlier = tab_token.filter(|_| unsure(heard));
                        let waiting = Parked::new(PendingSessions::GRACE, state, last_vnode, last_head, offers);
                        p2.park_as(resume, Parked { resumed: true, behind, later: Some(later_rx), running, queue, earlier, ..waiting });
                        drop(holding);
                    })
                    .into_response()
                }
            },
        );

        // POST /_sign/…?t=: a page trades its one-time ticket for the cookie
        // its sign-in or sign-out set — HttpOnly, which no socket can set
        let sign_route = axum::routing::post(
            move |query: axum::extract::Query<HashMap<String, String>>, headers: axum::http::HeaderMap| async move {
                use axum::response::IntoResponse;
                let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
                if !origin_allowed(header("origin").as_deref(), header("host").as_deref()) {
                    return (axum::http::StatusCode::FORBIDDEN, "forbidden").into_response();
                }
                let Some(cookie) = query.get("t").and_then(|t| signin::redeem(t)) else {
                    return (axum::http::StatusCode::GONE, "that ticket was used or has expired").into_response();
                };
                let secure = header("x-forwarded-proto").map_or(false, |p| p.eq_ignore_ascii_case("https"));
                (
                    axum::http::StatusCode::NO_CONTENT,
                    [(axum::http::header::SET_COOKIE, signin::set_cookie(cookie.as_deref(), secure))],
                )
                    .into_response()
            },
        );

        // GET /_download/…?t=: the file a handler handed the reader, once
        let download_route = axum::routing::get(move |query: axum::extract::Query<HashMap<String, String>>| async move {
            use axum::response::IntoResponse;
            let Some(file) = query.get("t").and_then(|t| files::take(t)) else {
                return (axum::http::StatusCode::GONE, "that download was fetched or has expired").into_response();
            };
            (
                [
                    (axum::http::header::CONTENT_TYPE, files::media_type(&file.name).to_string()),
                    (axum::http::header::CONTENT_DISPOSITION, files::attachment(&file.name)),
                    (axum::http::header::CACHE_CONTROL, "no-store".to_string()),
                    (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                ],
                file.bytes,
            )
                .into_response()
        });

        // POST /_upload/…?t=: a file for a file field, by the ticket the page
        // was handed; read no further than the app's limit
        let upload_route = axum::routing::post(
            move |query: axum::extract::Query<HashMap<String, String>>, headers: axum::http::HeaderMap, body: axum::body::Body| async move {
                use axum::response::IntoResponse;
                let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
                if !origin_allowed(header("origin").as_deref(), header("host").as_deref()) {
                    return (axum::http::StatusCode::FORBIDDEN, "forbidden").into_response();
                }
                let Some(up) = query.get("t").and_then(|t| files::claim_upload(t)) else {
                    return (axum::http::StatusCode::GONE, "that upload ticket was used or has expired").into_response();
                };
                let Ok(bytes) = axum::body::to_bytes(body, files::upload_limit() as usize).await else {
                    return (axum::http::StatusCode::PAYLOAD_TOO_LARGE, "the file is over the app's limit").into_response();
                };
                if bytes.len() as u64 != up.size {
                    return (axum::http::StatusCode::BAD_REQUEST, "the file is not the size the page said").into_response();
                }
                match files::keep_upload(up.session, &up.name, &bytes) {
                    Ok(path) => {
                        // the field's variable holds the file, as the page's
                        // next render shows
                        let record = serde_json::json!({ "name": up.name, "type": up.kind, "size": up.size.to_string(), "path": path });
                        let _ = up.tx.send(LaterDone { delta: vec![(up.key, record)], ..LaterDone::default() });
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                    Err(e) => {
                        eprintln!("crow live: an upload could not be kept — {}", e);
                        (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "the file could not be kept").into_response()
                    }
                }
            },
        );

        // GET /_widget/…?m=name: the program's module widgets/name.js, and
        // nothing else of its files; with `drawn`, what the widget says a
        // drawn renderer draws it as, widgets/name.drawn.json (a headset
        // cannot run the module: one-view-design.md, phase 4)
        let widget_route = axum::routing::get(move |query: axum::extract::Query<HashMap<String, String>>| async move {
            use axum::response::IntoResponse;
            let name = query.get("m").cloned().unwrap_or_default();
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                return (axum::http::StatusCode::NOT_FOUND, "no such widget").into_response();
            }
            if query.contains_key("drawn") {
                return match std::fs::read_to_string(std::path::Path::new("widgets").join(format!("{}.drawn.json", name))) {
                    Ok(said) => (
                        [
                            (axum::http::header::CONTENT_TYPE, "application/json; charset=utf-8"),
                            (axum::http::header::CACHE_CONTROL, "no-cache"),
                        ],
                        said,
                    )
                        .into_response(),
                    Err(_) => (axum::http::StatusCode::NOT_FOUND, format!("no widgets/{}.drawn.json", name)).into_response(),
                };
            }
            match std::fs::read_to_string(std::path::Path::new("widgets").join(format!("{}.js", name))) {
                Ok(js) => (
                    [
                        (axum::http::header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                        (axum::http::header::CACHE_CONTROL, "no-cache"),
                    ],
                    js,
                )
                    .into_response(),
                Err(_) => (axum::http::StatusCode::NOT_FOUND, format!("no widgets/{}.js", name)).into_response(),
            }
        });

        // each as axum matches it: a `:name` segment is `{name}`
        let axum_path = |p: &str| crate::core::path::to_axum(p);
        crate::server::page_router(page_path, || {
            axum::Router::new()
                .route(&axum_path(page_path), page_route)
                .route(&axum_path(&ws_path), ws_route)
                .route(&axum_path(&format!("/_sign{}", page_path)), sign_route)
                .route(&axum_path(&format!("/_download{}", page_path)), download_route)
                .route(&axum_path(&format!("/_upload{}", page_path)), upload_route)
                .route(&axum_path(&widget_path), widget_route)
        })
    }
}

/// The messages that tell a page to fetch the files the last commits handed
/// its reader.
fn download_messages(state: &mut CrowLiveState, download_path: &str) -> Vec<serde_json::Value> {
    state
        .downloads
        .drain(..)
        .filter_map(|(name, bytes)| match files::offer(&name, bytes) {
            Ok(t) => Some(serde_json::json!({ "type": "download", "url": format!("{}?t={}", download_path, t), "name": name })),
            Err(e) => {
                eprintln!("crow live: the download '{}' could not be handed on — {}", name, e);
                None
            }
        })
        .collect()
}

/// What stopped a handler's thread: a stop's line and reason, or a
/// panic's words, as the program itself would print them.
fn panic_reason(e: tokio::task::JoinError) -> String {
    match e.try_into_panic() {
        Ok(p) => crow_runtime::stops::panic_words(p.as_ref()),
        Err(_) => "it was cancelled".to_string(),
    }
}

/// The message that hands a page the ticket for a sign-in's cookie (or a
/// sign-out's), when the last commit made one.
fn sign_message(state: &mut CrowLiveState, sign_path: &str) -> Option<serde_json::Value> {
    let cookie = state.signing.take()?;
    match signin::ticket(cookie) {
        Ok(t) => Some(serde_json::json!({ "type": "sign", "url": format!("{}?t={}", sign_path, t) })),
        Err(e) => {
            eprintln!("crow live: the sign-in holds for this session only — {}", e);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a render offers, read from its tree, is what its markup offers
    /// when the browser has read it (as the served page's were read
    /// before views were trees): over many trees of elements with every
    /// event, held calls and confirmations, closed and hidden layers,
    /// tables with clicks, actions, pages and sorts, every control, charts
    /// that seek (some that cannot draw), widgets and markup.
    #[test]
    fn a_trees_offers_are_the_ones_its_markup_offers() {
        use crate::view::tree::{self, Given, TableState};
        use crow_runtime::frame::{Column, CrowFrame};
        struct Rng(u64);
        impl Rng {
            fn next(&mut self, n: u64) -> u64 {
                self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (self.0 >> 33) % n
            }
        }
        let empty = || CrowFrame { columns: Vec::new(), data: Vec::new(), validity: Vec::new() };
        let rows = |n: usize| {
            empty()
                .with_column("sym", Column::Str((0..n).map(|i| format!("S\"{}&", i)).collect::<Vec<_>>().into()))
                .unwrap()
                .with_column("px", Column::Float((0..n).map(|i| i as f64 * 1.5).collect()))
                .unwrap()
        };
        let times = |n: usize| empty().with_column("ts", Column::Int((0..n as i64).map(|i| 1_700_000_000 + 60 * i).collect())).unwrap();
        fn el(kind: &str, mut o: Vec<(String, Given)>, kids: Vec<Given>, t: TableState) -> Given {
            o.sort_by(|a, b| a.0.cmp(&b.0));
            Given::node(tree::element(kind, o, kids, t).expect("builds"))
        }
        let handlers = ["inc", "pick", "go"];
        fn grow(r: &mut Rng, depth: u32, rows: &dyn Fn(usize) -> CrowFrame, times: &dyn Fn(usize) -> CrowFrame, handlers: &[&str]) -> Given {
            let opt = |k: &str, v: Given| (k.to_string(), v);
            let h = |r: &mut Rng| handlers[r.next(handlers.len() as u64) as usize].to_string();
            let held = |r: &mut Rng| -> Given {
                match r.next(3) {
                    0 => Given::Handler(h(r)),
                    1 => Given::Call(h(r), vec![serde_json::json!(r.next(4)), serde_json::json!("a\"b")]),
                    _ => Given::Call(h(r), vec![]),
                }
            };
            let pick = if depth == 0 { 10 + r.next(14) } else { r.next(24) };
            match pick {
                // containers, some closed or hidden
                0..=4 => {
                    let kind = ["div", "stack", "row", "section", "modal"][r.next(5) as usize];
                    let mut o = Vec::new();
                    match r.next(5) {
                        0 => o.push(opt("open", Given::Bool(r.next(2) == 0))),
                        1 => o.push(opt("hidden", Given::Bool(r.next(2) == 0))),
                        2 => o.push(opt("click", held(r))),
                        _ => {}
                    }
                    let kids = (0..r.next(4)).map(|_| grow(r, depth - 1, rows, times, handlers)).collect();
                    el(kind, o, kids, TableState::default())
                }
                // (a form holds no form: the browser would drop the inner one)
                5 => el("form", vec![opt("submit", Given::Handler(h(r)))], vec![grow(r, 0, rows, times, handlers)], TableState::default()),
                6 => el("details", vec![opt("open", Given::Bool(r.next(2) == 0))], vec![grow(r, depth - 1, rows, times, handlers)], TableState::default()),
                7 => {
                    let options = (0..r.next(3)).map(|i| el("option", vec![opt("value", Given::Text(format!("v{}", i)))], vec![Given::Text(format!("V{}", i))], TableState::default())).collect();
                    el("select", vec![opt("change", Given::Handler(h(r)))], options, TableState::default())
                }
                8 => el("input", vec![opt("input", Given::Handler(h(r))), opt("type", Given::Text(["text", "radio", "range"][r.next(3) as usize].into())), opt("value", Given::Text("x".into()))], vec![], TableState::default()),
                9 => Given::Markup(format!("<button data-crow-click=\"{}\" data-crow-args=\"[1]\">m</button>", h(r))),
                // leaves
                10 | 11 => {
                    let mut o = vec![opt("click", held(r))];
                    if r.next(3) == 0 {
                        o.push(opt("confirm", Given::Text("Sure \"now\"?".into())));
                    }
                    el("button", o, vec![Given::Text("b".into())], TableState::default())
                }
                12 | 13 => {
                    let n = r.next(5) as usize;
                    let mut o = Vec::new();
                    if r.next(2) == 0 {
                        o.push(opt("click", Given::Handler(h(r))));
                        if r.next(2) == 0 {
                            o.push(opt("key", Given::Text(["sym", "px", "gone"][r.next(3) as usize].into())));
                        }
                    }
                    if r.next(2) == 0 {
                        o.push(opt("actions", Given::Map(vec![("Drop".into(), Given::Handler(h(r)))])));
                        if r.next(2) == 0 {
                            o.push(opt("confirm", Given::Map(vec![("Drop".into(), Given::Text("Drop it?".into()))])));
                        }
                    }
                    let mut t = TableState::default();
                    if r.next(2) == 0 {
                        o.push(opt("page", Given::Int(1 + r.next(3) as i64)));
                        t.page = Some((r.next(2) as usize, r.next(3) as usize));
                    }
                    if r.next(2) == 0 {
                        o.push(opt("sort", Given::Bool(true)));
                        t.sort = Some((r.next(2) as usize, if r.next(2) == 0 { None } else { Some(("px".into(), r.next(2) == 0)) }));
                    }
                    el("table", o, vec![Given::Frame(Box::new(rows(n)))], t)
                }
                14 => Given::node(tree::field("F", &h(r), serde_json::json!(""), "", ["text", "file", "number", ""][r.next(4) as usize], r.next(2) as i64)),
                15 => Given::node(tree::slider("S", &h(r), serde_json::json!(1), "1", 0.0, 2.0, 1.0)),
                16 => Given::node(tree::check("C", &h(r), r.next(2) == 0, r.next(2) == 0)),
                17 => Given::node(tree::choice((0..r.next(3)).map(|i| format!("o{}", i)).collect(), &h(r), "o0", r.next(2) == 0)),
                18 => Given::node(tree::select((0..r.next(3)).map(|i| format!("o{}", i)).collect(), &h(r), "o1")),
                19 => {
                    let n = r.next(4) as usize;
                    let tz = ["", "America/New_York", "Nowhere/Never"][r.next(3) as usize];
                    let seek = if r.next(4) == 0 { None } else { Some(h(r)) };
                    Given::node(tree::chart(&times(n), "ts", &[], &[], "", f64::NAN, tz, 120.0, &[], &(), None, seek.as_deref()))
                }
                20 => Given::node(tree::widget("grid", serde_json::json!({"a": 1}), vec![("pick".into(), h(r))])),
                21 => Given::node(tree::progress(1.0, 2.0)),
                22 => Given::node(tree::icon("check", "", "").unwrap()),
                _ => Given::Text("t".into()),
            }
        }
        let mut r = Rng(7);
        let mut offering = 0;
        for i in 0..3000 {
            let kids = (0..1 + r.next(4)).map(|_| grow(&mut r, 3, &rows, &times, &handlers)).collect();
            let page = tree::element("stack", vec![], kids, TableState::default()).unwrap();
            let from_tree = Offers::of_tree(&page);
            let from_markup = Offers::of(&CrowVNode::Raw(tree::html(&page)).as_built());
            assert_eq!(from_tree, from_markup, "tree {}: {}", i, tree::html(&page));
            assert_eq!(from_tree, Offers::of(&tree::vnode(&page).as_built()), "tree {}", i);
            offering += usize::from(!from_tree.clicks.is_empty());
        }
        assert!(offering > 1500, "{}", offering);
    }

    /// A socket opens only from the app's own page; a page on another site
    /// (it deleted a session through finch's socket) is refused, and a
    /// client that is not a browser, sending no origin, is let through
    #[test]
    fn a_socket_opens_from_its_own_page_only() {
        assert!(origin_allowed(Some("http://127.0.0.1:3100"), Some("127.0.0.1:3100")));
        assert!(origin_allowed(Some("http://localhost:3100/"), Some("localhost:3100")));
        assert!(!origin_allowed(Some("https://evil.example"), Some("127.0.0.1:3100")));
        assert!(!origin_allowed(Some("http://127.0.0.1:3101"), Some("127.0.0.1:3100")), "another app's page");
        assert!(!origin_allowed(Some("null"), Some("127.0.0.1:3100")), "a sandboxed page");
        assert!(origin_allowed(None, Some("127.0.0.1:3100")));
    }

    /// What a render offered: clicks with their frozen arguments, bound
    /// inputs and selects by name — in elements, and in markup built as
    /// text (a chart's seek bars, a table's rows), unescaped as the browser
    /// sends them back. A helper no button names, a click with arguments
    /// the render did not freeze, and a fact no input binds are refused.
    #[test]
    fn a_render_offers_what_its_page_can_do() {
        let tree = CrowVNode::div(vec![
            CrowVNode::button(vec![CrowVNode::text("Play")]).on_click("toggle_play"),
            CrowVNode::button(vec![CrowVNode::text("10x")]).on_click_args("set_speed", "[10.0]"),
            CrowVNode::input().attr("data-crow-input", "__field:seek_pct"),
            CrowVNode::select_input(&["CHPT".to_string(), "IMRN".to_string()], "sym", "CHPT"),
            CrowVNode::choice_input(&["day".to_string(), "week".to_string()], "span", "day", false),
            CrowVNode::Raw("<select data-crow-change=\"__select:raw\"><option value=\"a&amp;b\">a&amp;b</option></select>".into()),
            CrowVNode::Raw("<svg><rect class=\"crow-seek\" data-crow-click=\"jump\" data-crow-args=\"[1788763600]\"/></svg>".into()),
            CrowVNode::Raw("<table><tbody><tr data-crow-click=\"focus\" data-crow-args=\"[&quot;IMRN&quot;]\"><td>IMRN</td></tr></tbody></table>".into()),
        ]);
        let offers = Offers::of(&tree);
        assert!(offers.allows("toggle_play", None));
        assert!(offers.allows("set_speed", Some("[10.0]")));
        assert!(!offers.allows("set_speed", Some("[99.0]")), "arguments the render did not freeze");
        assert!(offers.allows("__field:seek_pct", Some("50")));
        assert!(offers.allows("__select:sym", Some("CHPT")));
        // (a choice takes only a value it drew: a select's option, a
        // radio's value — in elements and in markup built as text)
        assert!(!offers.allows("__select:sym", Some("ZZZZ")), "a value the select did not offer");
        assert!(offers.allows("__field:span", Some("week")) && !offers.allows("__field:span", Some("year")), "a radio's values");
        assert!(offers.allows("__select:raw", Some("a&b")) && !offers.allows("__select:raw", Some("a")), "a select drawn as markup");
        assert!(offers.allows("jump", Some("[1788763600]")));
        assert!(offers.allows("focus", Some("[\"IMRN\"]")), "a table row's key, unescaped");
        assert!(!offers.allows("say", Some("[\"hi\"]")), "a helper no button names");
        assert!(!offers.allows("__field:session_id", Some("5")), "a fact no input binds");
        assert!(!offers.allows("delete_confirmed", None), "a confirmation's second step without its first");
    }

    /// crow dev's panel follows the session: its facts, the runtime's own
    /// left out; those a render changed, before and after (the first word
    /// changes nothing); the events it answers, a bound input by its fact;
    /// and the render's time and size
    #[test]
    fn the_dev_panel_follows_the_session() {
        let mut data: HashMap<String, serde_json::Value> = HashMap::new();
        data.insert("n".into(), serde_json::json!(0));
        data.insert("__pages".into(), serde_json::json!({}));
        let mut before = serde_json::Map::new();
        let first = dev_panel(&data, &mut before, Vec::new(), 0.0, 0);
        assert_eq!(first["panel"]["facts"], serde_json::json!({ "n": 0 }));
        assert_eq!(first["panel"]["changed"], serde_json::json!({}));
        data.insert("n".into(), serde_json::json!(1));
        let next = dev_panel(&data, &mut before, vec![dev_label("inc"), dev_label("__field:q"), dev_label("__sort")], 1.234, 90);
        assert_eq!(next["panel"]["changed"], serde_json::json!({ "n": [0, 1] }));
        assert_eq!(next["panel"]["events"], serde_json::json!(["inc", "q ← input", "sort"]));
        assert_eq!((next["panel"]["render_ms"].clone(), next["panel"]["bytes"].clone()), (serde_json::json!(1.2), serde_json::json!(90)));
        let quiet = dev_panel(&data, &mut before, Vec::new(), 0.5, 0);
        assert_eq!(quiet["panel"]["changed"], serde_json::json!({}), "a render that moved nothing");
    }

    /// What the page tells a reader on a keyboard or with a screen reader
    /// (spec, Accessibility): a field's label names its input, a click on
    /// an element the browser does not press makes it a tab stop with a
    /// button's role, the page says its language, and its script moves
    /// focus into a dialog and takes the page out of reach while it is
    /// reconnecting
    #[test]
    fn the_page_is_built_for_a_keyboard_and_a_screen_reader() {
        let f = CrowVNode::field_typed("Name", "name", "", "text", 0).to_html();
        assert!(f.contains("aria-label=\"Name\""), "{}", f);
        let t = CrowVNode::field_typed("Note", "note", "", "text", 3).to_html();
        assert!(t.contains("<textarea aria-label=\"Note\""), "{}", t);
        let s = CrowVNode::slider("Speed", "speed", "1", 0.0, 10.0, 1.0).to_html();
        assert!(s.contains("aria-label=\"Speed\""), "{}", s);
        let card = CrowVNode::div(vec![CrowVNode::text("card")]).on_click_args("open", "[3]").to_html();
        assert!(card.contains("role=\"button\"") && card.contains("tabindex=\"0\""), "{}", card);
        let b = CrowVNode::button(vec![CrowVNode::text("Go")]).on_click("go").to_html();
        assert!(!b.contains("role=") && !b.contains("tabindex"), "a button is pressed by the browser: {}", b);
        let page = page_shell("<p>hi</p>", &Head::default(), "");
        assert!(page.contains("<html lang=\"en\""), "{}", &page[..60]);
        let js = page_js(None, "/_ws", "0");
        assert!(js.contains("if (root) root.inert = on;"), "a reconnecting page takes no keyboard input");
        assert!(js.contains("function dialogs()") && js.contains("dialogs();\n    };"), "focus follows the dialogs after each render");
    }

    /// A sorted table's header orders its rows by its column, ascending,
    /// and a second press descending; each sorted table of a render keeps
    /// its own order, counted from the render's start (spec, Tables over
    /// frames)
    #[test]
    fn a_sorted_tables_order_is_the_sessions() {
        let mut s = CrowLiveState::new();
        s.begin_render();
        let first = s.table_sort();
        assert_eq!((first.index, first.by), (0, None), "the frame's own order");
        assert_eq!(s.table_sort().index, 1, "the render's second sorted table");
        s.sort_table(0, "px".to_string());
        assert_eq!(s.table_sorts().get(&0), Some(&("px".to_string(), false)));
        s.sort_table(0, "px".to_string());
        assert_eq!(s.table_sorts().get(&0), Some(&("px".to_string(), true)), "a second press");
        s.sort_table(0, "px".to_string());
        assert_eq!(s.table_sorts().get(&0), Some(&("px".to_string(), false)), "and a third, ascending again");
        s.sort_table(0, "sym".to_string());
        s.sort_table(1, "px".to_string());
        assert_eq!(s.table_sorts().get(&0), Some(&("sym".to_string(), false)), "another column starts ascending");
        s.begin_render();
        let again = s.table_sort();
        assert_eq!((again.index, again.by), (0, Some(("sym".to_string(), false))), "the next render counts from its start");
        assert_eq!(s.table_sort().by, Some(("px".to_string(), false)));
    }

    /// A closed modal offers nothing: its confirm button is in the page but
    /// hidden, so the second step of a confirmation is accepted only after
    /// the first step opened it (finch's "Delete session?" dialog)
    #[test]
    fn a_closed_modal_offers_nothing() {
        let page = |open: bool| {
            CrowVNode::div(vec![
                CrowVNode::button(vec![CrowVNode::text("Delete")]).on_click_args("ask_delete", "[7]"),
                CrowVNode::div(vec![CrowVNode::button(vec![CrowVNode::text("Delete")]).on_click("delete_confirmed")])
                    .attr("class", "modal")
                    .attr("data-open", if open { "true" } else { "false" }),
                CrowVNode::button(vec![CrowVNode::text("Hidden")]).on_click("secret").attr("hidden", "hidden"),
            ])
        };
        let closed = Offers::of(&page(false));
        assert!(closed.allows("ask_delete", Some("[7]")));
        assert!(!closed.allows("delete_confirmed", None), "the dialog is closed");
        assert!(!closed.allows("secret", None), "a hidden button");
        assert!(Offers::of(&page(true)).allows("delete_confirmed", None), "the dialog is open");
    }

    /// The page request parks its rendered session for the page's socket,
    /// which claims it once; a second claim (a reconnect) gets nothing and
    /// starts fresh
    #[test]
    fn a_page_session_is_claimed_once() {
        let pending = PendingSessions::default();
        let mut state = CrowLiveState::new();
        state.set("n", serde_json::json!(4));
        let head = Head { title: Some("Four".to_string()), metas: Vec::new() };
        let token = pending.park(Parked::new(PendingSessions::WAIT, state, CrowVNode::text("four"), head.clone(), Offers::default()));
        assert_eq!(token.len(), 32, "a random token: {}", token);
        let claimed = pending.claim(&token).expect("the page's socket claims its session");
        assert_eq!(claimed.state.get_i64("n", 0), 4);
        assert_eq!(claimed.vnode.to_html(), "four");
        assert_eq!(claimed.head, head, "and the head its render placed");
        assert!(!claimed.resumed, "a page's own session: its page already shows the render");
        assert!(pending.claim(&token).is_none(), "a token claims once");
        assert!(pending.claim("not-a-token").is_none());
    }

    /// A schedule asked for again while it runs runs once more when it ends,
    /// from the state its run left, however many ask meanwhile: three asks
    /// are two runs, the second reading the first's write (spec §15). A
    /// schedule in flight had been skipped, and the page had kept the first
    /// run's answer where the interpreter, running each inline, showed the
    /// latest.
    #[test]
    fn a_later_asked_while_it_runs_runs_once_more() {
        fn bump(s: &mut CrowLiveState) {
            std::thread::sleep(std::time::Duration::from_millis(150));
            let n = s.get_i64("n", 0);
            s.set("n", serde_json::json!(n + 1));
        }
        let mut state = CrowLiveState::new();
        state.session_id = next_session_id();
        state.set("n", serde_json::json!(0));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LaterDone>();
        state.later_tx = Some(tx);
        assert!(state.spawn_later("bump", bump));
        assert!(state.later_running("bump"));
        assert!(state.spawn_later("bump", bump), "asked again while it runs: taken, to run once more");
        assert!(state.spawn_later("bump", bump));
        let land = |state: &mut CrowLiveState, rx: &mut tokio::sync::mpsc::UnboundedReceiver<LaterDone>| {
            while let Ok(done) = rx.try_recv() {
                state.land(done, &mut Vec::new());
            }
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while state.later_running("bump") {
            assert!(std::time::Instant::now() < deadline, "the runs end");
            land(&mut state, &mut rx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        land(&mut state, &mut rx);
        assert_eq!(state.get_i64("n", -1), 2, "the run, then once more from its write");
        assert!(state.spawn_later("bump", bump), "and a schedule after it ended runs anew");
        while state.later_running("bump") {
            assert!(std::time::Instant::now() < deadline, "the run ends");
            land(&mut state, &mut rx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        land(&mut state, &mut rx);
        assert_eq!(state.get_i64("n", -1), 3);
    }

    /// A schedule is one transaction of its own, as a handler is, in both
    /// modes: what it holds for its commit — a notice, a file — reaches the
    /// page, and one that stops, or fails outright, lands nothing and says
    /// so (spec §15). The compiled page had taken the facts written before
    /// the stop, in silence, and no notice or file of any schedule.
    #[test]
    fn a_schedule_lands_whole_or_not_at_all() {
        fn says(s: &mut CrowLiveState) {
            s.set("n", serde_json::json!(1));
            s.notice("the work is done".to_string());
            s.download("work.csv", b"a,b".to_vec());
        }
        fn stops(s: &mut CrowLiveState) {
            s.set("n", serde_json::json!(5));
            s.notice("not said".to_string());
            s.stop("stops stopped: no number".to_string());
        }
        fn breaks(s: &mut CrowLiveState) {
            s.set("n", serde_json::json!(7));
            panic!("map has no key 'b'");
        }
        let mut state = CrowLiveState::new();
        state.session_id = next_session_id();
        state.set("n", serde_json::json!(0));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LaterDone>();
        state.later_tx = Some(tx);
        let mut run = |state: &mut CrowLiveState, name: &str, f: fn(&mut CrowLiveState)| {
            assert!(state.spawn_later(name, f));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while state.later_running(name) {
                assert!(std::time::Instant::now() < deadline, "the run ends");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            while let Ok(done) = rx.try_recv() {
                state.land(done, &mut Vec::new());
            }
            state.notice.take().map(|(text, _)| text).unwrap_or_default()
        };
        assert_eq!(run(&mut state, "says", says), "the work is done");
        assert_eq!(state.get_i64("n", -1), 1);
        assert_eq!(std::mem::take(&mut state.downloads), [("work.csv".to_string(), b"a,b".to_vec())]);
        for (name, f) in [("stops", stops as fn(&mut CrowLiveState)), ("breaks", breaks)] {
            let told = run(&mut state, name, f);
            assert!(told.starts_with(&format!("{} stopped, and nothing changed", name)), "{}", told);
            assert_eq!(state.get_i64("n", -1), 1, "{} landed nothing", name);
        }
    }

    /// Work that schedules other work ends with its page: two functions that
    /// schedule each other had run for as long as the program did.
    #[test]
    fn scheduled_work_ends_with_its_page() {
        use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
        static RUNS: AtomicU64 = AtomicU64::new(0);
        fn tick(s: &mut CrowLiveState) {
            RUNS.fetch_add(1, SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(5));
            s.spawn_later("tock", tock);
        }
        fn tock(s: &mut CrowLiveState) {
            RUNS.fetch_add(1, SeqCst);
            s.spawn_later("tick", tick);
        }
        let mut state = CrowLiveState::new();
        state.session_id = next_session_id();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<LaterDone>();
        state.later_tx = Some(tx);
        assert!(state.spawn_later("tick", tick));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while RUNS.load(SeqCst) < 6 {
            assert!(std::time::Instant::now() < deadline, "each goes on while its page is there");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(rx);
        loop {
            let ran = RUNS.load(SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(400));
            if RUNS.load(SeqCst) == ran {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "they go on for nobody");
        }
    }

    /// A schedule's thread holds as deep a recursion as a handler's: the
    /// whole program had ended, its stack overflown.
    #[test]
    fn a_schedule_recurses_as_deep_as_a_handler() {
        #[inline(never)]
        fn down(k: u64, pad: [u64; 64]) -> u64 {
            let next = std::hint::black_box(pad.map(|x| x ^ k));
            if k == 0 { next[0] } else { down(k - 1, next) + next[1] % 2 }
        }
        fn dive(s: &mut CrowLiveState) {
            let _ = std::hint::black_box(down(crow_runtime::stops::DEPTH as u64, [1; 64]));
            s.set("deep", serde_json::json!(true));
        }
        let mut state = CrowLiveState::new();
        state.session_id = next_session_id();
        state.set("deep", serde_json::json!(false));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LaterDone>();
        state.later_tx = Some(tx);
        assert!(state.spawn_later("dive", dive));
        let done = rx.blocking_recv().expect("the run lands");
        state.land(done, &mut Vec::new());
        assert_eq!(state.get("deep"), Some(serde_json::json!(true)));
    }

    /// A handler that fails outright rolls its transaction back before its
    /// thread is let go: the transaction had stayed open there, its rows
    /// locked, and an in-memory database had kept what the handler wrote.
    #[test]
    fn a_handler_that_breaks_off_ends_its_transaction() {
        thread_local! {
            static OPEN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
            static ENDED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
        }
        crow_runtime::txn::register(crow_runtime::txn::Hooks {
            begin: || OPEN.with(|o| o.set(Some(true))),
            finish: |commit| {
                OPEN.with(|o| o.set(None));
                ENDED.with(|e| e.set(Some(commit)));
                Ok(())
            },
        });
        let state = CrowLiveState::new();
        let broke = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_handler(state.working_copy(), "breaks", None, &|_: &mut CrowLiveState, _: &str, _: Option<&str>| panic!("map has no key 'b'"))));
        assert!(broke.is_err());
        assert_eq!((OPEN.with(|o| o.get()), ENDED.with(|e| e.get())), (None, Some(false)), "rolled back");
        let _ = run_handler(state.working_copy(), "works", None, &|_: &mut CrowLiveState, _: &str, _: Option<&str>| {});
        assert_eq!((OPEN.with(|o| o.get()), ENDED.with(|e| e.get())), (None, Some(true)));
    }

    /// A session whose socket closed waits for its tab under the token the
    /// tab was given, once, and comes back as a resumed session
    #[test]
    fn a_session_waits_for_its_tab_under_its_token() {
        let pending = PendingSessions::default();
        let mut state = CrowLiveState::new();
        state.set("n", serde_json::json!(9));
        let waiting = |state: CrowLiveState, wait: std::time::Duration| Parked { resumed: true, ..Parked::new(wait, state, CrowVNode::text("nine"), Head::default(), Offers::default()) };
        pending.park_as("tabtoken".to_string(), waiting(state, PendingSessions::GRACE));
        let back = pending.claim("tabtoken").expect("the tab resumes its session");
        assert_eq!(back.state.get_i64("n", 0), 9, "the same facts");
        assert!(back.resumed, "a resumed session is sent its render");
        assert!(pending.claim("tabtoken").is_none(), "the token is good once");
        pending.park_as("gone".to_string(), waiting(CrowLiveState::new(), std::time::Duration::ZERO));
        assert!(pending.claim("gone").is_none(), "a session past its wait is gone");
    }

    /// The page says when its socket is down and takes no input then, and
    /// every message goes through the one guarded send
    #[test]
    fn the_page_shows_when_it_is_offline() {
        let js = live_js_for("/_ws/", "abc");
        assert!(js.contains("pageToken = 'abc'"), "the socket carries the page's token");
        assert!(js.contains("sessionStorage.getItem(key())"), "and the tab's own session's");
        assert!(js.contains("var path = '/_ws/';"), "{}", js);
        // a link opens its address's session; a reload resumes the tab's
        assert!(js.contains("if (first && navigated) return '';"), "{}", js);
        assert!(js.contains("nav.type === 'navigate'"), "{}", js);
        // a page whose socket follows its address
        let js = page_js(Some("/_ws"), "/_ws/card/:card", "abc");
        assert!(js.contains("var path = '/_ws' + location.pathname;"), "{}", js);
        assert!(js.contains("if (msg.head) applyHead(msg.head);"), "{}", js);
        assert!(js.contains("r.setAttribute('data-crow-offline', '')"));
        assert!(js.contains("ws.onclose = function() {\n      offline(true);"), "{}", js);
        assert!(js.contains("if (ws && ws.readyState === 1)"));
        assert_eq!(js.matches("ws.send(").count(), 1, "one guarded send: {}", js);
        let page = page_shell("<p>hi</p>", &Head::default(), &js);
        assert!(page.contains("html[data-crow-offline] #crow-root{opacity:.5;pointer-events:none"));
        assert!(page.contains("reconnecting\u{2026}"));
    }

    /// A counter page for the served tests: `inc` takes no arguments, `set`
    /// freezes one, `name` is a bound field, and `secret` is a handler no
    /// element names. The render shows the session's tick.
    fn counter_router() -> axum::Router {
        let mut initial = CrowLiveState::new();
        initial.set("n", serde_json::json!(0));
        initial.set("name", serde_json::json!(""));
        let render = |s: &CrowLiveState| {
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("n={} name={} tick={}", s.get_i64("n", 0), s.get_str("name", ""), s.tick))]),
                CrowVNode::button(vec![CrowVNode::text("inc")]).on_click("inc"),
                CrowVNode::button(vec![CrowVNode::text("seven")]).on_click_args("set", "[7]"),
                CrowVNode::input().attr("data-crow-input", "__field:name"),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, value: Option<&str>| match event {
            "inc" => {
                let n = s.get_i64("n", 0);
                s.set("n", serde_json::json!(n + 1));
            }
            "set" => {
                let v: Vec<i64> = serde_json::from_str(value.unwrap_or("[0]")).unwrap_or(vec![0]);
                s.set("n", serde_json::json!(v[0]));
            }
            "secret" => s.set("n", serde_json::json!(-1)),
            _ => {}
        };
        CrowLiveView::new("/_ws/", initial, render, handle).into_router("/")
    }

    /// The page a socket's messages make, as the browser keeps it: a whole
    /// page replaces it, changes apply to it. Whether `m` was a render.
    fn follow_page(page: &mut CrowVNode, m: &serde_json::Value) -> bool {
        if let Some(h) = m["html"].as_str() {
            *page = CrowVNode::raw(h).as_built();
            true
        } else if m["type"] == "patches" {
            let changes = m["patches"].as_array().cloned().unwrap_or_default();
            page.apply(&changes).unwrap_or_else(|e| panic!("the changes fit the page: {}", e));
            true
        } else {
            false
        }
    }

    /// The page a served document holds, as its socket's first state.
    fn served_root(document: &str) -> CrowVNode {
        let inner = document
            .split("<div id=\"crow-root\">")
            .nth(1)
            .and_then(|rest| rest.rsplit_once("</div>\n<script>").map(|(inner, _)| inner.to_string()))
            .unwrap_or_default();
        CrowVNode::raw(&inner).as_built()
    }

    fn slow_router() -> axum::Router {
        let mut initial = CrowLiveState::new();
        initial.set("slow", serde_json::json!(0));
        initial.set("quick", serde_json::json!(0));
        let render = |s: &CrowLiveState| {
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("slow={} quick={}", s.get_i64("slow", 0), s.get_i64("quick", 0)))]),
                CrowVNode::button(vec![CrowVNode::text("slow")]).on_click("slow"),
                CrowVNode::button(vec![CrowVNode::text("quick")]).on_click("quick"),
                CrowVNode::form(vec![
                    CrowVNode::input().attr("type", "text").attr("data-crow-input", "__field:q"),
                    CrowVNode::button(vec![CrowVNode::text("Send")]),
                    CrowVNode::button(vec![CrowVNode::text("Clear")]).attr("type", "button"),
                ])
                .on_submit("sent"),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| match event {
            "sent" => {
                std::thread::sleep(std::time::Duration::from_millis(600));
                let n = s.get_i64("slow", 0);
                s.set("slow", serde_json::json!(n + 1));
            }
            "slow" => {
                std::thread::sleep(std::time::Duration::from_millis(600));
                let n = s.get_i64("slow", 0);
                s.set("slow", serde_json::json!(n + 1));
            }
            "quick" => {
                let n = s.get_i64("quick", 0);
                s.set("quick", serde_json::json!(n + 1));
            }
            _ => {}
        };
        CrowLiveView::new("/_ws/", initial, render, handle).into_router("/")
    }

    /// A tab as the served tests drive one: its socket, the token it was
    /// last given and the page it was last sent whole.
    struct Tab {
        ws: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
        token: String,
        html: String,
    }

    impl Tab {
        /// Open a socket with this query, read to its session's token.
        fn open(port: u16, query: &str) -> Tab {
            let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/{}", port, query)).expect("the socket opens");
            if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                s.set_read_timeout(Some(std::time::Duration::from_millis(100))).unwrap();
            }
            let mut tab = Tab { ws, token: String::new(), html: String::new() };
            tab.until(|m| m["type"] == "session");
            tab
        }

        fn send(&mut self, event: &str) {
            self.ws.send(tungstenite::Message::Text(event.to_string().into())).unwrap();
        }

        /// Close the socket as a page that goes does, answering its token.
        fn close(mut self) -> String {
            let _ = self.ws.close(None);
            let _ = self.ws.flush();
            self.token
        }

        /// The next message `wanted` answers yes to, within ten seconds.
        fn until(&mut self, wanted: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
            let by = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < by {
                match self.ws.read() {
                    Ok(tungstenite::Message::Text(t)) => {
                        let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                        if let Some(k) = m["token"].as_str() {
                            self.token = k.to_string();
                        }
                        if let Some(h) = m["html"].as_str() {
                            self.html = h.to_string();
                        }
                        if wanted(&m) {
                            return m;
                        }
                    }
                    Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(e) => panic!("the socket ended: {}", e),
                    Ok(_) => {}
                }
            }
            panic!("no such message; the page: {}", self.html);
        }
    }

    /// A form's slow handler shows on the page as a slow click's does: the
    /// render that answers the submit has the form busy and the button that
    /// submits it disabled and busy, and no other button (a form's button
    /// had looked dead for the seconds its handler took: finchdash's Scan,
    /// Quote, Start session). The page marks the submitter busy the moment
    /// it submits, numbered as a click is, until the answer arrives.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slow_forms_button_shows_it_is_working() {
        let script = page_js(None, "/_ws/", "");
        assert!(script.contains("send({event: ev, form: data, seq: n})") && script.contains("e.submitter"), "the submit is numbered and its button marked");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, slow_router()).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use tungstenite::Message as M;
            let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/", port)).expect("the socket opens");
            if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
            }
            let mut read = || -> serde_json::Value {
                loop {
                    match ws.read() {
                        Ok(M::Text(t)) => {
                            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                            if m["type"] != "session" {
                                return m;
                            }
                        }
                        other => panic!("expected a message, got {:?}", other),
                    }
                }
            };
            let mut page = CrowVNode::text("");
            assert!(follow_page(&mut page, &read()));
            drop(read);
            ws.send(M::Text(r#"{"event":"sent","form":{},"seq":1}"#.into())).unwrap();
            let mut read = || -> serde_json::Value {
                loop {
                    match ws.read() {
                        Ok(M::Text(t)) => {
                            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                            if m["type"] != "session" {
                                return m;
                            }
                        }
                        other => panic!("expected a message, got {:?}", other),
                    }
                }
            };
            let working = read();
            assert!(follow_page(&mut page, &working), "the page answers the submit with a render: {}", working);
            let html = page.to_html();
            assert!(html.contains("slow=0"), "nothing landed yet: {}", html);
            let form = html.split("<form").nth(1).and_then(|f| f.split("</form>").next()).unwrap_or_default().to_string();
            assert!(form.split('>').next().unwrap_or_default().contains("aria-busy=\"true\""), "the form is busy: {}", form);
            let send = form.split("<button").find(|b| b.contains(">Send")).unwrap_or_default();
            assert!(send.contains("disabled") && send.contains("aria-busy=\"true\""), "the button that submits it shows it is working: {}", form);
            let clear = form.split("<button").find(|b| b.contains(">Clear")).unwrap_or_default();
            assert!(!clear.contains("aria-busy"), "a button that submits nothing is not: {}", form);
            let slow = html.split("<button").find(|b| b.contains("data-crow-click=\"slow\"")).unwrap_or_default();
            assert!(!slow.contains("aria-busy"), "nor a click's button: {}", html);
            let mut last = String::new();
            loop {
                let m = read();
                if follow_page(&mut page, &m) {
                    last = page.to_html();
                }
                if m["ack"].as_u64() == Some(1) {
                    break;
                }
            }
            assert!(last.contains("slow=1") && !last.contains("aria-busy"), "it ran, and nothing is busy after: {}", last);
        })
        .await
        .unwrap();
    }

    /// A slow handler runs off the page's loop: the page answers the click at
    /// once with the button working, a second click on it is dropped, and
    /// another click waits its turn (session-layer-design.md §3.3)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slow_handler_runs_off_the_page() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, slow_router()).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use tungstenite::Message as M;
            let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/", port)).expect("the socket opens");
            if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
            }
            // the page's messages, the session's resume token aside
            let mut read = || -> serde_json::Value {
                loop {
                    match ws.read() {
                        Ok(M::Text(t)) => {
                            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                            if m["type"] != "session" {
                                return m;
                            }
                        }
                        other => panic!("expected a message, got {:?}", other),
                    }
                }
            };
            let first = read();
            let mut page = CrowVNode::text("");
            assert!(follow_page(&mut page, &first) && page.to_html().contains("slow=0"));
            drop(read);
            let t0 = std::time::Instant::now();
            ws.send(M::Text(r#"{"event":"slow","seq":1}"#.into())).unwrap();
            // the second click of a double-click, while the first runs
            std::thread::sleep(std::time::Duration::from_millis(200));
            ws.send(M::Text(r#"{"event":"slow","seq":2}"#.into())).unwrap();
            ws.send(M::Text(r#"{"event":"quick","seq":3}"#.into())).unwrap();
            // the page's messages, the session's resume token aside
            let mut read = || -> serde_json::Value {
                loop {
                    match ws.read() {
                        Ok(M::Text(t)) => {
                            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                            if m["type"] != "session" {
                                return m;
                            }
                        }
                        other => panic!("expected a message, got {:?}", other),
                    }
                }
            };
            let working = read();
            assert!(follow_page(&mut page, &working), "the page answers the click with a render: {}", working);
            let html = page.to_html();
            assert!(t0.elapsed() < std::time::Duration::from_millis(500), "answered while the handler runs");
            assert!(html.contains("slow=0"), "nothing landed yet: {}", html);
            let slow_button = html.split("<button").find(|b| b.contains("data-crow-click=\"slow\"")).unwrap();
            assert!(slow_button.contains("disabled") && slow_button.contains("aria-busy=\"true\""), "the button shows it is working: {}", slow_button);
            let mut acks = Vec::new();
            let mut last = String::new();
            while !acks.contains(&3) {
                let m = read();
                if let Some(n) = m["ack"].as_u64() {
                    acks.push(n);
                }
                if follow_page(&mut page, &m) {
                    last = page.to_html();
                }
            }
            assert!(acks.contains(&2), "the second click on the running handler was answered: {:?}", acks);
            assert!(last.contains("slow=1 quick=1"), "the handler ran once, then the waiting click: {}", last);
        })
        .await
        .unwrap();
    }

    /// A session outlives its socket: the tab comes back with its token and
    /// finds its facts; the token was good once (session-layer-design.md §3.8)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_session_survives_its_socket() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, counter_router()).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use tungstenite::Message as M;
            type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
            let open = |q: &str| -> Ws {
                let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/{}", port, q)).expect("the socket opens");
                if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                    s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
                }
                ws
            };
            // (the first render, the session's token)
            let hello = |ws: &mut Ws| -> (String, String) {
                let (mut html, mut token) = (String::new(), String::new());
                while html.is_empty() || token.is_empty() {
                    if let Ok(M::Text(t)) = ws.read() {
                        let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                        if let Some(h) = m["html"].as_str() { html = h.to_string(); }
                        if let Some(k) = m["token"].as_str() { token = k.to_string(); }
                    }
                }
                (html, token)
            };
            let mut ws = open("");
            let (first, token) = hello(&mut ws);
            assert!(first.contains("n=0"));
            ws.send(M::Text(r#"{"event":"inc","seq":1}"#.into())).unwrap();
            loop {
                if let Ok(M::Text(t)) = ws.read() {
                    if t.contains("n=1") { break; }
                }
            }
            ws.close(None).unwrap();
            let _ = ws.read();
            std::thread::sleep(std::time::Duration::from_millis(200));
            // the tab comes back with its token: the same session, a new token
            let mut back = open(&format!("?t={}", token));
            let (html, next) = hello(&mut back);
            assert!(html.contains("n=1"), "the session came back: {}", html);
            assert_ne!(next, token, "every connect replaces the token");
            // (a page that has its new token says so — a browser answers the
            // server's ping by itself; one that says nothing may have been
            // lost before the token came)
            back.send(M::Text(r#"{"event":"__resync","seq":1}"#.into())).unwrap();
            loop {
                if let Ok(M::Text(t)) = back.read() {
                    if t.contains("n=1") { break; }
                }
            }
            // the old token resumes nothing: a fresh session
            let mut stale = open(&format!("?t={}", token));
            let (fresh, _) = hello(&mut stale);
            assert!(fresh.contains("n=0"), "a used token starts fresh: {}", fresh);
        })
        .await
        .unwrap();
    }

    /// A page whose work outlasts a reload: a slow click, a quick one, and one
    /// that schedules a slow run for later.
    fn away_router() -> axum::Router {
        let mut initial = CrowLiveState::new();
        for fact in ["n", "slow", "late"] {
            initial.set(fact, serde_json::json!(0));
        }
        let render = |s: &CrowLiveState| {
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("n={} slow={} late={}", s.get_i64("n", 0), s.get_i64("slow", 0), s.get_i64("late", 0)))]),
                CrowVNode::button(vec![CrowVNode::text("inc")]).on_click("inc"),
                CrowVNode::button(vec![CrowVNode::text("slow")]).on_click("slow"),
                CrowVNode::button(vec![CrowVNode::text("late")]).on_click("late"),
            ])
        };
        let slow = std::time::Duration::from_millis(700);
        let handle = move |s: &mut CrowLiveState, event: &str, _: Option<&str>| match event {
            "inc" => s.set("n", serde_json::json!(s.get_i64("n", 0) + 1)),
            "slow" => {
                std::thread::sleep(slow);
                s.set("slow", serde_json::json!(s.get_i64("slow", 0) + 1));
            }
            "late" => {
                s.spawn_later("work", |s| {
                    std::thread::sleep(std::time::Duration::from_millis(700));
                    s.set("late", serde_json::json!(1));
                });
            }
            _ => {}
        };
        CrowLiveView::new("/_ws/", initial, render, handle).into_router("/")
    }

    /// What a page sent is done though its socket closes: a click made as the
    /// tab went, the clicks waiting behind a handler at work, a `later` run
    /// under way. The first two had been dropped, and the tab came back to a
    /// page drawn before the rest landed, its button still busy.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_closed_socket_loses_nothing_its_page_sent() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, away_router()).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let away = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));
            let mut tab = Tab::open(port, "");
            tab.send(r#"{"event":"inc","seq":1}"#);
            let token = tab.close();
            away(400);
            let mut tab = Tab::open(port, &format!("?t={}", token));
            assert!(tab.html.contains("n=1 slow=0"), "{}", tab.html);
            // (what waits behind a handler, and the page its end leaves)
            tab.send(r#"{"event":"slow","seq":1}"#);
            tab.send(r#"{"event":"inc","seq":2}"#);
            let token = tab.close();
            away(1200);
            let mut tab = Tab::open(port, &format!("?t={}", token));
            assert!(tab.html.contains("n=2 slow=1"), "{}", tab.html);
            assert!(!tab.html.contains("aria-busy"), "nothing is at work: {}", tab.html);
            tab.send(r#"{"event":"late","seq":1}"#);
            tab.until(|m| m["ack"] == 1);
            let token = tab.close();
            away(1200);
            let mut tab = Tab::open(port, &format!("?t={}", token));
            if !tab.html.contains("late=1") {
                tab.until(|m| m.to_string().contains("late=1"));
            }
        })
        .await
        .unwrap();
    }

    /// A tab that reloads takes its session as it stands: with a handler at
    /// work, twice at once, or with its last connection lost without a word.
    /// Each had started afresh, what the reader had done gone. A copy of the
    /// tab still starts its own, and the tab keeps its session.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_tab_that_reloads_takes_its_session_as_it_stands() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, away_router()).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut tab = Tab::open(port, "");
            tab.send(r#"{"event":"inc","seq":1}"#);
            tab.until(|m| m["ack"] == 1);
            // a handler at work: the page shows it at work, and then its end
            tab.send(r#"{"event":"slow","seq":2}"#);
            tab.send(r#"{"event":"inc","seq":3}"#);
            tab.until(|m| m.to_string().contains("aria-busy"));
            let token = tab.close();
            let mut tab = Tab::open(port, &format!("?t={}", token));
            assert!(tab.html.contains("n=1 slow=0") && tab.html.contains("aria-busy"), "{}", tab.html);
            let landed = tab.until(|m| m.to_string().contains("slow=1"));
            assert!(landed["ack"].is_null(), "the clicks were another page's: {}", landed);
            assert!(landed.to_string().contains("n=2"), "{}", landed);
            // twice at once: the first of the two never heard its new token
            let token = tab.close();
            for _ in 0..2 {
                drop(tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/?t={}", port, token)).unwrap());
            }
            let lost = Tab::open(port, &format!("?t={}", token));
            assert!(lost.html.contains("n=2 slow=1"), "{}", lost.html);
            // lost again before its page had the new token: it says nothing,
            // and the tab comes with the token it came with before
            let tab = Tab::open(port, &format!("?t={}", token));
            assert!(tab.html.contains("n=2 slow=1"), "{}", tab.html);
            // a connection lost without a word: it is open here, and says nothing
            let mut back = Tab::open(port, &format!("?t={}", tab.token));
            assert!(back.html.contains("n=2 slow=1"), "{}", back.html);
            // a copy of a tab that is there
            let token = back.token.clone();
            let copy = std::thread::spawn(move || Tab::open(port, &format!("?t={}", token)));
            while !copy.is_finished() {
                let _ = back.ws.read();
            }
            let copy = copy.join().unwrap();
            assert!(copy.html.contains("n=0 slow=0"), "{}", copy.html);
            back.send(r#"{"event":"inc","seq":1}"#);
            back.until(|m| m.to_string().contains("n=3"));
            drop((lost, tab));
        })
        .await
        .unwrap();
    }

    /// What waits behind a handler at work has a bound: what a client sent
    /// meanwhile had all been kept, 120 MB of it, and written to the log
    /// after. Its socket closes, and its tab finds the session by another.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_client_that_sends_on_and_on_is_let_go() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, away_router()).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut tab = Tab::open(port, "");
            tab.send(r#"{"event":"inc","seq":1}"#);
            tab.until(|m| m["ack"] == 1);
            tab.send(r#"{"event":"slow","seq":2}"#);
            let much = serde_json::json!({ "event": "x".repeat(1 << 20) }).to_string();
            let taken = (0..200).take_while(|_| tab.ws.send(tungstenite::Message::Text(much.clone().into())).is_ok()).count();
            assert!(taken < 200, "the server kept all of it");
            let back = Tab::open(port, &format!("?t={}", tab.token));
            assert!(back.html.contains("n=1 slow=1"), "{}", back.html);
        })
        .await
        .unwrap();
    }

    /// What a client sent is logged on one line, and its start alone: an
    /// event's name had forged a line of the log's own.
    #[test]
    fn what_a_client_sent_is_logged_on_one_line() {
        assert_eq!(sent_text("inc"), "inc");
        assert_eq!(sent_text("x\ncrow live: more stopped"), "x\\ncrow live: more stopped");
        let long = sent_text(&"é".repeat(5000));
        assert!(long.chars().count() == 81 && long.ends_with('…'), "{}", long);
    }

    /// A server of rows on a port of its own, its answers by path: `/slow`
    /// after two seconds, `/refused` a 500 whose body reads as rows (as
    /// `/breaks` is from its third ask on), any other its count of asks.
    /// Answers its address and the asks so far.
    fn rows_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<(String, std::time::Instant)>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let asks = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asks.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let seen = seen.clone();
                std::thread::spawn(move || {
                    let mut s = s;
                    let mut head = [0u8; 4096];
                    let n = s.read(&mut head).unwrap_or(0);
                    let path = String::from_utf8_lossy(&head[..n]).split(' ').nth(1).unwrap_or("").to_string();
                    let n = {
                        let mut seen = seen.lock().unwrap();
                        seen.push((path.clone(), std::time::Instant::now()));
                        seen.iter().filter(|(p, _)| *p == path).count()
                    };
                    if path == "/slow" {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                    let status = if path == "/refused" || (path == "/breaks" && n > 2) { "500 Internal Server Error" } else { "200 OK" };
                    let body = format!("[{{\"n\": {}}}]", n);
                    let _ = write!(s, "HTTP/1.1 {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", status, body.len(), body);
                });
            }
        });
        (at, asks)
    }

    /// A page of one counter, with sources: `inc` counts, and what the
    /// session was last told shows.
    fn sourced_router(sources: impl Fn(&mut CrowLiveState)) -> axum::Router {
        let mut initial = CrowLiveState::new();
        initial.set("n", serde_json::json!(0));
        sources(&mut initial);
        let render = |s: &CrowLiveState| {
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("n={}", s.get_i64("n", 0)))]),
                CrowVNode::button(vec![CrowVNode::text("+")]).on_click("inc"),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| {
            if event == "inc" {
                let n = s.get_i64("n", 0);
                s.set("n", serde_json::json!(n + 1));
            }
        };
        CrowLiveView::new("/_ws/", initial, render, handle).into_router("/")
    }

    /// Each polled source is asked its own seconds apart: one tick shared
    /// at the shortest had asked a source of 3 s beside one of 2 s only
    /// when both came due, every 6 s, and a source of 0 s ended the loop
    /// that serves the page. A source that answers slowly keeps no click
    /// waiting: the loop had waited for its answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn polled_sources_keep_their_own_time() {
        let (at, asks) = rows_server();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let from = at.clone();
        let router = sourced_router(move |s| {
            s.register_poll("two", &format!("{}/two", from), 2, Vec::new());
            s.register_poll("three", &format!("{}/three", from), 3, Vec::new());
            s.register_poll("got", &format!("{}/slow", from), 0, Vec::new());
        });
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut tab = Tab::open(port, "");
            let opened = std::time::Instant::now();
            let mut waits = Vec::new();
            for seq in 1..=12u64 {
                let clicked = std::time::Instant::now();
                tab.send(&format!(r#"{{"event":"inc","seq":{}}}"#, seq));
                tab.until(|m| m["ack"].as_u64() == Some(seq));
                waits.push(clicked.elapsed().as_millis());
                std::thread::sleep(std::time::Duration::from_millis(600));
            }
            assert!(waits.iter().all(|ms| *ms < 1500), "no click waits for the slow source: {:?}", waits);
            // (from the page's own socket: its first render asked each once)
            let of = |path: &str| asks.lock().unwrap().iter().filter(|(p, at)| p == path && *at > opened).count();
            let secs = opened.elapsed().as_secs() as usize;
            assert!((secs / 3).abs_diff(of("/three")) <= 1, "a source of 3 s in {} s: {}", secs, of("/three"));
            assert!((secs / 2).abs_diff(of("/two")) <= 1, "a source of 2 s in {} s: {}", secs, of("/two"));
            assert!(of("/slow") >= 2, "a source of 0 s is asked each second it has answered: {}", of("/slow"));
        })
        .await
        .unwrap();
    }

    /// A source its server refuses has no rows, as a reader's refusal is its
    /// error: a 500 whose body read as rows had been the page's data.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_source_is_no_data() {
        let (at, _) = rows_server();
        let source = |path: &str| DataSource { url: format!("{}{}", at, path), key: "got".to_string(), interval_secs: None, expected: Vec::new() };
        assert!(ask_source(&source("/rows")).await.is_ok());
        let why = ask_source(&source("/refused")).await.unwrap_err();
        assert!(why.ends_with("/refused: the server answered 500 Internal Server Error"), "{}", why);
    }

    /// A polled source that starts to fail is told to the reader as it does:
    /// the log alone had it, and the page went on showing the old rows.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_source_that_starts_to_fail_is_told() {
        let (at, _) = rows_server();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let router = sourced_router(move |s| s.register_poll("got", &format!("{}/breaks", at), 1, Vec::new()));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut tab = Tab::open(port, "");
            assert!(!tab.html.contains("stopped"), "{}", tab.html);
            tab.until(|m| m.to_string().contains("got stopped, and nothing changed"));
        })
        .await
        .unwrap();
    }

    /// page[…, init = f]: a session starting on the page runs f once,
    /// after its address is read and before its first render, as a
    /// handler runs; a click, a resync and a tab coming back to its session
    /// run nothing, and an init that stops lands nothing and is told
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_s_init_runs_once_as_a_session_opens() {
        let mut initial = CrowLiveState::new();
        initial.set("n", serde_json::json!(0));
        initial.set("opened", serde_json::json!(0));
        initial.set("seen", serde_json::json!(""));
        let render = |s: &CrowLiveState| {
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("n={} opened={} seen={}", s.get_i64("n", 0), s.get_i64("opened", 0), s.get_str("seen", "")))]),
                CrowVNode::button(vec![CrowVNode::text("inc")]).on_click("inc"),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, _value: Option<&str>| match event {
            "inc" => {
                let n = s.get_i64("n", 0);
                s.set("n", serde_json::json!(n + 1));
            }
            "open" => {
                let opened = s.get_i64("opened", 0);
                s.set("opened", serde_json::json!(opened + 1));
                // the address is read before init runs
                let seen = s.get_i64("n", 0).to_string();
                s.set("seen", serde_json::json!(seen));
            }
            "refuse" => {
                s.set("opened", serde_json::json!(99));
                s.stop("refuse stopped: no".to_string());
            }
            _ => {}
        };
        let router = CrowLiveView::new("/_ws/", initial.clone(), render, handle).with_url(vec![("n", "n")]).with_init("open").into_router("/")
            .merge(CrowLiveView::new("/_ws/stops", initial, render, handle).with_init("refuse").into_router("/stops"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use tungstenite::Message as M;
            type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
            let get = |path: &str| -> String {
                let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                std::io::Write::write_all(&mut s, format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n", path).as_bytes()).unwrap();
                let mut out = String::new();
                std::io::Read::read_to_string(&mut s, &mut out).unwrap();
                out
            };
            // the page's first render has run init, from the address
            let page = get("/?n=4");
            assert!(page.contains("n=4 opened=1 seen=4"), "{}", page);
            // an init that stops lands nothing, and the reader is told
            let stopped = get("/stops");
            assert!(stopped.contains("opened=0"), "{}", stopped);
            assert!(stopped.contains("refuse stopped, and nothing changed"), "{}", stopped);
            let open = |q: &str| -> Ws {
                let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/{}", port, q)).expect("the socket opens");
                if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                    s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
                }
                ws
            };
            let hello = |ws: &mut Ws| -> (String, String) {
                let (mut html, mut token) = (String::new(), String::new());
                while html.is_empty() || token.is_empty() {
                    if let Ok(M::Text(t)) = ws.read() {
                        let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                        if let Some(h) = m["html"].as_str() { html = h.to_string(); }
                        if let Some(k) = m["token"].as_str() { token = k.to_string(); }
                    }
                }
                (html, token)
            };
            // a socket with no page's token is a fresh session: it runs init
            let mut ws = open("?q=n%3D2");
            let (first, token) = hello(&mut ws);
            assert!(first.contains("n=2 opened=1 seen=2"), "{}", first);
            // a click and a resync render again, and run nothing more
            ws.send(M::Text(r#"{"event":"inc","seq":1}"#.into())).unwrap();
            ws.send(M::Text(r#"{"event":"__resync","seq":2}"#.into())).unwrap();
            ws.send(M::Text(r#"{"event":"inc","seq":3}"#.into())).unwrap();
            loop {
                if let Ok(M::Text(t)) = ws.read() {
                    assert!(!t.contains("opened=2"), "{}", t);
                    if t.contains("n=4") { break; }
                }
            }
            ws.close(None).unwrap();
            let _ = ws.read();
            std::thread::sleep(std::time::Duration::from_millis(200));
            // the tab coming back to its session runs nothing
            let mut back = open(&format!("?t={}", token));
            let (html, _) = hello(&mut back);
            assert!(html.contains("n=4 opened=1"), "the session came back as it was: {}", html);
        })
        .await
        .unwrap();
    }

    /// What a page's `init` schedules lands on the page that opens, a
    /// socket's own fresh session too: it had run, and landed nowhere.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_an_init_schedules_lands() {
        fn work(s: &mut CrowLiveState) {
            std::thread::sleep(std::time::Duration::from_millis(100));
            s.set("rows", serde_json::json!("landed"));
        }
        let mut initial = CrowLiveState::new();
        initial.set("rows", serde_json::json!("none"));
        let render = |s: &CrowLiveState| CrowVNode::p(vec![CrowVNode::text(&format!("rows {}", s.get_str("rows", "")))]);
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| {
            if event == "open" {
                s.spawn_later("work", work);
            }
        };
        let router = CrowLiveView::new("/_ws/", initial, render, handle).with_init("open").into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            std::io::Write::write_all(&mut s, b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
            let mut page = String::new();
            std::io::Read::read_to_string(&mut s, &mut page).unwrap();
            assert!(page.contains("rows none"), "the page does not wait for it: {}", page);
            let token = page.split("pageToken = '").nth(1).and_then(|t| t.split('\'').next()).unwrap();
            for query in [format!("?p={}", token), String::new()] {
                let mut tab = Tab::open(port, &query);
                tab.until(|m| m.to_string().contains("landed"));
            }
        })
        .await
        .unwrap();
    }

    /// page[…, url = ['n']]: the page starts from its address, and the
    /// address follows the fact (session-layer-design.md §3.9)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_address_carries_the_url_facts() {
        let mut initial = CrowLiveState::new();
        initial.set("n", serde_json::json!(0));
        let render = |s: &CrowLiveState| CrowVNode::div(vec![
            CrowVNode::p(vec![CrowVNode::text(&format!("n={}", s.get_i64("n", 0)))]),
            CrowVNode::button(vec![CrowVNode::text("inc")]).on_click("inc"),
        ]);
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| {
            if event == "inc" {
                let n = s.get_i64("n", 0);
                s.set("n", serde_json::json!(n + 1));
            }
        };
        let router = CrowLiveView::new("/_ws/", initial, render, handle).with_url(vec![("n", "n")]).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            use tungstenite::Message as M;
            let mut http = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(http, "GET /?n=5 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", port).unwrap();
            let mut page = String::new();
            http.read_to_string(&mut page).unwrap();
            assert!(page.contains("n=5"), "the page starts from its address");
            let token: String = page.split("pageToken = '").nth(1).unwrap().chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/?p={}", port, token)).unwrap();
            if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
            }
            let mut next_url = || loop {
                if let Ok(M::Text(t)) = ws.read() {
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if m["type"] == "url" {
                        return m["query"].as_str().unwrap_or("").to_string();
                    }
                }
            };
            assert_eq!(next_url(), "n=5");
            drop(next_url);
            ws.send(M::Text(r#"{"event":"inc","seq":1}"#.into())).unwrap();
            let mut next_url = || loop {
                if let Ok(M::Text(t)) = ws.read() {
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if m["type"] == "url" {
                        return m["query"].as_str().unwrap_or("").to_string();
                    }
                }
            };
            assert_eq!(next_url(), "n=6", "the address follows the fact");
        })
        .await
        .unwrap();
    }

    /// Chrome under its DevTools protocol, for the tests that need a real
    /// browser (ignored in CI, which has none; CHROME names another binary).
    /// Dropping it closes the browser and its profile.
    struct Browser {
        child: std::process::Child,
        dir: std::path::PathBuf,
        devtools_port: u16,
        browser_path: String,
        ws: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
        id: u64,
        /// the browser's own session, kept open: what it sets (where files
        /// download) lasts as long as the session does
        browser: Option<tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>>,
    }

    impl Browser {
        /// A headless Chrome and its first page — none when there is no Chrome.
        fn open(tag: &str) -> Option<Browser> {
            use std::io::{Read, Write};
            let chrome = std::env::var("CHROME").unwrap_or_else(|_| "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_string());
            if !std::path::Path::new(&chrome).exists() {
                eprintln!("no browser at {}", chrome);
                return None;
            }
            let dir = std::env::temp_dir().join(format!("crow_live_{}_{}", tag, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let child = std::process::Command::new(&chrome)
                .args(["--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--remote-debugging-port=0", "--remote-allow-origins=*"])
                // a page left is unloaded, its socket closed, as in a browser
                // that keeps no page in its back-forward cache (Chrome froze
                // one with its socket open, and when that happens is Chrome's)
                .arg("--disable-features=BackForwardCache")
                .arg(format!("--user-data-dir={}", dir.join("profile").display()))
                .arg("about:blank")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("the browser starts");
            // the browser names its DevTools port and its own target in its profile
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let (devtools_port, browser_path) = loop {
                if let Ok(text) = std::fs::read_to_string(dir.join("profile").join("DevToolsActivePort")) {
                    let mut lines = text.lines();
                    if let (Some(p), Some(path)) = (lines.next().and_then(|l| l.trim().parse::<u16>().ok()), lines.next()) {
                        break (p, path.trim().to_string());
                    }
                }
                assert!(std::time::Instant::now() < deadline, "the browser never opened DevTools");
                std::thread::sleep(std::time::Duration::from_millis(100));
            };
            let mut http = std::net::TcpStream::connect(("127.0.0.1", devtools_port)).unwrap();
            write!(http, "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", devtools_port).unwrap();
            // the DevTools server keeps the connection: read to the body's length
            http.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            let body = loop {
                let n = http.read(&mut buf).unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let length: usize = text[..head_end]
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                        .unwrap_or(0);
                    if raw.len() >= head_end + 4 + length || n == 0 {
                        break text[head_end + 4..].to_string();
                    }
                }
                assert!(n > 0, "the DevTools listing ended early");
            };
            let targets: serde_json::Value = serde_json::from_str(&body).expect("the browser lists its pages");
            let page_url = targets.as_array().unwrap().iter().find(|t| t["type"] == "page").expect("a page")["webSocketDebuggerUrl"].as_str().unwrap().to_string();
            let (ws, _) = tungstenite::connect(page_url).expect("DevTools opens");
            Some(Browser { child, dir, devtools_port, browser_path, ws, id: 0, browser: None })
        }

        fn call(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
            use tungstenite::Message as M;
            self.id += 1;
            let msg = serde_json::json!({ "id": self.id, "method": method, "params": params });
            self.ws.send(M::Text(msg.to_string().into())).unwrap();
            loop {
                if let Ok(M::Text(t)) = self.ws.read() {
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if m["id"] == self.id {
                        return m;
                    }
                }
            }
        }

        /// A call to the browser itself, not its page (downloads are the browser's).
        fn browser_call(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
            use tungstenite::Message as M;
            if self.browser.is_none() {
                let (b, _) = tungstenite::connect(format!("ws://127.0.0.1:{}{}", self.devtools_port, self.browser_path)).expect("the browser's own DevTools");
                self.browser = Some(b);
            }
            self.id += 1;
            let id = self.id;
            let b = self.browser.as_mut().unwrap();
            b.send(M::Text(serde_json::json!({ "id": id, "method": method, "params": params }).to_string().into())).unwrap();
            loop {
                if let Ok(M::Text(t)) = b.read() {
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if m["id"] == id {
                        return m;
                    }
                }
            }
        }

        fn eval(&mut self, js: &str) -> serde_json::Value {
            let r = self.call("Runtime.evaluate", serde_json::json!({ "expression": js, "returnByValue": true, "awaitPromise": true }));
            assert!(r["result"]["exceptionDetails"].is_null(), "the page threw: {}", r);
            r["result"]["result"]["value"].clone()
        }

        /// Wait until a script says true.
        fn until(&mut self, js: &str, what: &str) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while self.eval(js) != serde_json::json!(true) {
                assert!(std::time::Instant::now() < deadline, "{} never happened", what);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }

    impl Drop for Browser {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Pages in a real browser (spec, Core (Server); A page and its
    /// session): a page's title follows its render; its address follows its
    /// path's fact; a reload and the back button resume the tab's session;
    /// and a link to another address of the same page opens that address's
    /// session — the tab's own had been resumed, and the address followed it
    /// back. `cargo test -p crow_web --features live,http pages_in_a_browser -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn pages_in_a_browser() {
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| match event {
            "next" => {
                let c = s.get_i64("card", 0);
                s.set("card", serde_json::json!(c + 1));
            }
            "mark" => {
                let m = s.get_i64("marks", 0);
                s.set("marks", serde_json::json!(m + 1));
            }
            _ => {}
        };
        let mut initial = CrowLiveState::new();
        initial.set("card", serde_json::json!(1));
        initial.set("day", serde_json::json!("sun"));
        initial.set("marks", serde_json::json!(0));
        let day_page = |s: &CrowLiveState| {
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("day {} marks {}", s.get_str("day", ""), s.get_i64("marks", 0)))]),
                CrowVNode::button(vec![CrowVNode::text("mark")]).on_click("mark"),
                CrowVNode::a(vec![CrowVNode::text("tuesday")]).attr("href", "/?day=tue").attr("id", "tue"),
            ])
        };
        let card_page = |s: &CrowLiveState| {
            let card = s.get_i64("card", 0);
            CrowVNode::div(vec![
                CrowVNode::title(vec![CrowVNode::text(&format!("Card {}", card))]),
                CrowVNode::p(vec![CrowVNode::text(&format!("card {} marks {}", card, s.get_i64("marks", 0)))]),
                CrowVNode::button(vec![CrowVNode::text("next")]).on_click("next"),
                CrowVNode::button(vec![CrowVNode::text("mark")]).on_click("mark"),
                CrowVNode::a(vec![CrowVNode::text("tuesday")]).attr("href", "/?day=tue").attr("id", "tue"),
            ])
        };
        let router = CrowLiveView::new("/_ws/", initial.clone(), day_page, handle)
            .with_url(vec![("day", "day")])
            .into_router("/")
            .merge(CrowLiveView::new("/_ws/card/:card", initial, card_page, handle).with_url(vec![("card", "card")]).into_router("/card/:card"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("pages") else { return };
            let text = |b: &mut Browser| b.eval("document.body.innerText").as_str().unwrap_or("").to_string();
            // the page's socket is open once it holds its session's token
            let socket = "!!sessionStorage.getItem('crow-session:' + location.pathname)";
            b.call("Page.enable", serde_json::json!({}));
            // a day, marked: the tab's session at `/`
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/?day=mon", port) }));
            b.until("!!document.body && document.body.innerText.indexOf('day mon marks 0') >= 0", "the day page");
            assert_eq!(b.eval("document.title"), serde_json::json!("Crow App"), "a page with no title of its own");
            b.until(socket, "the day page's socket");
            b.eval("document.querySelectorAll('button')[0].click(); 1");
            b.until("!!document.body && document.body.innerText.indexOf('day mon marks 1') >= 0", "the mark's render");
            // a card: its title follows its render, its address its fact
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/card/2", port) }));
            b.until("!!document.body && document.body.innerText.indexOf('card 2 marks 0') >= 0", "the card page");
            assert_eq!(b.eval("document.title"), serde_json::json!("Card 2"), "the render's title");
            b.until(socket, "the card page's socket");
            b.eval("document.querySelectorAll('button')[1].click(); 1");
            b.until("!!document.body && document.body.innerText.indexOf('card 2 marks 1') >= 0", "the mark's render");
            b.eval("document.querySelectorAll('button')[0].click(); 1");
            b.until("document.title === 'Card 3'", "the title following the render");
            b.until("location.pathname === '/card/3'", "the address following the fact");
            b.call("Page.reload", serde_json::json!({}));
            b.until("!!document.body && document.body.innerText.indexOf('card 3 marks 1') >= 0", "the reload resuming the tab's session");
            b.until(socket, "the reloaded page's socket");
            // a link to another address of the day page, whose session waits
            // for the tab: the link's address is what opens
            b.eval("document.getElementById('tue').click(); 1");
            b.until("!!document.body && document.body.innerText.indexOf('day tue marks 0') >= 0", "the link opening its address's session");
            std::thread::sleep(std::time::Duration::from_millis(600));
            assert!(text(&mut b).contains("day tue marks 0"), "and staying there: {}", text(&mut b));
            assert_eq!(b.eval("location.search"), serde_json::json!("?day=tue"));
            b.eval("history.back(); 1");
            b.until("!!document.body && document.body.innerText.indexOf('card 3 marks 1') >= 0", "the back button resuming the card's session");
        })
        .await
        .unwrap();
    }

    /// Keys in a real browser (spec, Keys): a shortcut presses its element,
    /// either of its keys; a plain key is the reader's while they type in a
    /// field; Escape presses an open dialog's Close, and cancels the
    /// runtime's question; Enter in a form presses its first button; and no
    /// form reloads the page, one with nothing to press included (it had
    /// reloaded). `cargo test -p crow_web --features live,http keys_in_a_browser -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn keys_in_a_browser() {
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| {
            let bump = |s: &mut CrowLiveState, k: &str| {
                let n = s.get_i64(k, 0);
                s.set(k, serde_json::json!(n + 1));
            };
            match event {
                "save" => bump(s, "saved"),
                "add" => bump(s, "added"),
                "wipe" => bump(s, "wiped"),
                "open" => s.set("open", serde_json::json!(true)),
                "close" => s.set("open", serde_json::json!(false)),
                _ => {}
            }
        };
        let mut initial = CrowLiveState::new();
        for k in ["saved", "added", "wiped"] {
            initial.set(k, serde_json::json!(0));
        }
        initial.set("open", serde_json::json!(false));
        initial.set("text", serde_json::json!(""));
        let page = |s: &CrowLiveState| {
            let open = s.get("open").and_then(|v| v.as_bool()).unwrap_or(false);
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!(
                    "saved {} added {} wiped {} open {}",
                    s.get_i64("saved", 0),
                    s.get_i64("added", 0),
                    s.get_i64("wiped", 0),
                    open
                ))]),
                CrowVNode::button(vec![CrowVNode::text("Save")]).on_click("save").attr("aria-keyshortcuts", "Control+S Meta+S"),
                CrowVNode::button(vec![CrowVNode::text("Open")]).on_click("open").attr("aria-keyshortcuts", "O"),
                CrowVNode::div(vec![CrowVNode::div(vec![
                    CrowVNode::p(vec![CrowVNode::text("a dialog")]),
                    CrowVNode::button(vec![CrowVNode::text("Close")]).on_click("close").attr("aria-keyshortcuts", "Escape"),
                ])])
                .attr("class", "modal")
                .attr("data-open", if open { "true" } else { "false" }),
                CrowVNode::form(vec![
                    CrowVNode::input().attr("id", "entry").attr("type", "text").attr("data-crow-input", "__field:text"),
                    CrowVNode::button(vec![CrowVNode::text("Add")]).on_click("add"),
                ]),
                CrowVNode::form(vec![CrowVNode::input().attr("id", "lone").attr("type", "text")]),
                CrowVNode::button(vec![CrowVNode::text("Wipe")]).on_click("wipe").confirm("Wipe everything?"),
            ])
        };
        let router = CrowLiveView::new("/_ws/", initial, page, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("keys") else { return };
            // a key as a keyboard sends it: down (typing its text, if any), up
            let press = |b: &mut Browser, key: &str, code: &str, vk: u32, modifiers: u32, text: &str| {
                let mut down = serde_json::json!({ "type": if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers });
                if !text.is_empty() {
                    down["text"] = serde_json::json!(text);
                }
                b.call("Input.dispatchKeyEvent", down);
                b.call("Input.dispatchKeyEvent", serde_json::json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers }));
            };
            let (ctrl, meta) = (2, 4);
            b.call("Page.enable", serde_json::json!({}));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            b.until("!!document.body && document.body.innerText.indexOf('saved 0') >= 0", "the page");
            b.until("!!sessionStorage.getItem('crow-session:' + location.pathname)", "the page's socket");
            // a reload would lose this
            b.eval("window.stayed = true; 1");
            assert_eq!(b.eval("getComputedStyle(document.querySelector('.modal')).display"), serde_json::json!("none"), "a closed dialog is hidden");
            press(&mut b, "s", "KeyS", 83, ctrl, "");
            b.until("!!document.body && document.body.innerText.indexOf('saved 1') >= 0", "ctrl+s pressing Save");
            press(&mut b, "s", "KeyS", 83, meta, "");
            b.until("!!document.body && document.body.innerText.indexOf('saved 2') >= 0", "meta+s, its other key");
            // escape with the dialog closed: its Close cannot be pressed
            press(&mut b, "Escape", "Escape", 27, 0, "");
            press(&mut b, "o", "KeyO", 79, 0, "o");
            b.until("!!document.body && document.body.innerText.indexOf('open true') >= 0", "o pressing Open");
            press(&mut b, "Escape", "Escape", 27, 0, "");
            b.until("!!document.body && document.body.innerText.indexOf('open false') >= 0", "escape pressing the open dialog's Close");
            // typing in a field: the o is the reader's
            b.eval("document.getElementById('entry').focus(); 1");
            press(&mut b, "o", "KeyO", 79, 0, "o");
            b.until("document.getElementById('entry').value === 'o'", "the o typed into the field");
            std::thread::sleep(std::time::Duration::from_millis(400));
            assert!(b.eval("document.body.innerText").as_str().unwrap_or("").contains("open false"), "a key typed into a field presses nothing");
            // Enter in a form presses its first button, once, and stays
            press(&mut b, "Enter", "Enter", 13, 0, "\r");
            b.until("!!document.body && document.body.innerText.indexOf('added 1') >= 0", "enter pressing the form's Add");
            b.eval("document.getElementById('lone').focus(); 1");
            press(&mut b, "Enter", "Enter", 13, 0, "\r");
            std::thread::sleep(std::time::Duration::from_millis(600));
            assert_eq!(b.eval("window.stayed === true"), serde_json::json!(true), "no form reloaded the page");
            assert!(b.eval("document.body.innerText").as_str().unwrap_or("").contains("added 1"), "one press, one add");
            // the runtime's question: escape cancels it, and nothing runs
            b.eval("Array.from(document.querySelectorAll('button')).find(x => x.textContent === 'Wipe').click(); 1");
            b.until("!!document.querySelector('[role=dialog]')", "the question opening");
            press(&mut b, "Escape", "Escape", 27, 0, "");
            b.until("!document.querySelector('[role=dialog]')", "escape cancelling the question");
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(b.eval("document.body.innerText").as_str().unwrap_or("").contains("wiped 0"), "a cancelled question runs nothing");
            assert_eq!(b.eval("window.stayed === true"), serde_json::json!(true));
        })
        .await
        .unwrap();
    }

    /// A keyboard in a real browser (spec, Accessibility): a card with a
    /// click is a tab stop Enter and Space press; an opened dialog takes
    /// focus and Tab stays inside it, both ways; and Escape closes it and
    /// gives focus back to the button that opened it.
    /// `cargo test -p crow_web --features live,http a_keyboard_in_a_browser -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn a_keyboard_in_a_browser() {
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| match event {
            "press" => {
                let n = s.get_i64("pressed", 0);
                s.set("pressed", serde_json::json!(n + 1));
            }
            "open" => s.set("open", serde_json::json!(true)),
            "close" => s.set("open", serde_json::json!(false)),
            _ => {}
        };
        let mut initial = CrowLiveState::new();
        initial.set("pressed", serde_json::json!(0));
        initial.set("open", serde_json::json!(false));
        let page = |s: &CrowLiveState| {
            let open = s.get("open").and_then(|v| v.as_bool()).unwrap_or(false);
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("pressed {} open {}", s.get_i64("pressed", 0), open))]),
                CrowVNode::button(vec![CrowVNode::text("Help")]).on_click("open").attr("id", "help"),
                CrowVNode::div(vec![CrowVNode::text("a card")]).on_click("press").attr("id", "card"),
                CrowVNode::div(vec![CrowVNode::div(vec![
                    CrowVNode::button(vec![CrowVNode::text("First")]).on_click("noop"),
                    CrowVNode::button(vec![CrowVNode::text("Close")]).on_click("close").attr("aria-keyshortcuts", "Escape"),
                ])])
                .attr("class", "modal")
                .attr("role", "dialog")
                .attr("aria-modal", "true")
                .attr("data-open", if open { "true" } else { "false" }),
            ])
        };
        let router = CrowLiveView::new("/_ws/", initial, page, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("keyboard") else { return };
            let press = |b: &mut Browser, key: &str, code: &str, vk: u32, modifiers: u32, text: &str| {
                let mut down = serde_json::json!({ "type": if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers });
                if !text.is_empty() {
                    down["text"] = serde_json::json!(text);
                }
                b.call("Input.dispatchKeyEvent", down);
                b.call("Input.dispatchKeyEvent", serde_json::json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers }));
            };
            let shift = 8;
            let focused = "document.activeElement && (document.activeElement.id || document.activeElement.textContent)";
            b.call("Page.enable", serde_json::json!({}));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            b.until("!!document.body && document.body.innerText.indexOf('pressed 0') >= 0", "the page");
            b.until("!!sessionStorage.getItem('crow-session:' + location.pathname)", "the page's socket");
            assert_eq!(b.eval("document.documentElement.lang"), serde_json::json!("en"));
            // the card: a tab stop, pressed by Enter and by Space
            b.eval("document.getElementById('card').focus(); 1");
            assert_eq!(b.eval(focused), serde_json::json!("card"), "the card takes focus");
            press(&mut b, "Enter", "Enter", 13, 0, "\r");
            b.until("document.body.innerText.indexOf('pressed 1') >= 0", "enter pressing the card");
            press(&mut b, " ", "Space", 32, 0, " ");
            b.until("document.body.innerText.indexOf('pressed 2') >= 0", "space pressing the card");
            // the dialog takes focus, and Tab stays inside it both ways
            b.eval("document.getElementById('help').focus(); 1");
            press(&mut b, "Enter", "Enter", 13, 0, "\r");
            b.until("document.body.innerText.indexOf('open true') >= 0", "the dialog opening");
            b.until("document.activeElement && document.activeElement.textContent === 'First'", "focus moving into the dialog");
            press(&mut b, "Tab", "Tab", 9, 0, "");
            assert_eq!(b.eval(focused), serde_json::json!("Close"));
            press(&mut b, "Tab", "Tab", 9, 0, "");
            assert_eq!(b.eval(focused), serde_json::json!("First"), "Tab wraps inside the dialog");
            press(&mut b, "Tab", "Tab", 9, shift, "");
            assert_eq!(b.eval(focused), serde_json::json!("Close"), "and Shift+Tab wraps back");
            // Escape closes it, and focus goes back to the button that opened it
            press(&mut b, "Escape", "Escape", 27, 0, "");
            b.until("document.body.innerText.indexOf('open false') >= 0", "escape closing the dialog");
            b.until("document.activeElement && document.activeElement.id === 'help'", "focus back on Help");
        })
        .await
        .unwrap();
    }

    /// A widget in a real browser: the program's module mounts once and
    /// draws; what it sends reaches the handler its element names; the
    /// render that follows calls its update with the new props and leaves
    /// what it drew in place (spec: *One way out of the vocabulary*).
    /// `cargo test -p crow_web --features live,http a_widget_draws -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn a_widget_draws_and_talks_to_its_handler() {
        // the module, where the page's server looks for it
        struct Module(std::path::PathBuf);
        impl Drop for Module {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
                let _ = std::fs::remove_dir("widgets");
            }
        }
        std::fs::create_dir_all("widgets").unwrap();
        let module = Module(std::path::PathBuf::from("widgets/crow_test_pick.js"));
        std::fs::write(&module.0, "window.__mounts = 0;\n\
            export function mount(el, props, send) {\n\
              window.__mounts += 1;\n\
              const b = document.createElement('button');\n\
              b.className = 'pick';\n\
              b.textContent = 'shows ' + props.city;\n\
              b.onclick = () => send('pick', 'Paris');\n\
              el.appendChild(b);\n\
            }\n\
            export function update(el, props) {\n\
              el.querySelector('.pick').textContent = 'shows ' + props.city;\n\
            }\n").unwrap();
        let mut initial = CrowLiveState::new();
        initial.set("place", serde_json::json!("London"));
        let render = |s: &CrowLiveState| {
            let place = s.get_str("place", "");
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("place {}", place))]),
                CrowVNode::widget("crow_test_pick", &serde_json::json!({ "city": place }), &[("pick", "choose")]),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, value: Option<&str>| {
            if event == "choose" {
                let args: Vec<String> = value.and_then(|v| serde_json::from_str(v).ok()).unwrap_or_default();
                s.set("place", serde_json::json!(args.first().cloned().unwrap_or_default()));
            }
        };
        let router = CrowLiveView::new("/_ws/", initial, render, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("widget") else { return };
            b.call("Page.enable", serde_json::json!({}));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            b.until("!!document.querySelector('.crow-widget .pick')", "the widget's mount");
            assert_eq!(b.eval("document.querySelector('.pick').textContent"), serde_json::json!("shows London"));
            b.eval("document.querySelector('.pick').click(); 1");
            b.until("document.body.innerText.indexOf('place Paris') >= 0", "the handler's render");
            b.until("document.querySelector('.pick') && document.querySelector('.pick').textContent === 'shows Paris'", "the widget's update");
            assert_eq!(b.eval("window.__mounts"), serde_json::json!(1), "mounted once, updated after");
        })
        .await
        .unwrap();
        drop(module);
    }

    /// A file picked in a real browser reaches its field, and handed back
    /// with `download` it is saved byte for byte (spec: *Files in and out*).
    /// `cargo test -p crow_web --features live,http a_file_round_trips -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn a_file_round_trips_through_the_browser() {
        let mut initial = CrowLiveState::new();
        initial.set("upload", serde_json::json!({}));
        let render = |s: &CrowLiveState| {
            let up = s.get("upload").unwrap_or_default();
            let name = up["name"].as_str().unwrap_or("").to_string();
            let contents = up["path"].as_str().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
            CrowVNode::div(vec![
                CrowVNode::field_typed("Trades", "upload", &name, "file", 0),
                CrowVNode::p(vec![CrowVNode::text(&format!("got {} {}", name, contents.trim()))]),
                CrowVNode::button(vec![CrowVNode::text("Back")]).on_click("back"),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| {
            if event == "back" {
                let path = s.get("upload").and_then(|u| u["path"].as_str().map(|p| p.to_string())).unwrap_or_default();
                if let Ok(bytes) = std::fs::read(&path) {
                    s.download("back.csv", bytes);
                }
            }
        };
        let router = CrowLiveView::new("/_ws/", initial, render, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("files") else { return };
            let picked = b.dir.join("trades.csv");
            let body = "symbol,qty\nIMRN,100\n";
            std::fs::write(&picked, body).unwrap();
            let saved = b.dir.join("downloads");
            std::fs::create_dir_all(&saved).unwrap();
            let r = b.browser_call("Browser.setDownloadBehavior", serde_json::json!({ "behavior": "allow", "downloadPath": saved.to_string_lossy() }));
            assert!(r["error"].is_null(), "downloads allowed: {}", r);
            b.call("Page.enable", serde_json::json!({}));
            // what the page is sent, by kind
            let hook = "(function(){var W=window.WebSocket;window.__kinds=[];window.WebSocket=function(u,p){var w=new W(u,p);\
                w.addEventListener('message',function(e){try{window.__kinds.push(JSON.parse(e.data).type);}catch(x){}});return w;};\
                window.WebSocket.prototype=W.prototype;})();";
            b.call("Page.addScriptToEvaluateOnNewDocument", serde_json::json!({ "source": hook }));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            b.until("!!document.querySelector('input[type=file]') && !document.documentElement.classList.contains('crow-offline')", "the page");
            std::thread::sleep(std::time::Duration::from_millis(300));
            // the reader picks the file
            let doc = b.call("DOM.getDocument", serde_json::json!({}));
            let root = doc["result"]["root"]["nodeId"].clone();
            let input = b.call("DOM.querySelector", serde_json::json!({ "nodeId": root, "selector": "input[type=file]" }));
            let r = b.call("DOM.setFileInputFiles", serde_json::json!({ "files": [picked.to_string_lossy()], "nodeId": input["result"]["nodeId"] }));
            assert!(r["error"].is_null(), "the file is picked: {}", r);
            b.until("document.body.innerText.indexOf('got trades.csv symbol,qty') >= 0", "the file's arrival on the page");
            assert_eq!(b.eval("document.querySelector('.crow-file') && document.querySelector('.crow-file').textContent"), serde_json::json!("trades.csv"));
            // and hands it back
            b.eval("document.querySelector('[data-crow-click=back]').click(); 1");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            let back = saved.join("back.csv");
            while !back.exists() {
                if std::time::Instant::now() > deadline {
                    let listed: Vec<String> = std::fs::read_dir(&saved).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
                    let page = b.eval("document.body.innerText");
                    let kinds = b.eval("window.__kinds.join(',')");
                    panic!("the download never arrived: saved {:?}, page {}, messages {}", listed, page, kinds);
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert_eq!(std::fs::read_to_string(&back).unwrap(), body, "the file came back as it went");
        })
        .await
        .unwrap();
    }

    /// The page the browser test serves at step `n`: a text, a chart's mark
    /// that moves, a drawing's shape that changes kind, rows that come and
    /// go, an element that changes kind, text with an entity, a bound field,
    /// and a long list that makes the changes smaller than the page.
    fn changing_page(n: i64) -> CrowVNode {
        let shape = if n % 2 == 0 { "<circle cx=\"5\" cy=\"5\" r=\"2\"/>" } else { "<rect x=\"4\" y=\"4\" width=\"2\" height=\"2\"/>" };
        CrowVNode::div(vec![
            CrowVNode::p(vec![CrowVNode::text(&format!("n={}", n))]),
            CrowVNode::button(vec![CrowVNode::text("inc")]).on_click("inc"),
            CrowVNode::raw(&format!("<svg viewBox=\"0 0 10 10\" width=\"100\"><line class=\"head\" x1=\"{0}\" x2=\"{0}\" y1=\"0\" y2=\"10\"/>{1}</svg>", n, shape)),
            CrowVNode::raw(&format!("<table><thead><tr><th>i</th></tr></thead><tbody>{}</tbody></table>", (0..n % 4).map(|i| format!("<tr><td>{}</td></tr>", i)).collect::<String>())),
            if n % 2 == 0 { CrowVNode::tag("span", vec![CrowVNode::text("even")]) } else { CrowVNode::tag("b", vec![CrowVNode::text("odd")]) },
            CrowVNode::raw(&format!("<p>{} &amp; more</p>", n)),
            CrowVNode::input().attr("data-crow-input", "__field:name").attr("value", &format!("v{}", n)),
            CrowVNode::tag("ul", (0..200).map(|i| CrowVNode::tag("li", vec![CrowVNode::text(&format!("row {}", i))])).collect()),
            // keyed children, turned one place and one dropped or back at
            // each render: they move (a `move` change)
            CrowVNode::tag("ol", (0..5).map(|i| (i + n) % 5).filter(|k| n % 3 != 1 || *k != 2).map(|k| CrowVNode::tag("li", vec![CrowVNode::text(&format!("item {}", k))]).attr("key", &format!("k{}", k))).collect()),
        ])
    }

    /// A page's shape as the browser test compares it: tags (SVG marked),
    /// sorted attributes, texts.
    fn shape_of(node: &CrowVNode, in_svg: bool) -> String {
        match node {
            CrowVNode::Text(t) => serde_json::to_string(t).unwrap_or_default(),
            CrowVNode::Raw(r) if r.starts_with("<!--") => "#".to_string(),
            CrowVNode::Raw(r) => serde_json::to_string(&r.replace("&amp;", "&")).unwrap_or_default(),
            CrowVNode::Element { tag, attrs, children } => {
                let svg = in_svg || tag.eq_ignore_ascii_case("svg");
                let mut a: Vec<String> = attrs.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
                a.sort();
                let kids: Vec<String> = children.iter().map(|c| shape_of(c, svg)).collect();
                format!("{}{}[{}]({})", if svg { "svg:" } else { "" }, tag.to_ascii_lowercase(), a.join(","), kids.join(" "))
            }
            CrowVNode::Shared(s) => shape_of(s.node(), in_svg),
        }
    }

    /// The live script in a real browser: a page driven through Chrome's
    /// DevTools protocol takes each render as changes and shows exactly what
    /// the server rendered — a text, a moved mark, a drawing's shape made in
    /// the drawing, rows through a table, an element that changed kind, text
    /// with an entity, keyed children reordered; a field being typed in
    /// keeps its draft; and a page knocked out of shape asks for the whole
    /// page and recovers.
    /// `cargo test -p crow_web --features live,http the_browser_applies_changes
    /// -- --ignored` (CHROME names another binary)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn the_browser_applies_changes() {
        let mut initial = CrowLiveState::new();
        initial.set("n", serde_json::json!(0));
        let render = |s: &CrowLiveState| changing_page(s.get_i64("n", 0));
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| {
            if event == "inc" {
                let n = s.get_i64("n", 0);
                s.set("n", serde_json::json!(n + 1));
            }
        };
        let router = CrowLiveView::new("/_ws/", initial, render, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("changes") else { return };
            /// Wait until the page shows what the server renders at `n`; the
            /// page's shape and the rendered one.
            fn settle(b: &mut Browser, n: i64) -> (String, String) {
                const SHAPE: &str = "(function(){function shape(n){if(n.nodeType===3)return JSON.stringify(n.nodeValue);if(n.nodeType===8)return '#';\
                    var svg=n.namespaceURI==='http://www.w3.org/2000/svg',a=[];for(var i=0;i<n.attributes.length;i++){var at=n.attributes[i];\
                    if(at.name.indexOf('data-crow-busy')!==0)a.push(at.name+'='+at.value);}a.sort();\
                    return (svg?'svg:':'')+n.nodeName.toLowerCase()+'['+a.join(',')+']('+Array.prototype.map.call(n.childNodes,shape).join(' ')+')';}\
                    var r=document.getElementById('crow-root');return r&&r.firstChild?shape(r.firstChild):'';})()";
                let want = shape_of(&changing_page(n).as_built(), false);
                let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
                loop {
                    let got = b.eval(SHAPE).as_str().unwrap_or("").to_string();
                    if got == want || std::time::Instant::now() > until {
                        return (got, want);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            let kinds = |b: &mut Browser| b.eval("window.__kinds.join(',')").as_str().unwrap_or("").to_string();
            // what the page is sent, by kind, from its first message on
            let hook = "(function(){var W=window.WebSocket;window.__kinds=[];window.WebSocket=function(u,p){var w=new W(u,p);\
                w.addEventListener('message',function(e){try{window.__kinds.push(JSON.parse(e.data).type);}catch(x){}});return w;};\
                window.WebSocket.prototype=W.prototype;})();";
            b.call("Page.enable", serde_json::json!({}));
            b.call("Page.addScriptToEvaluateOnNewDocument", serde_json::json!({ "source": hook }));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            let (got, want) = settle(&mut b, 0);
            assert_eq!(got, want, "the first page");
            // the page's socket is up (its session token arrived)
            b.until("window.__kinds && window.__kinds.indexOf('session') >= 0", "the socket");
            const CLICK: &str = "document.querySelector('[data-crow-click=inc]').click();";
            for n in 1..=5 {
                b.eval(&format!("{}1", CLICK));
                let (got, want) = settle(&mut b, n);
                assert_eq!(got, want, "after click {}", n);
            }
            let seen = kinds(&mut b);
            assert!(!seen.contains("html"), "every render came as changes: {}", seen);
            assert_eq!(seen.matches("patches").count(), 5, "{}", seen);
            // a field being typed in keeps its draft while its value changes
            b.eval(&format!("var f=document.querySelector('input');f.focus();f.value='draft';{}1", CLICK));
            let (got, want) = settle(&mut b, 6);
            assert_eq!(got, want, "with a draft");
            assert_eq!(b.eval("document.activeElement===document.querySelector('input') && document.querySelector('input').value"), serde_json::json!("draft"));
            // once it is left, it shows what the server rendered
            b.eval(&format!("document.querySelector('input').blur();{}1", CLICK));
            let (got, want) = settle(&mut b, 7);
            assert_eq!(got, want, "after the draft");
            assert_eq!(b.eval("document.querySelector('input').value"), serde_json::json!("v7"));
            // a page knocked out of shape asks for the whole page, and recovers
            b.eval(&format!("var r=document.getElementById('crow-root').firstChild;r.removeChild(r.firstChild);{}1", CLICK));
            let (got, want) = settle(&mut b, 8);
            assert_eq!(got, want, "after the whole page came back");
            let seen = kinds(&mut b);
            assert!(seen.ends_with(",html") || seen.contains(",html,"), "the whole page came back: {}", seen);
        })
        .await
        .unwrap();
    }

    /// The form the browser test types into: a name, a note and a count,
    /// what `add` kept, and enough rows per thing kept that adding one
    /// comes as the whole page.
    fn typed_page(s: &CrowLiveState) -> CrowVNode {
        let things: Vec<String> = s.get("things").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let text = |k: &str| s.get(k).and_then(|v| v.as_str().map(|x| x.to_string())).unwrap_or_default();
        CrowVNode::div(vec![
            CrowVNode::form(vec![
                CrowVNode::field_typed("Name", "name", &text("name"), "text", 0),
                CrowVNode::button(vec![CrowVNode::text("Add")]).on_click("add"),
            ]),
            CrowVNode::field_typed("Note", "note", &text("note"), "", 3),
            CrowVNode::field_typed("Count", "count", &s.get_i64("count", 0).to_string(), "number", 0),
            CrowVNode::button(vec![CrowVNode::text("Fill")]).on_click("fill"),
            CrowVNode::button(vec![CrowVNode::text("Wipe")]).on_click("wipe"),
            CrowVNode::p(vec![CrowVNode::text(&format!("things: {}", things.join("|")))]),
            CrowVNode::tag("ul", (0..things.len() * 60).map(|i| CrowVNode::tag("li", vec![CrowVNode::text(&format!("row {}", i))])).collect()),
        ])
    }

    /// A focused field in a real browser takes the value its program set
    /// (a form cleared by its own submit had kept showing what was typed,
    /// and the next submit sent the program's empty name): Enter in the
    /// name runs `add`, which empties it, and the field shows it empty with
    /// the focus and the caret still in it, from the whole page; `fill`
    /// sets a text field, a textarea and a number field while each has the
    /// focus, from changes, the caret at the value's end; `wipe` empties
    /// them. An echo of an earlier key, answered while later keys are on
    /// their way, never takes a character away. (A field set with no key
    /// pressed keeps its draft: the two "draft" tests.)
    /// `cargo test -p crow_web --features live,http a_focused_field_takes_the_value_its_program_set -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn a_focused_field_takes_the_value_its_program_set() {
        let mut initial = CrowLiveState::new();
        initial.set("name", serde_json::json!(""));
        initial.set("note", serde_json::json!(""));
        initial.set("count", serde_json::json!(0));
        initial.set("things", serde_json::json!([]));
        let render = |s: &CrowLiveState| {
            // the answer to the first key is slow: the next keys go out
            // before its echo comes back
            if s.get("name").and_then(|v| v.as_str().map(|x| x == "B")).unwrap_or(false) {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            typed_page(s)
        };
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| match event {
            "add" => {
                let mut things: Vec<String> = s.get("things").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                things.push(s.get("name").and_then(|v| v.as_str().map(|x| x.to_string())).unwrap_or_default());
                s.set("things", serde_json::json!(things));
                s.set("name", serde_json::json!(""));
            }
            "fill" => {
                s.set("name", serde_json::json!("Robin"));
                s.set("note", serde_json::json!("a note"));
                s.set("count", serde_json::json!(7));
            }
            "wipe" => {
                s.set("name", serde_json::json!(""));
                s.set("note", serde_json::json!(""));
                s.set("count", serde_json::json!(0));
            }
            _ => {}
        };
        let router = CrowLiveView::new("/_ws/", initial, render, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("typed") else { return };
            // each message's kind, and what the name field held when it came
            // (before the page applied it: so after the one before)
            let hook = "(function(){var W=window.WebSocket;window.__kinds=[];window.__seen=[];window.WebSocket=function(u,p){var w=new W(u,p);\
                w.addEventListener('message',function(e){try{var m=JSON.parse(e.data);window.__kinds.push(m.type);\
                var f=document.querySelector('[data-crow-input=\"__field:name\"]');window.__seen.push([e.data,f?f.value:null]);}catch(x){}});return w;};\
                window.WebSocket.prototype=W.prototype;})();";
            b.call("Page.enable", serde_json::json!({}));
            b.call("Page.addScriptToEvaluateOnNewDocument", serde_json::json!({ "source": hook }));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            b.until("window.__kinds && window.__kinds.indexOf('session') >= 0", "the socket");
            const NAME: &str = "document.querySelector('[data-crow-input=\"__field:name\"]')";
            const NOTE: &str = "document.querySelector('[data-crow-input=\"__field:note\"]')";
            const COUNT: &str = "document.querySelector('[data-crow-input=\"__field:count\"]')";
            let typed = |b: &mut Browser, t: &str| {
                b.call("Input.insertText", serde_json::json!({ "text": t }));
            };
            let state = |b: &mut Browser, el: &str| b.eval(&format!("[document.activeElement==={0}, {0}.value, {0}.selectionStart === null ? null : {0}.selectionStart]", el));
            // typed key by key, the first key's echo coming back after the rest went out
            b.eval(&format!("{}.focus(); 1", NAME));
            typed(&mut b, "B");
            std::thread::sleep(std::time::Duration::from_millis(100));
            for k in ["e", "l", "l"] {
                typed(&mut b, k);
            }
            b.until(&format!("{}.getAttribute('value') === 'Bell'", NAME), "the last key's echo");
            let seen = b.eval("JSON.stringify(window.__seen)").as_str().unwrap_or("").to_string();
            let seen: Vec<(String, Option<String>)> = serde_json::from_str(&seen).unwrap();
            let echo = seen.iter().position(|(m, _)| m.contains("\"value\":\"B\"")).unwrap_or_else(|| panic!("the first key's echo came: {:?}", seen));
            assert!(seen[echo + 1..].iter().all(|(_, v)| v.as_deref() == Some("Bell")), "no echo took a character away: {:?}", seen);
            assert_eq!(state(&mut b, NAME), serde_json::json!([true, "Bell", 4]), "every key kept");
            // Enter in the form: `add` empties the name, which the field shows
            b.call("Input.dispatchKeyEvent", serde_json::json!({ "type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r" }));
            b.call("Input.dispatchKeyEvent", serde_json::json!({ "type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13 }));
            b.until("document.body.innerText.indexOf('things: Bell') >= 0", "add's render");
            assert_eq!(state(&mut b, NAME), serde_json::json!([true, "", 0]), "the field the program emptied, the focus in it");
            let kinds = b.eval("window.__kinds.join(',')").as_str().unwrap_or("").to_string();
            assert!(kinds.ends_with(",html"), "add's render came as the whole page: {}", kinds);
            // a second Enter adds the empty name the page shows
            b.call("Input.dispatchKeyEvent", serde_json::json!({ "type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r" }));
            b.call("Input.dispatchKeyEvent", serde_json::json!({ "type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13 }));
            b.until("document.body.innerText.indexOf('things: Bell|') >= 0", "the second add");
            // the program sets each field while it has the focus, by changes
            for (el, typing, set) in [(NAME, "Wren", "Robin"), (NOTE, "hi", "a note"), (COUNT, "4", "7")] {
                b.eval(&format!("{}.focus(); {}.select(); 1", el, el));
                typed(&mut b, typing);
                b.until(&format!("{0}.tagName === 'TEXTAREA' ? {0}.defaultValue === '{1}' : {0}.getAttribute('value') === '{1}'", el, typing), "the typing's echo");
                assert_eq!(b.eval(&format!("{}.value", el)), serde_json::json!(typing));
                b.eval("Array.from(document.querySelectorAll('button')).find(x => x.textContent === 'Fill').click(); 1");
                b.until(&format!("{}.value === '{}'", el, set), "fill's value in the focused field");
                let caret = if el == COUNT { serde_json::Value::Null } else { serde_json::json!(set.len()) };
                assert_eq!(state(&mut b, el), serde_json::json!([true, set, caret]), "the program's value, the caret at its end");
                let kinds = b.eval("window.__kinds.join(',')").as_str().unwrap_or("").to_string();
                assert!(kinds.ends_with(",patches"), "fill's render came as changes: {}", kinds);
                b.eval("Array.from(document.querySelectorAll('button')).find(x => x.textContent === 'Wipe').click(); 1");
                let empty = if el == COUNT { "0" } else { "" };
                b.until(&format!("{}.value === '{}'", el, empty), "wipe's value in the focused field");
                assert_eq!(b.eval(&format!("document.activeElement === {}", el)), serde_json::json!(true));
            }
        })
        .await
        .unwrap();
    }

    /// The page the select test picks in: a theme select whose options are
    /// the one kept first and whose choice its change empties (Myna's
    /// Settings), and a size select whose options a button turns round, its
    /// choice staying `m`; and enough rows that a render comes as changes.
    fn picked_page(s: &CrowLiveState) -> CrowVNode {
        let text = |k: &str| s.get(k).and_then(|v| v.as_str().map(|x| x.to_string())).unwrap_or_default();
        let kept = text("kept");
        let mut themes = vec![kept.clone()];
        themes.extend(["Light", "Dark", "System"].iter().map(|t| t.to_string()).filter(|t| *t != kept));
        let turn = s.get_i64("turn", 0) as usize;
        let sizes: Vec<String> = (0..3).map(|i| ["s", "m", "l"][(i + turn) % 3].to_string()).collect();
        let options = |opts: &[String], current: &str| {
            opts.iter()
                .map(|o| {
                    let n = CrowVNode::option(vec![CrowVNode::text(o)]).attr("value", o);
                    if o == current { n.attr("selected", "selected") } else { n }
                })
                .collect::<Vec<_>>()
        };
        CrowVNode::div(vec![
            CrowVNode::select(options(&themes, &text("choice"))).attr("data-crow-change", "__select:choice").attr("data-crow-then", "keep"),
            CrowVNode::select(options(&sizes, &text("size"))).attr("data-crow-change", "__select:size"),
            CrowVNode::button(vec![CrowVNode::text("Turn")]).on_click("turn"),
            CrowVNode::p(vec![CrowVNode::text(&format!("kept: {} turn: {}", kept, turn))]),
            // rows that never change, so a render comes as changes
            CrowVNode::tag("ul", (0..60).map(|i| CrowVNode::tag("li", vec![CrowVNode::text(&format!("row {}", i))])).collect()),
        ])
    }

    /// A select in a real browser shows the program's choice when the
    /// render renames its options in place: picked with the focus in it,
    /// `keep` keeps the pick, puts it first and empties the choice, and the
    /// select shows the first option (it had kept its old index, whose
    /// option had been renamed); twice. A select without the focus whose
    /// options a click turns round shows the option still marked.
    /// `cargo test -p crow_web --features live,http a_focused_select_shows_the_choice_its_program_made -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn a_focused_select_shows_the_choice_its_program_made() {
        let mut initial = CrowLiveState::new();
        initial.set("kept", serde_json::json!("Light"));
        initial.set("choice", serde_json::json!(""));
        initial.set("size", serde_json::json!("m"));
        initial.set("turn", serde_json::json!(0));
        let render = |s: &CrowLiveState| picked_page(s);
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| match event {
            "keep" => {
                let c = s.get("choice").and_then(|v| v.as_str().map(|x| x.to_string())).unwrap_or_default();
                if !c.is_empty() {
                    s.set("kept", serde_json::json!(c));
                }
                s.set("choice", serde_json::json!(""));
            }
            "turn" => {
                let t = s.get_i64("turn", 0) + 1;
                s.set("turn", serde_json::json!(t));
            }
            _ => {}
        };
        let router = CrowLiveView::new("/_ws/", initial, render, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("picked") else { return };
            let hook = "(function(){var W=window.WebSocket;window.__kinds=[];window.WebSocket=function(u,p){var w=new W(u,p);\
                w.addEventListener('message',function(e){try{window.__kinds.push(JSON.parse(e.data).type);}catch(x){}});return w;};\
                window.WebSocket.prototype=W.prototype;})();";
            b.call("Page.enable", serde_json::json!({}));
            b.call("Page.addScriptToEvaluateOnNewDocument", serde_json::json!({ "source": hook }));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            b.until("window.__kinds && window.__kinds.indexOf('session') >= 0", "the socket");
            const THEME: &str = "document.querySelector('[data-crow-change=\"__select:choice\"]')";
            const SIZE: &str = "document.querySelector('[data-crow-change=\"__select:size\"]')";
            let state = |b: &mut Browser, el: &str| {
                b.eval(&format!("[document.activeElement==={0}, {0}.value, {0}.selectedIndex, Array.from({0}.options).map(o => o.value).join(',')]", el))
            };
            assert_eq!(state(&mut b, THEME), serde_json::json!([false, "Light", 0, "Light,Dark,System"]));
            // the reader picks with the focus in the select, as a pick does
            for (pick, order) in [("System", "System,Light,Dark"), ("Dark", "Dark,Light,System")] {
                b.eval(&format!("{0}.focus(); {0}.value = '{1}'; {0}.dispatchEvent(new Event('change', {{bubbles: true}})); 1", THEME, pick));
                b.until(&format!("document.body.innerText.indexOf('kept: {}') >= 0", pick), "keep's render");
                b.until(&format!("Array.from({}.options).map(o => o.value).join(',') === '{}'", THEME, order), "the options renamed");
                assert_eq!(state(&mut b, THEME), serde_json::json!([true, pick, 0, order]), "the program's choice after picking {}", pick);
                let kinds = b.eval("window.__kinds.join(',')").as_str().unwrap_or("").to_string();
                assert!(kinds.ends_with(",patches"), "keep's render came as changes: {}", kinds);
            }
            // a select without the focus, its options turned round by a click
            b.eval(&format!("{}.blur(); 1", THEME));
            assert_eq!(state(&mut b, SIZE), serde_json::json!([false, "m", 1, "s,m,l"]));
            for (turn, order, at) in [(1, "m,l,s", 0), (2, "l,s,m", 2), (3, "s,m,l", 1)] {
                b.eval("Array.from(document.querySelectorAll('button')).find(x => x.textContent === 'Turn').click(); 1");
                b.until(&format!("document.body.innerText.indexOf('turn: {}') >= 0", turn), "turn's render");
                b.until(&format!("Array.from({}.options).map(o => o.value).join(',') === '{}'", SIZE, order), "the options turned");
                assert_eq!(state(&mut b, SIZE), serde_json::json!([false, "m", at, order]), "the marked size after turn {}", turn);
            }
        })
        .await
        .unwrap();
    }

    // ── values turns (one-view-design.md 3.5) ──────────────────────

    static V_PAGE: ViewSpec = ViewSpec { name: "v_page", facts: &["n", "m", "name"], always: None, bound: &["n", "name"] };
    static V_ROWS: ViewSpec = ViewSpec { name: "v_rows", facts: &["m"], always: None, bound: &[] };

    /// A page whose `n` and `name` are read only in bindings — a text (0),
    /// a row's gap (1), a bound field (2) — and whose `m` is read by its
    /// structure (the rows), as a program's views make it.
    fn values_page(s: &CrowLiveState) -> tree::Node {
        use tree::{BindAt, Given};
        fn kept(s: &CrowLiveState, spec: &'static ViewSpec, body: impl FnOnce() -> tree::Node) -> tree::Node {
            match s.view_kept(spec.name, spec.facts, spec.always, spec.bound, Some(String::new()), None, &|_| {}, &|_| None) {
                Ok(run) => s.view_end(run, body(), s.tables_drawn()),
                Err(n) => *n,
            }
        }
        let el = |kind: &str, opts: Vec<(&str, Given)>, kids: Vec<Given>, binds: &[(BindAt<'_>, u32)]| {
            tree::element_bound(kind, opts.into_iter().map(|(k, v)| (k.to_string(), v)).collect(), kids, tree::TableState::default(), if s.binding() { binds } else { &[] }).unwrap()
        };
        kept(s, &V_PAGE, || {
            let n = s.get_i64("n", 0);
            let rows = kept(s, &V_ROWS, || el("stack", vec![], (0..s.get_i64("m", 0)).map(|i| Given::from(el("p", vec![], vec![Given::Text(format!("row {}", i))], &[]))).collect(), &[]));
            el(
                "stack",
                vec![],
                vec![
                    Given::from(el("row", vec![("gap", Given::Text(values_gap(n).into()))], vec![Given::Text(format!("tick {}", n))], &[(BindAt::Child(0), 0), (BindAt::Option("gap"), 1)])),
                    Given::from(el("stack", vec![], vec![Given::from(values_field(s))], &[(BindAt::Child(0), 2)])),
                    Given::from(rows),
                    Given::from(el("button", vec![("click", Given::Handler("inc".into()))], vec![Given::Text("+".into())], &[])),
                    Given::from(el("button", vec![("click", Given::Handler("more".into()))], vec![Given::Text("more".into())], &[])),
                ],
                &[],
            )
        })
    }

    fn values_gap(n: i64) -> &'static str {
        if n % 2 == 0 { "s" } else { "l" }
    }

    fn values_field(s: &CrowLiveState) -> tree::Node {
        let name = s.get("name").and_then(|v| v.as_str().map(|x| x.to_string())).unwrap_or_default();
        tree::field("Name", "name", serde_json::json!(name), &name, "text", 0)
    }

    struct PageValues;

    impl Values for PageValues {
        fn inputs(&self, id: u32) -> &'static [&'static str] {
            match id {
                2 => &["name"],
                _ => &["n"],
            }
        }
        fn refresh(&self, _: &CrowLiveState, _: &str) {}
        fn eval(&self, s: &CrowLiveState, ids: &[u32]) -> Option<Vec<tree::Bound>> {
            let n = s.get_i64("n", 0);
            Some(
                ids.iter()
                    .map(|id| match id {
                        0 => tree::Bound::Text(format!("tick {}", n)),
                        1 => tree::Bound::Opt(Some(tree::Opt::Text(values_gap(n).into()))),
                        _ => tree::Bound::Node(values_field(s)),
                    })
                    .collect(),
            )
        }
    }

    fn values_handle(s: &mut CrowLiveState, event: &str, _: Option<&str>) {
        match event {
            "inc" => {
                let n = s.get_i64("n", 0) + 1;
                s.set("n", serde_json::json!(n));
                s.set("name", serde_json::json!(format!("v{}", n)));
            }
            "more" => {
                let m = s.get_i64("m", 0) + 1;
                s.set("m", serde_json::json!(m));
            }
            _ => {}
        }
    }

    fn values_initial() -> CrowLiveState {
        let mut s = CrowLiveState::new();
        s.set("n", serde_json::json!(0));
        s.set("m", serde_json::json!(2));
        s.set("name", serde_json::json!("v0"));
        s
    }

    #[test]
    fn a_text_the_page_holds_no_node_for_is_not_set_as_a_value() {
        let p = |kids: Vec<CrowVNode>| CrowVNode::Element { tag: "div".into(), attrs: HashMap::new(), children: vec![CrowVNode::Element { tag: "p".into(), attrs: HashMap::new(), children: kids }] };
        let set = |path: serde_json::Value| vec![serde_json::json!({"op": "text", "path": path, "text": "x", "in": "p"})];
        let new = p(vec![CrowVNode::text("x")]);
        // a text the page holds: set
        assert!(values_message(&set(serde_json::json!([0, 0, 0])), &p(vec![CrowVNode::text("a")]), &new).is_some());
        // an empty text is no node in the browser's page
        assert!(values_message(&set(serde_json::json!([0, 0, 0])), &p(vec![CrowVNode::text("")]), &new).is_none());
        // two texts side by side are one node there
        assert!(values_message(&set(serde_json::json!([0, 0, 1])), &p(vec![CrowVNode::text("a"), CrowVNode::text("b")]), &p(vec![CrowVNode::text("a"), CrowVNode::text("x")])).is_none());
        // an element's attributes are set wherever it stands
        let attrs = vec![serde_json::json!({"op": "attrs", "path": [0, 0], "tag": "p", "set": {"title": "t"}, "remove": []})];
        assert!(values_message(&attrs, &p(vec![]), &p(vec![])).is_some());
    }

    /// A tick that moves only what the page reads in its bindings is sent as
    /// the values it set (`values`), no view run, and the page it makes is
    /// the page a render makes; a move its structure reads renders. A tab
    /// that comes back to its session after its socket closed, and a
    /// second session, each take their values the same way from the page
    /// they hold.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tick_of_bound_values_is_sent_as_values() {
        let router = CrowLiveView::new("/_ws/", values_initial(), values_page, values_handle).with_values(std::sync::Arc::new(PageValues)).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            use tungstenite::client::IntoClientRequest;
            use tungstenite::Message as M;
            type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
            let get = || -> String {
                let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                c.write_all(format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", port).as_bytes()).unwrap();
                let mut out = String::new();
                c.read_to_string(&mut out).unwrap();
                out
            };
            let open = |query: String| -> Ws {
                let req = format!("ws://127.0.0.1:{}/_ws/?{}", port, query).into_client_request().unwrap();
                let (mut ws, _) = tungstenite::connect(req).unwrap();
                if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                    s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
                }
                ws
            };
            let page_of = |html: &str| -> CrowVNode {
                CrowVNode::raw(&html.split("<div id=\"crow-root\">").nth(1).and_then(|r| r.rsplit_once("</div>\n<script>").map(|(a, _)| a.to_string())).unwrap_or_default()).as_built()
            };
            // the next message that answers event `seq` (or the session's token)
            // (a tab that came back is asked whether it is there by a ping,
            // which a browser answers by itself)
            let answer = |ws: &mut Ws, seq: u64, page: &mut CrowVNode| -> String {
                loop {
                    let t = match ws.read() {
                        Ok(M::Text(t)) => t,
                        Ok(M::Ping(_)) => continue,
                        other => panic!("no answer to {}: {:?}", seq, other),
                    };
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    match m["type"].as_str().unwrap_or("") {
                        "values" => page.apply(&values_changes(&m["set"]).unwrap()).unwrap(),
                        "patches" => page.apply(m["patches"].as_array().unwrap()).unwrap(),
                        "html" => *page = CrowVNode::raw(m["html"].as_str().unwrap()).as_built(),
                        _ => continue,
                    }
                    if m["ack"].as_u64() == Some(seq) {
                        return t.to_string();
                    }
                }
            };
            let full = |n: i64, m: i64| -> String {
                let mut s = values_initial();
                s.set("n", serde_json::json!(n));
                s.set("m", serde_json::json!(m));
                s.set("name", serde_json::json!(format!("v{}", n)));
                served_render(&s, &values_page).0.to_html()
            };
            let first = get();
            let token: String = first.split("pageToken = '").nth(1).unwrap().chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            let mut page = page_of(&first);
            let mut ws = open(format!("p={}", token));
            let tab = loop {
                let Ok(M::Text(t)) = ws.read() else { panic!("no session token") };
                let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                if m["type"] == "session" {
                    break m["token"].as_str().unwrap().to_string();
                }
            };
            let mut seq = 0;
            let mut send = |ws: &mut Ws, event: &str| -> u64 {
                seq += 1;
                ws.send(M::Text(format!(r#"{{"event":"{}","seq":{}}}"#, event, seq).into())).unwrap();
                seq
            };
            for n in 1..=3 {
                let q = send(&mut ws, "inc");
                let sent = answer(&mut ws, q, &mut page);
                assert!(sent.contains("\"type\":\"values\""), "a tick of bound values: {}", sent);
                assert!(sent.len() < 400, "{} bytes: {}", sent.len(), sent);
                assert_eq!(page.to_html(), full(n, 2), "the page after tick {}", n);
            }
            // a move the structure reads renders
            let q = send(&mut ws, "more");
            let sent = answer(&mut ws, q, &mut page);
            assert!(sent.contains("\"type\":\"patches\""), "{}", sent);
            assert_eq!(page.to_html(), full(3, 3));
            let q = send(&mut ws, "inc");
            assert!(answer(&mut ws, q, &mut page).contains("\"type\":\"values\""));
            assert_eq!(page.to_html(), full(4, 3));
            // the tab comes back to its session: its values go on from the
            // page it held
            drop(ws);
            std::thread::sleep(std::time::Duration::from_millis(200));
            let mut ws = open(format!("t={}", tab));
            let q = send(&mut ws, "inc");
            let sent = answer(&mut ws, q, &mut page);
            assert!(sent.contains("\"type\":\"values\""), "after the tab came back: {}", sent);
            assert_eq!(page.to_html(), full(5, 3));
            // a second session holds its own page and views
            let second = get();
            let token2: String = second.split("pageToken = '").nth(1).unwrap().chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            let mut page2 = page_of(&second);
            let mut ws2 = open(format!("p={}", token2));
            let q = send(&mut ws2, "inc");
            assert!(answer(&mut ws2, q, &mut page2).contains("\"type\":\"values\""));
            assert_eq!(page2.to_html(), full(1, 2));
            let q = send(&mut ws, "inc");
            assert!(answer(&mut ws, q, &mut page).contains("\"type\":\"values\""));
            assert_eq!(page.to_html(), full(6, 3));
        })
        .await
        .unwrap();
    }

    /// A drawn renderer (`drawn=1` on the socket) is sent the page as data:
    /// the tree with its bindings first, then each tick of bound values as
    /// a `values` message by binding id, which set into the tree it holds
    /// make the tree a render makes; a move the structure reads sends the
    /// tree again. A page's own socket, beside it, is sent what it was.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_drawn_renderer_takes_the_tree_and_values_by_id() {
        let router = CrowLiveView::new("/_ws/", values_initial(), values_page, values_handle).with_values(std::sync::Arc::new(PageValues)).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use tungstenite::client::IntoClientRequest;
            use tungstenite::Message as M;
            type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
            let open = |query: &str| -> Ws {
                let req = format!("ws://127.0.0.1:{}/_ws/?{}", port, query).into_client_request().unwrap();
                let (mut ws, _) = tungstenite::connect(req).unwrap();
                if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                    s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
                }
                ws
            };
            // a `values` message's ids set into the tree held, as a drawn
            // renderer sets them
            fn set_ids(node: &mut serde_json::Value, ids: &serde_json::Map<String, serde_json::Value>) {
                if let Some(binds) = node.get("binds").and_then(|b| b.as_array()).cloned() {
                    for b in binds {
                        let Some(v) = ids.get(&b["id"].to_string()) else { continue };
                        if let Some(at) = b["child"].as_u64() {
                            node["children"][at as usize] = v.clone();
                        } else if let Some(name) = b["option"].as_str() {
                            let opts = node["options"].as_object_mut().unwrap();
                            if v.is_null() {
                                opts.remove(name);
                            } else {
                                opts.insert(name.to_string(), v.clone());
                            }
                        }
                    }
                }
                if let Some(kids) = node.get_mut("children").and_then(|c| c.as_array_mut()) {
                    for k in kids {
                        set_ids(k, ids);
                    }
                }
            }
            // the next message that answers event `seq`, the tree it holds
            // brought up to date; and the message's type
            let answer = |ws: &mut Ws, seq: u64, tree: &mut serde_json::Value| -> String {
                loop {
                    let Ok(M::Text(t)) = ws.read() else { panic!("no answer to {}", seq) };
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    match m["type"].as_str().unwrap_or("") {
                        "values" => {
                            assert!(m.get("set").is_none(), "a drawn renderer is sent no paths: {}", t);
                            set_ids(tree, m["ids"].as_object().expect("values by id"));
                        }
                        "tree" => *tree = m["tree"].clone(),
                        "changes" => assert!(tree::apply_drawn_changes(tree, m["changes"].as_array().unwrap()), "changes that lead nowhere: {}", t),
                        "html" | "patches" => panic!("a drawn renderer was sent the page's HTML: {}", t),
                        _ => continue,
                    }
                    if m["ack"].as_u64() == Some(seq) {
                        return m["type"].as_str().unwrap().to_string();
                    }
                }
            };
            let full = |n: i64, m: i64| -> serde_json::Value {
                let mut s = values_initial();
                s.set("n", serde_json::json!(n));
                s.set("m", serde_json::json!(m));
                s.set("name", serde_json::json!(format!("v{}", n)));
                tree::drawn_json(&tree::split_head(s.render_with(&values_page)).0)
            };
            let mut ws = open("drawn=1");
            let mut tree = loop {
                let Ok(M::Text(t)) = ws.read() else { panic!("no tree") };
                let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                assert_ne!(m["type"], "html", "{}", t);
                if m["type"] == "tree" {
                    break m["tree"].clone();
                }
            };
            assert_eq!(tree, full(0, 2), "the first tree");
            assert!(tree.to_string().contains("\"binds\""), "the tree says which places are bound: {}", tree);
            let mut seq = 0;
            let mut send = |ws: &mut Ws, event: &str| -> u64 {
                seq += 1;
                ws.send(M::Text(format!(r#"{{"event":"{}","seq":{}}}"#, event, seq).into())).unwrap();
                seq
            };
            for n in 1..=3 {
                let q = send(&mut ws, "inc");
                assert_eq!(answer(&mut ws, q, &mut tree), "values", "a tick of bound values");
                assert_eq!(tree, full(n, 2), "the tree after tick {}", n);
            }
            // a move the structure reads: the tree again
            let q = send(&mut ws, "more");
            assert_eq!(answer(&mut ws, q, &mut tree), "tree");
            assert_eq!(tree, full(3, 3));
            let q = send(&mut ws, "inc");
            assert_eq!(answer(&mut ws, q, &mut tree), "values");
            assert_eq!(tree, full(4, 3));
            // a page that could not place a change asks again: the tree
            ws.send(M::Text(r#"{"event":"__resync","seq":99}"#.into())).unwrap();
            let q = send(&mut ws, "inc");
            let _ = answer(&mut ws, q, &mut tree);
            assert_eq!(tree, full(5, 3));
            // a renderer that takes changes (`changes=1`): the tree first,
            // then a move the structure reads as the changes to the tree it
            // holds — the row added and nothing else — and a tick still as
            // values; asked anew, the tree whole
            let mut ws = open("drawn=1&changes=1");
            let mut tree = loop {
                let Ok(M::Text(t)) = ws.read() else { panic!("no tree") };
                let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                if m["type"] == "tree" {
                    break m["tree"].clone();
                }
            };
            assert_eq!(tree, full(0, 2));
            let changed = |ws: &mut Ws, seq: u64, tree: &mut serde_json::Value| -> (String, usize) {
                loop {
                    let Ok(M::Text(t)) = ws.read() else { panic!("no answer to {}", seq) };
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    let kind = m["type"].as_str().unwrap_or("").to_string();
                    match kind.as_str() {
                        "values" => set_ids(tree, m["ids"].as_object().unwrap()),
                        "tree" => *tree = m["tree"].clone(),
                        "changes" => assert!(tree::apply_drawn_changes(tree, m["changes"].as_array().unwrap()), "{}", t),
                        _ => continue,
                    }
                    if m["ack"].as_u64() == Some(seq) {
                        return (kind, t.len());
                    }
                }
            };
            let whole = full(0, 2).to_string().len();
            let q = send(&mut ws, "more");
            let (kind, bytes) = changed(&mut ws, q, &mut tree);
            assert_eq!(kind, "changes", "a structural move is sent as changes");
            assert!(bytes < whole / 2, "the changes ({} bytes) are smaller than the tree ({} bytes)", bytes, whole);
            assert_eq!(tree, full(0, 3));
            for n in 1..=2 {
                let q = send(&mut ws, "inc");
                assert_eq!(changed(&mut ws, q, &mut tree).0, "values");
                assert_eq!(tree, full(n, 3));
            }
            // (after values, a move is sent as changes to the tree they made)
            let q = send(&mut ws, "more");
            assert_eq!(changed(&mut ws, q, &mut tree).0, "changes");
            assert_eq!(tree, full(2, 4));
            ws.send(M::Text(r#"{"event":"__resync","seq":98}"#.into())).unwrap();
            let asked = loop {
                let Ok(M::Text(t)) = ws.read() else { panic!("no tree after a resync") };
                let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                match m["type"].as_str().unwrap_or("") {
                    "tree" => break m["tree"].clone(),
                    "values" | "changes" => panic!("asked anew, the tree whole came first: {}", t),
                    _ => continue,
                }
            };
            assert_eq!(asked, full(2, 4), "asked anew: the tree whole");
        })
        .await
        .unwrap();
    }

    /// Values in a real browser: each tick's `values` message sets the text,
    /// the attributes and the bound field the server set, and the page
    /// shows what a render makes; a field being typed in keeps its draft,
    /// and takes the value the program set once its typing was answered.
    /// `cargo test -p crow_web --features live,http the_browser_applies_values
    /// -- --ignored`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn the_browser_applies_values() {
        let router = CrowLiveView::new("/_ws/", values_initial(), values_page, values_handle).with_values(std::sync::Arc::new(PageValues)).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let Some(mut b) = Browser::open("values") else { return };
            let want = |n: i64, m: i64| -> String {
                let mut s = values_initial();
                s.set("n", serde_json::json!(n));
                s.set("m", serde_json::json!(m));
                s.set("name", serde_json::json!(format!("v{}", n)));
                shape_of(&served_render(&s, &values_page).0, false)
            };
            fn settle(b: &mut Browser, want: &str) -> String {
                const SHAPE: &str = "(function(){function shape(n){if(n.nodeType===3)return JSON.stringify(n.nodeValue);if(n.nodeType===8)return '#';\
                    var svg=n.namespaceURI==='http://www.w3.org/2000/svg',a=[];for(var i=0;i<n.attributes.length;i++){var at=n.attributes[i];\
                    if(at.name.indexOf('data-crow-busy')!==0)a.push(at.name+'='+at.value);}a.sort();\
                    return (svg?'svg:':'')+n.nodeName.toLowerCase()+'['+a.join(',')+']('+Array.prototype.map.call(n.childNodes,shape).join(' ')+')';}\
                    var r=document.getElementById('crow-root');return r&&r.firstChild?shape(r.firstChild):'';})()";
                let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
                loop {
                    let got = b.eval(SHAPE).as_str().unwrap_or("").to_string();
                    if got == want || std::time::Instant::now() > until {
                        return got;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            let hook = "(function(){var W=window.WebSocket;window.__kinds=[];window.WebSocket=function(u,p){var w=new W(u,p);\
                w.addEventListener('message',function(e){try{window.__kinds.push(JSON.parse(e.data).type);}catch(x){}});return w;};\
                window.WebSocket.prototype=W.prototype;})();";
            b.call("Page.enable", serde_json::json!({}));
            b.call("Page.addScriptToEvaluateOnNewDocument", serde_json::json!({ "source": hook }));
            b.call("Page.navigate", serde_json::json!({ "url": format!("http://127.0.0.1:{}/", port) }));
            assert_eq!(settle(&mut b, &want(0, 2)), want(0, 2), "the first page");
            b.until("window.__kinds && window.__kinds.indexOf('session') >= 0", "the socket");
            const INC: &str = "document.querySelector('[data-crow-click=inc]').click();";
            for n in 1..=4 {
                b.eval(&format!("{}1", INC));
                assert_eq!(settle(&mut b, &want(n, 2)), want(n, 2), "after tick {}", n);
                assert_eq!(b.eval("document.querySelector('input').value"), serde_json::json!(format!("v{}", n)), "the field follows");
            }
            let seen = b.eval("window.__kinds.join(',')").as_str().unwrap_or("").to_string();
            assert_eq!(seen.matches("values").count(), 4, "every tick came as values: {}", seen);
            // a field being typed in keeps its draft while its value moves
            b.eval(&format!("var f=document.querySelector('input');f.focus();f.value='draft';{}1", INC));
            assert_eq!(settle(&mut b, &want(5, 2)), want(5, 2), "with a draft");
            assert_eq!(b.eval("document.activeElement===document.querySelector('input') && document.querySelector('input').value"), serde_json::json!("draft"));
            b.eval(&format!("document.querySelector('input').blur();{}1", INC));
            assert_eq!(settle(&mut b, &want(6, 2)), want(6, 2), "after the draft");
            assert_eq!(b.eval("document.querySelector('input').value"), serde_json::json!("v6"));
            // a structural move renders, and values go on after it
            b.eval("document.querySelector('[data-crow-click=more]').click();1");
            assert_eq!(settle(&mut b, &want(6, 3)), want(6, 3), "after more");
            b.eval(&format!("{}1", INC));
            assert_eq!(settle(&mut b, &want(7, 3)), want(7, 3), "a tick after more");
            // typed into and answered, the focused field takes the value the
            // program sets it by values
            b.eval("var f=document.querySelector('input');f.focus();f.select();1");
            b.call("Input.insertText", serde_json::json!({ "text": "typed" }));
            b.until("document.querySelector('input').getAttribute('value') === 'typed'", "the typing's echo");
            b.eval(&format!("{}1", INC));
            assert_eq!(settle(&mut b, &want(8, 3)), want(8, 3), "a tick over what was typed");
            assert_eq!(
                b.eval("var f=document.querySelector('input');[document.activeElement===f, f.value, f.selectionStart]"),
                serde_json::json!([true, "v8", 2]),
                "the program's value in the focused field, the caret at its end"
            );
            let seen = b.eval("window.__kinds.join(',')").as_str().unwrap_or("").to_string();
            assert!(seen.ends_with(",values"), "the tick came as values: {}", seen);
            b.eval("document.querySelector('input').blur();1");
            // a page knocked out of shape asks for the whole page, and recovers
            b.eval(&format!("var r=document.getElementById('crow-root').firstChild;r.firstChild.removeChild(r.firstChild.firstChild);{}1", INC));
            assert_eq!(settle(&mut b, &want(9, 3)), want(9, 3), "after the whole page came back");
        })
        .await
        .unwrap();
    }

    /// A page that signs its reader in and out: the socket's sign message is
    /// traded once for an HttpOnly cookie; a page opened with the cookie
    /// knows the reader; a sign-out ends the sign-in in another tab at once,
    /// and the old cookie is refused afterwards (spec: *Who the reader is*)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reader_signs_in_and_out_through_a_cookie() {
        let render = |s: &CrowLiveState| {
            let r = s.reader();
            CrowVNode::div(vec![
                CrowVNode::p(vec![CrowVNode::text(&format!("reader={}", r.get("name").cloned().unwrap_or_default()))]),
                CrowVNode::button(vec![CrowVNode::text("in")]).on_click("log_in"),
                CrowVNode::button(vec![CrowVNode::text("out")]).on_click("log_out"),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| match event {
            "log_in" => {
                let mut r = std::collections::BTreeMap::new();
                r.insert("name".to_string(), "ada".to_string());
                s.sign_in(&r);
            }
            "log_out" => s.sign_out(),
            _ => {}
        };
        let router = CrowLiveView::new("/_ws/", CrowLiveState::new(), render, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            use tungstenite::client::IntoClientRequest;
            use tungstenite::Message as M;
            type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
            let http = |request: String| -> String {
                let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                c.write_all(request.as_bytes()).unwrap();
                let mut out = String::new();
                c.read_to_string(&mut out).unwrap();
                out
            };
            let get = |cookie: &str| -> String {
                let cookie_line = if cookie.is_empty() { String::new() } else { format!("Cookie: crow_reader={}\r\n", cookie) };
                http(format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}Connection: close\r\n\r\n", port, cookie_line))
            };
            let post = |url: &str| -> String {
                http(format!("POST {} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: http://127.0.0.1:{p}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", url, p = port))
            };
            let socket_for = |page: &str, cookie: &str| -> Ws {
                let token: String = page.split("pageToken = '").nth(1).unwrap().chars().take_while(|c| c.is_ascii_hexdigit()).collect();
                let mut req = format!("ws://127.0.0.1:{}/_ws/?p={}", port, token).into_client_request().unwrap();
                if !cookie.is_empty() {
                    req.headers_mut().insert("Cookie", format!("crow_reader={}", cookie).parse().unwrap());
                }
                let (mut ws, _) = tungstenite::connect(req).unwrap();
                if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                    s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
                }
                ws
            };
            // the next message of a kind
            let next = |ws: &mut Ws, kind: &str| -> serde_json::Value {
                loop {
                    match ws.read() {
                        Ok(M::Text(t)) => {
                            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                            if m["type"] == kind {
                                return m;
                            }
                        }
                        other => panic!("waiting for a '{}' message, got {:?}", kind, other),
                    }
                }
            };
            let first = get("");
            assert!(first.contains("reader=<"), "nobody yet: {}", first);
            let mut ws = socket_for(&first, "");
            ws.send(M::Text(r#"{"event":"log_in","seq":1}"#.into())).unwrap();
            let url = next(&mut ws, "sign")["url"].as_str().unwrap().to_string();
            assert!(url.starts_with("/_sign/?t="), "{}", url);
            let answer = post(&url);
            assert!(answer.starts_with("HTTP/1.1 204"), "{}", answer);
            let set = answer.lines().find(|l| l.to_ascii_lowercase().starts_with("set-cookie:")).expect("a cookie");
            assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax") && set.contains("Max-Age=2592000"), "{}", set);
            let cookie = set.split("crow_reader=").nth(1).unwrap().split(';').next().unwrap().to_string();
            assert!(post(&url).starts_with("HTTP/1.1 410"), "a ticket is good once");
            // a page opened with the cookie knows its reader; so does a
            // second tab's own session
            assert!(get(&cookie).contains("reader=ada"), "the cookie signs the next page in");
            let other_page = get(&cookie);
            let mut other = socket_for(&other_page, &cookie);
            let _ = next(&mut other, "session");
            // signing out in the first tab ends the sign-in in the second
            ws.send(M::Text(r#"{"event":"log_out","seq":2}"#.into())).unwrap();
            let out_url = next(&mut ws, "sign")["url"].as_str().unwrap().to_string();
            let cleared = post(&out_url);
            assert!(cleared.to_ascii_lowercase().contains("set-cookie: crow_reader=; path=/; max-age=0"), "{}", cleared);
            let mut seen_signed_out = false;
            for _ in 0..5 {
                match other.read() {
                    Ok(M::Text(t)) if t.contains("reader=\u{3c}") || t.contains("\"text\":\"reader=\"") => {
                        seen_signed_out = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            assert!(seen_signed_out, "the other tab is signed out at once");
            // and the old cookie signs nobody in
            assert!(get(&cookie).contains("reader=<"), "an ended sign-in's cookie is refused");
        })
        .await
        .unwrap();
    }

    /// A file field: the page asks for a ticket with what the file is, sends
    /// the bytes by it, and the field's variable holds the file — its name
    /// on the page, its copy on the server; a file over the limit is
    /// refused before it is sent, with the limit named; a field the page did
    /// not draw takes nothing (spec: *Files in and out*)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_picked_on_the_page_lands_in_its_field() {
        let mut initial = CrowLiveState::new();
        initial.set("upload", serde_json::json!({}));
        let render = |s: &CrowLiveState| {
            let name = s.get("upload").and_then(|u| u["name"].as_str().map(str::to_string)).unwrap_or_default();
            CrowVNode::div(vec![CrowVNode::field_typed("Trades", "upload", &name, "file", 0)])
        };
        let handle = |_: &mut CrowLiveState, _: &str, _: Option<&str>| {};
        let router = CrowLiveView::new("/_ws/", initial, render, handle).into_router("/");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            use tungstenite::Message as M;
            // a refusal that does not read the body may reset the connection
            // before its answer is read: that is a refusal too
            let http = |request: String, body: &[u8]| -> String {
                let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                c.write_all(request.as_bytes()).unwrap();
                let _ = c.write_all(body);
                let mut out = String::new();
                match c.read_to_string(&mut out) {
                    Ok(_) => out,
                    Err(e) => format!("reset: {}", e),
                }
            };
            let post = |url: &str, body: &[u8]| {
                http(format!("POST {} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: http://127.0.0.1:{p}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", url, body.len(), p = port), body)
            };
            type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
            // the next message of a kind ("render": a whole page or its changes)
            fn next(ws: &mut Ws, kind: &str) -> serde_json::Value {
                loop {
                    match ws.read() {
                        Ok(M::Text(t)) => {
                            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                            if m["type"] == kind || (kind == "render" && (m["type"] == "html" || m["type"] == "patches")) {
                                return m;
                            }
                        }
                        other => panic!("waiting for '{}', got {:?}", kind, other),
                    }
                }
            }
            let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/", port)).unwrap();
            if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
            }
            let page = next(&mut ws, "html");
            assert!(page["html"].as_str().unwrap().contains("data-crow-upload=\"__field:upload\""), "{}", page);
            // a file of 9 bytes, sent by its ticket
            let ask = serde_json::json!({ "event": "__upload", "value": serde_json::json!(["__field:upload", "t.csv", "text/csv", 9]).to_string(), "seq": 1 });
            ws.send(M::Text(ask.to_string().into())).unwrap();
            let url = next(&mut ws, "upload")["url"].as_str().unwrap().to_string();
            assert!(post(&url, b"a,b\n1,2\n\n").starts_with("HTTP/1.1 204"));
            let again = post(&url, b"a,b\n1,2\n\n");
            assert!(again.starts_with("HTTP/1.1 410") || again.starts_with("reset"), "a ticket is good once: {}", again);
            let shown = next(&mut ws, "render");
            assert!(shown.to_string().contains("t.csv"), "the page shows the file picked: {}", shown);
            // the file's copy is on the server, where the variable says
            let kept: Vec<_> = std::fs::read_dir(".crow/uploads").unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.join("t.csv").exists()).collect();
            assert!(!kept.is_empty(), "the copy is kept");
            // too big: refused before it is sent, the limit named
            let big = serde_json::json!({ "event": "__upload", "value": serde_json::json!(["__field:upload", "huge.zip", "application/zip", 50_000_000u64]).to_string(), "seq": 2 });
            ws.send(M::Text(big.to_string().into())).unwrap();
            let told = next(&mut ws, "render");
            assert!(told.to_string().contains("files up to 10 MB"), "{}", told);
            // a field the page did not draw takes nothing
            let forged = serde_json::json!({ "event": "__upload", "value": serde_json::json!(["__field:reader", "x", "text/plain", 1]).to_string(), "seq": 3 });
            ws.send(M::Text(forged.to_string().into())).unwrap();
            let mut offered_one = false;
            loop {
                match ws.read() {
                    Ok(M::Text(t)) if t.contains("\"upload\"") && t.contains("_upload/") => offered_one = true,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            assert!(!offered_one, "no ticket for a field the page did not draw");
            // a wrong size is refused
            let (mut ws2, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/_ws/", port)).unwrap();
            if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws2.get_mut() {
                s.set_read_timeout(Some(std::time::Duration::from_millis(3000))).unwrap();
            }
            let ask = serde_json::json!({ "event": "__upload", "value": serde_json::json!(["__field:upload", "t.csv", "text/csv", 3]).to_string(), "seq": 1 });
            ws2.send(M::Text(ask.to_string().into())).unwrap();
            let url2 = loop {
                if let Ok(M::Text(t)) = ws2.read() {
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if m["type"] == "upload" {
                        break m["url"].as_str().unwrap().to_string();
                    }
                }
            };
            assert!(post(&url2, b"too many bytes").starts_with("HTTP/1.1 400"));
        })
        .await
        .unwrap();
    }

    /// The facts a page's address carries: the path's `:name` segments
    /// name some, the query string the rest; each is read in its fact's
    /// shape, and the address is written back from the facts.
    #[test]
    fn a_page_s_address_is_its_path_s_facts_and_its_query_s() {
        let facts = vec![("card".to_string(), "card".to_string()), ("day".to_string(), "day".to_string())];
        let address = Address::new("/board/:card", &facts);
        assert_eq!(address.path, vec![("card".to_string(), "card".to_string())]);
        assert_eq!(address.query, vec![("day".to_string(), "day".to_string())]);
        let mut state = CrowLiveState::new();
        state.set("card", serde_json::json!(1));
        state.set("day", serde_json::json!("sun"));
        let path: HashMap<String, String> = [("card".to_string(), "7".to_string())].into_iter().collect();
        let query: HashMap<String, String> = [("day".to_string(), "mon day".to_string())].into_iter().collect();
        assert!(address.read_into(&mut state, &path, &query));
        assert_eq!(state.get("card"), Some(serde_json::json!(7)), "in its fact's shape");
        assert_eq!(address.of(&state), ("/board/7".to_string(), "day=mon%20day".to_string()));
        assert!(Address::new("/", &[]).is_empty());
        // a path its fact cannot hold is no page; a query value is passed over
        let bad: HashMap<String, String> = [("card".to_string(), "x".to_string())].into_iter().collect();
        assert!(!address.read_into(&mut state, &bad, &HashMap::new()));
    }

    /// A page at `/card/:card`: the path's value and the query's are facts,
    /// the render's title and meta are the page's head (not its body), and
    /// when a handler moves the card the head and the address follow (spec,
    /// Core (Server); LiveView / Pages). A socket that brings no token starts
    /// from the address it opened at.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_s_path_holds_facts_and_its_head_follows_the_render() {
        let mut initial = CrowLiveState::new();
        initial.set("card", serde_json::json!(1));
        initial.set("day", serde_json::json!("sun"));
        let render = |s: &CrowLiveState| {
            let card = s.get_i64("card", 0);
            let meta: HashMap<String, String> = [("name".to_string(), "description".to_string()), ("content".to_string(), format!("card {}", card))].into_iter().collect();
            CrowVNode::div(vec![
                CrowVNode::tag("title", vec![CrowVNode::text(&format!("Card {}", card))]),
                CrowVNode::el("meta", meta, vec![]),
                CrowVNode::p(vec![CrowVNode::text(&format!("card={} day={}", card, s.get_str("day", "")))]),
                CrowVNode::button(vec![CrowVNode::text("next")]).on_click("next"),
            ])
        };
        let handle = |s: &mut CrowLiveState, event: &str, _: Option<&str>| {
            if event == "next" {
                let c = s.get_i64("card", 0);
                s.set("card", serde_json::json!(c + 1));
            }
        };
        let router = CrowLiveView::new("/_ws/card/:card", initial, render, handle).with_url(vec![("card", "card"), ("day", "day")]).into_router("/card/:card");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            use tungstenite::Message as M;
            type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
            fn read(ws: &mut Socket) -> serde_json::Value {
                loop {
                    match ws.read() {
                        Ok(M::Text(t)) => {
                            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                            if m["type"] != "session" {
                                return m;
                            }
                        }
                        other => panic!("expected a message, got {:?}", other),
                    }
                }
            }
            fn open(url: String) -> Socket {
                let (mut ws, _) = tungstenite::connect(url).expect("the socket opens at the page's path");
                if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                    s.set_read_timeout(Some(std::time::Duration::from_millis(5000))).unwrap();
                }
                ws
            }
            let mut http = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(http, "GET /card/7?day=mon HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", port).unwrap();
            let mut page = String::new();
            http.read_to_string(&mut page).unwrap();
            assert!(page.contains("card=7 day=mon"), "the path and the query are facts: {}", page);
            assert!(page.contains("<title>Card 7</title>"), "the render's title is the page's: {}", page);
            assert!(page.contains("<meta data-crow-head=\"\" content=\"card 7\" name=\"description\">"), "{}", page);
            let root = page.split("<div id=\"crow-root\">").nth(1).unwrap().split("<script>").next().unwrap();
            assert!(!root.contains("<title") && !root.contains("<meta"), "the head is not the body's: {}", root);
            assert!(page.contains("var path = '/_ws' + location.pathname;"), "the socket follows the address");
            // a path its fact cannot hold is no page
            let mut http = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(http, "GET /card/x HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", port).unwrap();
            let mut missing = String::new();
            http.read_to_string(&mut missing).unwrap();
            assert!(missing.starts_with("HTTP/1.1 404"), "{}", missing);
            assert!(missing.contains("no page at /card/x"), "{}", missing);
            let token: String = page.split("pageToken = '").nth(1).unwrap().chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            let mut ws = open(format!("ws://127.0.0.1:{}/_ws/card/7?p={}", port, token));
            let first = read(&mut ws);
            assert_eq!((first["type"].as_str(), first["path"].as_str(), first["query"].as_str()), (Some("url"), Some("/card/7"), Some("day=mon")), "{}", first);
            ws.send(M::Text(r#"{"event":"next","seq":1}"#.into())).unwrap();
            let answer = read(&mut ws);
            assert_eq!(answer["head"]["title"], "Card 8", "the title follows the render: {}", answer);
            assert_eq!(answer["head"]["meta"][0]["content"], "card 8");
            let moved = read(&mut ws);
            assert_eq!((moved["path"].as_str(), moved["query"].as_str()), (Some("/card/8"), Some("day=mon")), "the address follows the fact: {}", moved);
            // a socket with no token: a fresh session from its own address
            let mut fresh = open(format!("ws://127.0.0.1:{}/_ws/card/3?q=day%3Dtue", port));
            let first = read(&mut fresh);
            assert!(first["html"].as_str().unwrap().contains("card=3 day=tue"), "{}", first);
            assert_eq!(first["head"]["title"], "Card 3");
        })
        .await
        .unwrap();
    }

    /// A served counter page, driven the way a browser drives it
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_served_page_session_end_to_end() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, counter_router()).await.unwrap() });
        tokio::task::spawn_blocking(move || drive_counter(port)).await.unwrap();
    }

    fn drive_counter(port: u16) {
        use std::io::{Read, Write};
        use tungstenite::client::IntoClientRequest;
        use tungstenite::Message as M;

        let mut http = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(http, "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", port).unwrap();
        let mut page = String::new();
        http.read_to_string(&mut page).unwrap();
        let token: String = page.split("pageToken = '").nth(1).expect("the page names its session").chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        let first_tick: String = page.split("tick=").nth(1).unwrap().chars().take_while(|c| c.is_ascii_digit()).collect();

        let open = |url: String, origin: Option<&str>| {
            let mut req = url.into_client_request().unwrap();
            if let Some(o) = origin {
                req.headers_mut().insert("Origin", o.parse().unwrap());
            }
            tungstenite::connect(req)
        };
        let set_timeout = |ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>, ms: u64| {
            if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
                s.set_read_timeout(Some(std::time::Duration::from_millis(ms))).unwrap();
            }
        };
        // the next render, as the page shows it after applying it
        let next_html = |ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>, shown: &mut CrowVNode| -> Option<String> {
            match ws.read() {
                Ok(M::Text(t)) => {
                    let m = serde_json::from_str::<serde_json::Value>(&t).ok()?;
                    follow_page(shown, &m).then(|| shown.to_html())
                }
                _ => None,
            }
        };
        let mut shown = served_root(&page);

        // the page's socket adopts the session the page request rendered:
        // nothing is rendered or sent a second time
        let (mut ws, _) = open(format!("ws://127.0.0.1:{}/_ws/?p={}", port, token), Some(&format!("http://127.0.0.1:{}", port))).expect("the page's own socket opens");
        set_timeout(&mut ws, 400);
        assert!(next_html(&mut ws, &mut shown).is_none(), "an adopted session sends nothing until something changes");

        // a click is answered by one render, and is not a tick
        set_timeout(&mut ws, 5000);
        ws.send(M::Text(r#"{"event":"inc"}"#.into())).unwrap();
        let h = next_html(&mut ws, &mut shown).expect("the click's render");
        assert!(h.contains(&format!("n=1 name= tick={}", first_tick)), "{} (the page's tick was {})", h, first_tick);

        // only what the page offered is accepted
        set_timeout(&mut ws, 400);
        ws.send(M::Text(r#"{"event":"secret"}"#.into())).unwrap();
        ws.send(M::Text(r#"{"event":"set","value":"[99]"}"#.into())).unwrap();
        ws.send(M::Text(r#"{"event":"__field:n","value":"500"}"#.into())).unwrap();
        assert!(next_html(&mut ws, &mut shown).is_none(), "refused events change nothing");
        set_timeout(&mut ws, 5000);
        ws.send(M::Text(r#"{"event":"set","value":"[7]"}"#.into())).unwrap();
        assert!(next_html(&mut ws, &mut shown).unwrap().contains("n=7 "));

        // a burst of input is applied together and answered once
        for i in 1..=20 {
            ws.write(M::Text(format!(r#"{{"event":"__field:name","value":"v{}"}}"#, i).into())).unwrap();
        }
        ws.flush().unwrap();
        let mut renders = 0;
        loop {
            let h = next_html(&mut ws, &mut shown).expect("the burst's render");
            renders += 1;
            if h.contains("name=v20 ") {
                break;
            }
        }
        assert!(renders <= 2, "20 queued inputs answered by {} renders", renders);

        // a reconnect, whose token is spent, gets a fresh session and is
        // told at once what it holds: the page never shows a stale session
        let (mut again, _) = open(format!("ws://127.0.0.1:{}/_ws/?p={}", port, token), None).expect("a reconnect opens");
        set_timeout(&mut again, 5000);
        let mut shown_again = CrowVNode::text("");
        assert!(next_html(&mut again, &mut shown_again).expect("the fresh session's render, unasked").contains("n=0 "));

        // a page on another site cannot open the socket
        match open(format!("ws://127.0.0.1:{}/_ws/", port), Some("https://evil.example")) {
            Err(tungstenite::Error::Http(resp)) => assert_eq!(resp.status(), 403),
            other => panic!("a foreign page's socket must be refused, got {:?}", other.map(|_| "an open socket")),
        }
    }

    #[test]
    fn a_shared_derivation_is_computed_once_for_every_session() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static SPEC: DeriveSpec = DeriveSpec { name: "test_shared_universe", facts: &[], derives: &[], tables: &[], now: false, external: false, fresh: 0.0, shared: true , keys: &[] };
        let runs = AtomicUsize::new(0);
        let compute = |_: &CrowLiveState| { runs.fetch_add(1, SeqCst); 42i64 };
        let mut s1 = CrowLiveState::new();
        s1.next_tick();
        let mut s2 = CrowLiveState::new();
        s2.next_tick();
        assert_eq!(s1.derive(&SPEC, &compute, |a, b| a == b), 42);
        assert_eq!(s2.derive(&SPEC, &compute, |a, b| a == b), 42);
        assert_eq!(runs.load(SeqCst), 1, "the second session reads the app's value");
    }

    /// The app's own read — a route's, which has no session — keeps a
    /// derivation over a table this program writes until a write lands for
    /// the app (a route's, published as its handler ends), and a session
    /// reads the value it computed; a derivation over the clock is computed
    /// for each of its reads, and one over a table outside the program is
    /// kept for its `fresh` seconds
    #[test]
    fn the_apps_read_keeps_a_value_until_a_write_lands() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static ROWS: DeriveSpec = DeriveSpec { name: "test_app_rows", facts: &[], derives: &[], tables: &["test_app_rows_t"], now: false, external: false, fresh: 0.0, shared: true, keys: &[] };
        static CLOCK: DeriveSpec = DeriveSpec { name: "test_app_clock", facts: &[], derives: &[], tables: &[], now: true, external: false, fresh: 0.0, shared: true, keys: &[] };
        static OUTSIDE: DeriveSpec = DeriveSpec { name: "test_app_outside", facts: &[], derives: &[], tables: &["test_app_outside_t"], now: false, external: true, fresh: 60.0, shared: true, keys: &[] };
        static LOOP: DeriveSpec = DeriveSpec { name: "test_app_loop", facts: &[], derives: &[], tables: &["test_app_loop_t"], now: false, external: true, fresh: 0.0, shared: true, keys: &[] };
        let mut app = CrowLiveState::new();
        app.app = true;
        let runs = AtomicUsize::new(0);
        let compute = |_: &CrowLiveState| {
            runs.fetch_add(1, SeqCst);
            7i64
        };
        assert_eq!(app.derive(&ROWS, &compute, |a, b| a == b), 7);
        app.derive(&ROWS, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 1, "kept: nothing it reads moved");
        let mut session = CrowLiveState::new();
        session.next_tick();
        session.derive(&ROWS, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 1, "a session reads the value the app's read computed");
        publish_writes(vec![crow_runtime::sql::WriteKeys { table: "test_app_rows_t".to_string(), known: vec![], changed: vec![], exact: false }]);
        app.derive(&ROWS, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 2, "a write landed for the app: computed again");
        session.derive(&ROWS, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 2, "and the session reads that value");
        for spec in [&CLOCK, &LOOP] {
            let before = runs.load(SeqCst);
            app.derive(spec, &compute, |a, b| a == b);
            app.derive(spec, &compute, |a, b| a == b);
            assert_eq!(runs.load(SeqCst), before + 2, "{}: each read of the app is a moment of its own", spec.name);
        }
        let before = runs.load(SeqCst);
        app.derive(&OUTSIDE, &compute, |a, b| a == b);
        app.derive(&OUTSIDE, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), before + 1, "fresh = 60 keeps it a minute");
    }

    /// Readers of a shared derivation arriving together — a burst of
    /// requests after a write — run one computation, and every one of them
    /// reads its value
    #[test]
    fn readers_arriving_together_share_one_computation() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static SPEC: DeriveSpec = DeriveSpec { name: "test_flight_rows", facts: &[], derives: &[], tables: &["test_flight_t"], now: false, external: false, fresh: 0.0, shared: true, keys: &[] };
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let gate = std::sync::Arc::new(std::sync::Barrier::new(8));
        let readers: Vec<_> = (0..8)
            .map(|_| {
                let gate = gate.clone();
                std::thread::spawn(move || {
                    let mut app = CrowLiveState::new();
                    app.app = true;
                    gate.wait();
                    app.derive(
                        &SPEC,
                        |_| {
                            RUNS.fetch_add(1, SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(150));
                            5i64
                        },
                        |a, b| a == b,
                    )
                })
            })
            .collect();
        for r in readers {
            assert_eq!(r.join().unwrap(), 5);
        }
        assert_eq!(RUNS.load(SeqCst), 1, "one computation for the eight readers");
    }

    /// A computation that stops is kept by nobody: the next read computes
    /// it, and a reader that waited for it computes for itself
    #[test]
    fn a_stopped_computation_is_kept_by_nobody() {
        static SPEC: DeriveSpec = DeriveSpec { name: "test_flight_stop", facts: &[], derives: &[], tables: &["test_flight_stop_t"], now: false, external: false, fresh: 0.0, shared: true, keys: &[] };
        let mut app = CrowLiveState::new();
        app.app = true;
        let stopped = app.derive_with(&SPEC, |_| Err::<i64, String>("the query stopped".to_string()), |a, b| a == b);
        assert_eq!(stopped, Err("the query stopped".to_string()));
        assert_eq!(app.derive_with(&SPEC, |_| Ok::<i64, String>(3), |a, b| a == b), Ok(3), "computed again, not the stop");
        assert_eq!(app.derive_with(&SPEC, |_| Ok::<i64, String>(4), |a, b| a == b), Ok(3), "and kept");
    }

    #[test]
    fn a_table_write_in_one_session_is_seen_by_every_session() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static SPEC: DeriveSpec = DeriveSpec { name: "test_session_rows", facts: &["sym"], derives: &[], tables: &["test_trades"], now: false, external: false, fresh: 0.0, shared: false , keys: &[] };
        let runs = AtomicUsize::new(0);
        let compute = |_: &CrowLiveState| { runs.fetch_add(1, SeqCst); 1i64 };
        let mut s1 = CrowLiveState::new();
        s1.set("sym", serde_json::json!("IMRN"));
        s1.next_tick();
        let mut s2 = s1.clone();
        s2.next_tick();
        s1.derive(&SPEC, &compute, |a, b| a == b);
        s2.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 2, "a derivation over a session fact is per session");
        s1.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 2, "nothing changed: cached");
        s1.note_table_write("test_trades");
        s2.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 3, "the other session's write reaches this one");
    }

    /// A derivation over a slice of a table — `WHERE board = ?` with the
    /// session's `board` — recomputes after a write that touched its slice,
    /// or that does not say which rows it touched, and keeps its value after
    /// one that says it touched only another slice
    #[test]
    fn a_keyed_derivation_recomputes_only_for_its_slice() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static SPEC: DeriveSpec = DeriveSpec { name: "test_keyed_cards", facts: &["board"], derives: &[], tables: &["test_keyed_cards"], now: false, external: false, fresh: 0.0, shared: false, keys: &[("test_keyed_cards", "board", "board")] };
        let runs = AtomicUsize::new(0);
        let compute = |_: &CrowLiveState| { runs.fetch_add(1, SeqCst); 1i64 };
        let write = |board: serde_json::Value| crow_runtime::sql::WriteKeys { table: "test_keyed_cards".into(), known: vec![("board".into(), board)], changed: vec![], exact: true };
        let mut s = CrowLiveState::new();
        s.set("board", serde_json::json!(1));
        s.next_tick();
        s.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 1);
        s.note_write(write(serde_json::json!(2)));
        s.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 1, "another board's card: kept");
        s.note_write(write(serde_json::json!(1.0)));
        s.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 2, "this board's card (1.0 is 1): recomputed");
        s.note_table_write("test_keyed_cards");
        s.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 3, "a write that says nothing of its rows: recomputed");
        // a handler's write lands with its commit, what it said with it
        let copy = s.working_copy();
        copy.note_write(write(serde_json::json!(2)));
        assert!(s.commit(copy).is_none());
        s.derive(&SPEC, &compute, |a, b| a == b);
        assert_eq!(runs.load(SeqCst), 3, "a handler's write to another board: kept");
    }

    #[test]
    fn a_write_touches_the_rows_it_says() {
        let w = crow_runtime::sql::WriteKeys { table: "t".into(), known: vec![("board".into(), serde_json::json!(2))], changed: vec!["stars".into()], exact: true };
        assert!(touches(&w, "board", &serde_json::json!(2)) && touches(&w, "board", &serde_json::json!("2")));
        assert!(!touches(&w, "board", &serde_json::json!(3)));
        assert!(touches(&w, "stars", &serde_json::json!(5)) && touches(&w, "Stars", &serde_json::json!(5)), "a column it sets moves rows, in any case");
        assert!(touches(&w, "owner", &serde_json::json!("ada")), "a column it says nothing of");
        let whole = crow_runtime::sql::WriteKeys { exact: false, ..w };
        assert!(touches(&whole, "board", &serde_json::json!(3)));
    }

    /// Wait until no recompute of `name` is in flight (or give up).
    fn settle(state: &CrowLiveState, name: &str) {
        for _ in 0..400 {
            if !state.derive_running(name) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the recompute of {} never landed", name);
    }

    /// Whether a session was woken, waiting up to `ms`.
    fn woken(state: &CrowLiveState, ms: u64) -> bool {
        let h = state.handle.clone().expect("a served session has a handle");
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async move {
            tokio::time::timeout(std::time::Duration::from_millis(ms), h.wake.notified()).await.is_ok()
        })
    }

    mod slow_rows {
        use super::super::*;
        pub static SPEC: DeriveSpec = DeriveSpec { name: "test_bg_rows", facts: &["n"], derives: &[], tables: &["test_bg_table"], now: false, external: false, fresh: 0.0, shared: false , keys: &[] };
        pub static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        pub fn body(state: &CrowLiveState) -> i64 {
            RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(80));
            state.get_i64("n", 0) * 10
        }
        pub fn read(state: &CrowLiveState) -> i64 {
            state.derive_bg(&SPEC, body, |a, b| a == b, None, read)
        }
    }

    #[test]
    fn a_render_goes_ahead_with_the_last_value_while_a_query_recomputes() {
        use std::sync::atomic::Ordering::SeqCst;
        let mut init = CrowLiveState::new();
        init.set("n", serde_json::json!(1));
        let mut s = start_session(&init);
        s.next_tick();
        assert_eq!(slow_rows::read(&s), 10, "outside a render the value is computed");
        s.set("n", serde_json::json!(2));
        s.begin_render();
        let t0 = std::time::Instant::now();
        assert_eq!(slow_rows::read(&s), 10, "the render reads the last value");
        assert!(t0.elapsed() < std::time::Duration::from_millis(40), "the render did not wait for the query");
        s.end_render();
        assert!(s.derive_running("test_bg_rows"), "the recompute is in flight");
        settle(&s, "test_bg_rows");
        assert!(woken(&s, 500), "the landed value wakes the session");
        s.begin_render();
        assert_eq!(slow_rows::read(&s), 20, "the next render has the new value");
        s.end_render();
        assert_eq!(slow_rows::RUNS.load(SeqCst), 2);
    }

    mod pending_rows {
        use super::super::*;
        pub static SPEC: DeriveSpec = DeriveSpec { name: "test_bg_pending", facts: &[], derives: &[], tables: &["test_bg_pending_t"], now: false, external: true, fresh: 60.0, shared: false , keys: &[] };
        pub fn body(_: &CrowLiveState) -> i64 {
            std::thread::sleep(std::time::Duration::from_millis(30));
            7
        }
        pub fn read(state: &CrowLiveState) -> i64 {
            state.derive_bg(&SPEC, body, |a, b| a == b, Some((|| -1) as fn() -> i64), read)
        }
    }

    #[test]
    fn a_first_render_shows_pending_and_the_value_follows() {
        let mut s = start_session(&CrowLiveState::new());
        s.next_tick();
        s.begin_render();
        assert_eq!(pending_rows::read(&s), -1, "before its first value a query reads as pending");
        s.end_render();
        settle(&s, "test_bg_pending");
        s.begin_render();
        assert_eq!(pending_rows::read(&s), 7);
        s.end_render();
    }

    mod own_rows {
        use super::super::*;
        pub static SPEC: DeriveSpec = DeriveSpec { name: "test_bg_own", facts: &[], derives: &[], tables: &["test_bg_own_t"], now: false, external: false, fresh: 0.0, shared: false , keys: &[] };
        pub static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        pub fn body(_: &CrowLiveState) -> usize {
            RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
        }
        pub fn read(state: &CrowLiveState) -> usize {
            state.derive_bg(&SPEC, body, |a, b| a == b, None, read)
        }
    }

    #[test]
    fn a_clicks_own_write_is_in_its_answer() {
        let mut s = start_session(&CrowLiveState::new());
        s.next_tick();
        assert_eq!(own_rows::read(&s), 1);
        // the handler writes the table; the render that answers it recomputes
        // the derivation in place instead of catching up later
        s.note_table_write("test_bg_own_t");
        s.begin_render();
        assert_eq!(own_rows::read(&s), 2, "the render shows the event's own write");
        s.end_render();
        assert!(!s.derive_running("test_bg_own"), "nothing was left to catch up");
    }

    mod shared_rows {
        use super::super::*;
        pub static SPEC: DeriveSpec = DeriveSpec { name: "test_bg_shared", facts: &[], derives: &[], tables: &["test_bg_shared_t"], now: false, external: false, fresh: 0.0, shared: true , keys: &[] };
        pub static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        pub fn body(_: &CrowLiveState) -> usize {
            std::thread::sleep(std::time::Duration::from_millis(60));
            RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
        }
        pub fn read(state: &CrowLiveState) -> usize {
            state.derive_bg(&SPEC, body, |a, b| a == b, None, read)
        }
    }

    #[test]
    fn a_write_wakes_every_reader_and_a_shared_query_runs_once() {
        use std::sync::atomic::Ordering::SeqCst;
        let mut writer = start_session(&CrowLiveState::new());
        let mut a = start_session(&CrowLiveState::new());
        let mut b = start_session(&CrowLiveState::new());
        for s in [&mut writer, &mut a, &mut b] {
            s.next_tick();
        }
        assert_eq!(shared_rows::read(&a), 1);
        // both readers' pages read the derivation over the table
        for s in [&a, &b] {
            s.begin_render();
            shared_rows::read(s);
            s.end_render();
        }
        let _ = woken(&a, 1);
        let _ = woken(&b, 1);
        writer.note_table_write("test_bg_shared_t");
        assert!(woken(&a, 500) && woken(&b, 500), "both readers are woken by the write");
        assert!(!woken(&writer, 50), "the writer answers its own event");
        // both render at once: one recompute for the app
        for s in [&a, &b] {
            s.begin_render();
            assert_eq!(shared_rows::read(s), 1, "the last value while it recomputes");
            s.end_render();
        }
        settle(&a, "test_bg_shared");
        assert_eq!(shared_rows::RUNS.load(SeqCst), 2, "one recompute served both sessions");
        assert!(woken(&a, 500) && woken(&b, 500), "the landed value wakes both readers");
        a.begin_render();
        assert_eq!(shared_rows::read(&a), 2);
        a.end_render();
    }

    #[test]
    fn a_view_that_read_a_value_still_recomputing_is_marked() {
        let mut init = CrowLiveState::new();
        init.set("n", serde_json::json!(5));
        let mut s = start_session(&init);
        s.next_tick();
        static SPEC: DeriveSpec = DeriveSpec { name: "test_bg_marked", facts: &["n"], derives: &[], tables: &["test_bg_marked_t"], now: false, external: false, fresh: 0.0, shared: false , keys: &[] };
        fn body(state: &CrowLiveState) -> i64 {
            std::thread::sleep(std::time::Duration::from_millis(30));
            state.get_i64("n", 0)
        }
        fn read(state: &CrowLiveState) -> i64 {
            state.derive_bg(&SPEC, body, |a, b| a == b, None, read)
        }
        read(&s);
        // the reader changes what it reads, through a bound input
        assert!(apply_field(&mut s, "__field:n", Some("6")));
        s.begin_render();
        let outer = s.view_enter();
        let inner = s.view_enter();
        read(&s);
        let inner_node = s.view_exit(inner, CrowVNode::tag("p", vec![]));
        let outer_node = s.view_exit(outer, CrowVNode::tag("div", vec![tree::vnode(&inner_node)]));
        s.end_render();
        let html = outer_node.to_html();
        assert!(html.contains("<p data-crow-stale"), "the view that read it is marked: {}", html);
        assert!(!html.contains("<div data-crow-stale"), "its parent is not: {}", html);
        settle(&s, "test_bg_marked");
    }

    /// Sessions that end — a page that loads and is never opened — leave the
    /// list of sessions the app can wake as they go: it stays near the live
    /// ones however many have come and gone (it had kept every one)
    #[test]
    fn ended_sessions_leave_the_list_of_sessions() {
        let init = CrowLiveState::new();
        let kept: Vec<CrowLiveState> = (0..10).map(|_| start_session(&init)).collect();
        for _ in 0..20_000 {
            drop(start_session(&init));
        }
        let listed = SESSIONS.lock().unwrap().len();
        // (other tests' sessions may be listed too)
        assert!(listed < 2_000, "{} sessions listed after 20,000 ended", listed);
        let live = SESSIONS.lock().unwrap().values().filter(|w| w.strong_count() > 0).count();
        assert!(live >= kept.len(), "the live ones stay: {}", live);
    }

    /// A view that showed text for what it read as it caught up — `error:
    /// loading`, a derivation with none yet, refused by the view — is marked
    /// too, in a span, so the harness renders it again once the value lands
    /// (an unmarked text was taken as settled, and a compiled test read
    /// `error: loading`); a view whose text is no catching up is as it was
    #[test]
    fn a_text_a_view_showed_while_catching_up_is_marked() {
        let s = CrowLiveState::new();
        let level = s.view_enter();
        s.mark_stale();
        let marked = s.view_exit(level, CrowVNode::text("error: loading")).to_html();
        assert_eq!(marked, "<span data-crow-stale=\"\">error: loading</span>");
        let level = s.view_enter();
        let plain = s.view_exit(level, CrowVNode::text("error: no rows")).to_html();
        assert_eq!(plain, "error: no rows");
        // each level closed: nothing left open for the next render
        assert!(s.view_stale.lock().unwrap().is_empty());
    }

    /// A value behind only the moving clock — a query over a playing
    /// replay's play-head, recomputed every tick — is where it always is
    /// while the clock plays: the view that reads it is not marked, or it
    /// dimmed and brightened every second (finch's scanner, its clock bar
    /// and its highs and volumes so far).
    #[test]
    fn a_view_behind_only_the_clock_is_not_marked() {
        let mut s = start_session(&CrowLiveState::new());
        s.next_tick();
        static SPEC: DeriveSpec = DeriveSpec { name: "test_bg_clock", facts: &[], derives: &[], tables: &["test_bg_clock_t"], now: true, external: false, fresh: 0.0, shared: false, keys: &[] };
        fn body(_: &CrowLiveState) -> f64 {
            std::thread::sleep(std::time::Duration::from_millis(30));
            crow_runtime::moments::now()
        }
        fn read(state: &CrowLiveState) -> f64 {
            state.derive_bg(&SPEC, body, |a, b| a == b, None, read)
        }
        read(&s);
        // the clock moves: a new tick, nothing the reader did
        s.next_tick();
        s.begin_render();
        let view = s.view_enter();
        read(&s);
        let node = s.view_exit(view, CrowVNode::tag("p", vec![]));
        s.end_render();
        let html = node.to_html();
        assert!(!html.contains("data-crow-stale"), "a value behind the clock alone is not marked: {}", html);
        settle(&s, "test_bg_clock");
    }

    /// A bound input's `change = handler` runs the handler after the
    /// change is written, in the same turn, where the render offered that
    /// handler on that input; a handler the page names that the input was
    /// not given, or a change sent with none, only writes the value.
    #[test]
    fn a_change_runs_the_handler_its_input_offered() {
        use crate::view::tree;
        let mut s = start_session(&CrowLiveState::new());
        s.set("pick", serde_json::json!("a"));
        let control = tree::owned(tree::select(vec!["a".into(), "b".into()], "pick", "a"), "", "", "", Some("picked")).unwrap();
        let offers = Offers::of_tree(&control);
        assert!(offers.allows_then("__select:pick", "picked"));
        assert!(!offers.allows_then("__select:pick", "other"));
        let handler = |st: &mut CrowLiveState, h: &str, _: Option<&str>| {
            let seen = st.get("pick").unwrap_or_default();
            st.set("ran", serde_json::json!(format!("{} saw {}", h, seen.as_str().unwrap_or(""))));
        };
        let send = |s: &mut CrowLiveState, v: &str, then: Option<&str>| {
            let mut m = serde_json::json!({ "event": "__select:pick", "value": v });
            if let Some(h) = then {
                m["then"] = serde_json::json!(h);
            }
            apply_event(s, &m.to_string(), &[&offers], &handler);
        };
        send(&mut s, "b", None);
        assert_eq!(s.get("pick"), Some(serde_json::json!("b")));
        assert_eq!(s.get("ran"), None, "a change sent with no handler runs none");
        send(&mut s, "a", Some("other"));
        assert_eq!(s.get("pick"), Some(serde_json::json!("a")));
        assert_eq!(s.get("ran"), None, "a handler the input was not given is not run");
        send(&mut s, "b", Some("picked"));
        assert_eq!(s.get("ran"), Some(serde_json::json!("picked saw b")), "the handler runs after the write and reads it");
    }

    #[test]
    fn a_click_and_a_render_each_read_one_moment() {
        let mut s = start_session(&CrowLiveState::new());
        let mut offers = Offers::default();
        offers.clicks.insert(("go".to_string(), None));
        let handler = |st: &mut CrowLiveState, _: &str, _: Option<&str>| {
            let a = crow_runtime::moments::now();
            std::thread::sleep(std::time::Duration::from_millis(3));
            let b = crow_runtime::moments::now();
            st.set("same", serde_json::json!(a == b));
        };
        apply_event(&mut s, &serde_json::json!({ "event": "go" }).to_string(), &[&offers], &handler);
        assert_eq!(s.get("same"), Some(serde_json::json!(true)), "the handler read one moment");
        let vnode = s.render_with(&|_: &CrowLiveState| {
            let a = crow_runtime::moments::now();
            std::thread::sleep(std::time::Duration::from_millis(3));
            let b = crow_runtime::moments::now();
            CrowVNode::text(if a == b { "one" } else { "two" })
        });
        assert_eq!(vnode.to_html(), "one", "the render read one moment");
    }

    /// A compiled handler's or view's parallel loop reads the session's
    /// facts and derivations from inside its closure, so the state is
    /// shared across the loop's threads (typed-values-design.md §6)
    #[test]
    fn the_session_state_can_be_shared_by_a_parallel_loop() {
        fn shared<T: Sync + Send>() {}
        shared::<CrowLiveState>();
    }

    #[test]
    fn a_handler_lands_as_one_or_not_at_all() {
        let mut init = CrowLiveState::new();
        init.set("a", serde_json::json!(1));
        init.set("b", serde_json::json!(1));
        let mut s = start_session(&init);
        // commits: both writes and the notice land together
        let mut copy = s.working_copy();
        copy.set("a", serde_json::json!(2));
        copy.notice("saved".to_string());
        assert_eq!(s.get("a"), Some(serde_json::json!(1)), "nothing lands before the commit");
        assert_eq!(s.commit(copy), None);
        assert_eq!(s.get("a"), Some(serde_json::json!(2)));
        assert_eq!(s.notice.as_ref().map(|n| n.0.as_str()), Some("saved"));
        // stops: nothing lands, the reason is the notice
        let mut copy = s.working_copy();
        copy.set("a", serde_json::json!(3));
        copy.set("b", serde_json::json!(3));
        copy.notice("saved again".to_string());
        copy.stop("apply stopped: no quote".to_string());
        let stopped = s.commit(copy).expect("the handler stopped");
        assert_eq!(stopped.reason, "apply stopped: no quote");
        assert_eq!((s.get("a"), s.get("b")), (Some(serde_json::json!(2)), Some(serde_json::json!(1))), "a stop lands nothing");
        // the reader is told it stopped and nothing changed, and an id; the
        // log has the reason beside the id
        assert!(stopped.id.len() == 8 && stopped.id.chars().all(|c| c.is_ascii_hexdigit()), "{}", stopped.id);
        assert_eq!(s.notice.as_ref().map(|n| n.0.clone()), Some(format!("apply stopped, and nothing changed — the server's log has why, as {}", stopped.id)));
        assert_eq!(stopped.logged(), format!("apply stopped [{}]: no quote", stopped.id));
        // a stop the runtime made without the handler's name is named for
        // the event that ran (a download that could not be handed on)
        let mut copy = s.working_copy();
        copy.stop("download: no such file".to_string());
        copy.name_stop("export");
        let stopped = s.commit(copy).expect("the handler stopped");
        assert_eq!(stopped.reason, "export stopped: download: no such file");
        assert!(s.notice.as_ref().is_some_and(|n| n.0.starts_with("export stopped, and nothing changed — ")));
        // a reason already naming its handler keeps it
        let mut copy = s.working_copy();
        copy.stop("helper stopped: line 3: map has no key 'x'".to_string());
        copy.name_stop("apply");
        assert_eq!(s.commit(copy).map(|s| s.reason), Some("helper stopped: line 3: map has no key 'x'".to_string()));
    }

    /// A notice is from when it lands: work of five seconds had its notice
    /// faded before it was drawn, its moment the one the event began at.
    #[test]
    fn a_notice_is_from_when_it_lands() {
        let mut s = start_session(&CrowLiveState::new());
        let mut copy = s.working_copy();
        crow_runtime::moments::at(1000.0, || copy.notice("saved".to_string()));
        assert_eq!(crow_runtime::moments::at(1005.0, || s.commit(copy)), None);
        assert_eq!(s.notice_record(), ("saved".to_string(), 1005.0));
    }

    /// A commit the database never answered may have landed: the reader had
    /// been told that nothing changed.
    #[test]
    fn a_commit_nobody_answered_is_not_told_as_undone() {
        let stopped = Stopped::new(format!("pay stopped: {} (the connection was lost)", crow_runtime::txn::COMMIT_UNANSWERED));
        assert_eq!(stopped.told(), format!("pay stopped, and whether its writes landed is not known — the server's log has why, as {}", stopped.id));
    }

    /// mail[…] whose answer the handler does not use is sent when the
    /// handler commits and never when it stops; one whose answer it uses is
    /// sent when asked, stop or not
    #[test]
    fn a_handlers_mail_waits_for_its_commit() {
        let sent: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let sender = |to: &str| -> MailSender {
            let (sent, to) = (sent.clone(), to.to_string());
            std::sync::Arc::new(move || {
                sent.lock().unwrap().push(to.clone());
                Ok(())
            })
        };
        let message = |to: &str| SentMail { to: to.to_string(), subject: "Hello".into(), body: "Welcome".into() };
        let settled = |n: usize| {
            for _ in 0..400 {
                if sent.lock().unwrap().len() >= n {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            sent.lock().unwrap().clone()
        };
        let mut s = start_session(&CrowLiveState::new());
        let mut copy = s.working_copy();
        copy.mail(message("ada@example.com"), sender("ada@example.com"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(sent.lock().unwrap().is_empty(), "nothing is sent before the commit");
        assert_eq!(s.commit(copy), None);
        assert_eq!(settled(1), vec!["ada@example.com".to_string()]);
        let mut copy = s.working_copy();
        copy.mail(message("bob@example.com"), sender("bob@example.com"));
        assert_eq!(copy.mail_now(message("cy@example.com"), sender("cy@example.com")), Ok(()));
        assert_eq!(settled(2), vec!["ada@example.com".to_string(), "cy@example.com".to_string()]);
        copy.stop("welcome stopped: no quote".to_string());
        assert!(s.commit(copy).is_some());
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(sent.lock().unwrap().len(), 2, "a stopped handler's held mail is dropped");
    }

    #[test]
    fn a_table_write_reaches_other_readers_when_the_handler_commits() {
        static SPEC: DeriveSpec = DeriveSpec { name: "test_commit_rows", facts: &[], derives: &[], tables: &["test_commit_t"], now: false, external: false, fresh: 0.0, shared: true , keys: &[] };
        fn read(state: &CrowLiveState) -> i64 {
            state.derive(&SPEC, |_| 1, |a, b| a == b)
        }
        let mut writer = start_session(&CrowLiveState::new());
        let mut reader = start_session(&CrowLiveState::new());
        writer.next_tick();
        reader.next_tick();
        reader.begin_render();
        read(&reader);
        reader.end_render();
        let _ = woken(&reader, 1);
        let copy = writer.working_copy();
        copy.note_table_write("test_commit_t");
        assert!(!woken(&reader, 50), "an uncommitted write wakes nobody");
        assert_eq!(writer.commit(copy), None);
        assert!(woken(&reader, 500), "the commit wakes every reader of the table");
    }

    #[test]
    fn a_page_without_a_notice_of_its_own_gets_the_toast() {
        let mut s = start_session(&CrowLiveState::new());
        s.notice("bought 100 IMRN".to_string());
        let plain = s.render_with(&|_: &CrowLiveState| CrowVNode::tag("main", vec![]));
        assert!(plain.to_html().contains("class=\"crow-notice\""), "{}", plain.to_html());
        let own = s.render_with(&|st: &CrowLiveState| CrowVNode::tag("main", vec![CrowVNode::text(&st.notice_record().0)]));
        assert!(!own.to_html().contains("crow-notice"), "a page that shows the notice gets no toast: {}", own.to_html());
    }

    /// A kept session comes back to a restarted program for its token, once:
    /// its facts where the program still declares them with the same shape,
    /// the rest from their declared values; a token is never a path
    #[test]
    fn a_kept_session_comes_back_once_with_the_facts_that_still_fit() {
        let dir = std::env::temp_dir().join(format!("crow_kept_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut before = CrowLiveState::new();
        before.set("day", serde_json::json!("2026-09-04"));
        before.set("speed", serde_json::json!(10.0));
        before.set("mode", serde_json::json!("replay"));
        // (past 64 bits, a whole number is the text of its digits)
        before.set("grown", serde_json::json!("1208925819614629174706176"));
        keep_session_in(&dir, "abc123", &before);
        assert!(dir.join(".gitignore").exists(), "the directory ignores itself");
        // its owner's alone: any account on the machine had read who was
        // signed in, and the token that resumes the session
        #[cfg(unix)]
        for (path, mode) in [(dir.clone(), 0o700), (dir.join("abc123.json"), 0o600)] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, mode, "{}", path.display());
        }
        // the program changed: speed is now text, mode is gone
        let mut init = CrowLiveState::new();
        init.set("day", serde_json::json!(""));
        init.set("speed", serde_json::json!("1x"));
        init.set("grown", serde_json::json!(1u64 << 40));
        let back = kept_session_in(&dir, "abc123", &init).expect("the tab's session was kept");
        assert_eq!(back.get("grown"), Some(serde_json::json!("1208925819614629174706176")), "a number that grew comes back");
        assert_eq!(back.get_str("day", ""), "2026-09-04", "a fact that still fits comes back");
        assert_eq!(back.get_str("speed", ""), "1x", "a fact whose shape changed starts from its declared value");
        assert!(back.get("mode").is_none(), "a fact the program no longer declares stays behind");
        assert!(kept_session_in(&dir, "abc123", &init).is_none(), "good once");
        assert!(kept_path(&dir, "../../etc/passwd").is_none(), "a token is never a path");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A kept session waits from when its page was last open: a page nobody
    /// had clicked for ten minutes had lost its session at a restart, its
    /// file as old as its last change. A file no tab came back for goes.
    #[test]
    fn a_kept_session_waits_from_when_its_page_was_open() {
        let dir = std::env::temp_dir().join(format!("crow_kept_open_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut state = CrowLiveState::new();
        state.set("n", serde_json::json!(7));
        for token in ["abc1", "abc2"] {
            keep_session_in(&dir, token, &state);
        }
        let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for file in [".gitignore", "abc1.json", "abc2.json"] {
            std::fs::File::options().append(true).open(dir.join(file)).and_then(|f| f.set_modified(an_hour_ago)).unwrap();
        }
        assert!(keep_open_in(&dir, "abc1"));
        sweep_kept_in(&dir);
        assert!(!dir.join("abc2.json").exists(), "no tab came back for it");
        assert!(!keep_open_in(&dir, "abc2"), "an open page whose file went is told so, and writes it again");
        assert!(dir.join(".gitignore").exists());
        let back = kept_session_in(&dir, "abc1", &state).expect("the open page's session was kept");
        assert_eq!(back.get_i64("n", 0), 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bound_fields_keep_the_variable_shape() {
        use serde_json::json;
        assert_eq!(coerce_field_value(Some(&json!(0)), "72"), Some(json!(72)));
        assert_eq!(coerce_field_value(Some(&json!(0)), "72.9"), Some(json!(72)));
        assert_eq!(coerce_field_value(Some(&json!(0)), "abc"), None);
        assert_eq!(coerce_field_value(Some(&json!(1.5)), "2.25"), Some(json!(2.25)));
        // a number the variable cannot hold is none typed: a float had
        // become null, and an int its largest
        for text in ["nan", "NaN", "inf", "-inf", "1e999"] {
            assert_eq!(coerce_field_value(Some(&json!(1.5)), text), None, "{}", text);
            assert_eq!(coerce_field_value(Some(&json!(0)), text), None, "{}", text);
        }
        // (digits past 64 bits as they are: a variable that does not grow
        // refuses them, its fact's store answering false)
        assert_eq!(coerce_field_value(Some(&json!(0)), "9223372036854775808"), Some(json!(9223372036854775808u64)));
        assert_eq!(coerce_field_value(Some(&json!(0)), "-9223372036854775809"), Some(json!("-9223372036854775809")));
        assert_eq!(coerce_field_value(Some(&json!(0)), "-9223372036854775808"), Some(json!(i64::MIN)));
        assert_eq!(coerce_field_value(Some(&json!(0)), "1e3"), Some(json!(1000)));
        assert_eq!(coerce_field_value(Some(&json!(false)), "on"), Some(json!(true)));
        assert_eq!(coerce_field_value(Some(&json!("IMRN")), "AXTX"), Some(json!("AXTX")));
        assert_eq!(coerce_field_value(None, "7"), Some(json!("7")));
    }

    /// A tip shows on a long press on a touch screen: the page's script
    /// holds a touch press for 500 ms over an element with a title, shows
    /// its words in a `.crow-tip`, and eats the click that ends that press;
    /// the stylesheet places it. (Checked in a browser by hand: a long
    /// press showed the tip and did not press, a tap pressed, a mouse
    /// showed none.)
    #[test]
    fn a_tip_shows_on_a_long_press() {
        let js = page_js(None, "/_ws", "t");
        assert!(js.contains("e.pointerType !== 'touch'"), "touch alone");
        assert!(js.contains("closest('[title]')") && js.contains("}, 500);"));
        assert!(crow_runtime::layout::DEFAULT_CSS.contains(".crow-tip{position:fixed;"));
        assert!(js.contains("tip.className = 'crow-tip'"));
        assert!(js.contains("if (tipAte) { tipAte = false; e.preventDefault(); e.stopPropagation(); }"));
    }

    #[test]
    fn test_live_state() {
        let mut state = CrowLiveState::new();
        state.set("count", serde_json::json!(0));
        assert_eq!(state.get("count"), Some(serde_json::json!(0)));
    }

    #[test]
    fn test_live_state_get_i64() {
        let mut state = CrowLiveState::new();
        state.set("count", serde_json::json!(42));
        assert_eq!(state.get_i64("count", 0), 42);
        assert_eq!(state.get_i64("missing", 99), 99);
    }

    #[test]
    fn test_live_state_get_str() {
        let mut state = CrowLiveState::new();
        state.set("name", serde_json::json!("crow"));
        assert_eq!(state.get_str("name", ""), "crow");
        assert_eq!(state.get_str("missing", "default"), "default");
    }

    #[test]
    fn test_live_state_default() {
        let state = CrowLiveState::default();
        assert!(state.facts_map().is_empty());
    }

    #[test]
    fn test_live_js_contains_websocket() {
        let js = live_js("/ws/live");
        assert!(js.contains("WebSocket"));
        assert!(js.contains("/ws/live"));
        assert!(js.contains("data-crow-click"));
        // The default stylesheet ships in every page shell
        let shell = page_shell("<p>x</p>", &Head::default(), "");
        assert!(shell.contains("--crow-bg"));
        assert!(shell.contains(".card{"));
        assert!(shell.contains("prefers-color-scheme"));
        assert!(js.contains("data-crow-input"));
        assert!(js.contains("data-crow-submit"));
        assert!(js.contains("crow-root"));
        assert!(js.contains("reconnect") || js.contains("reconDelay"));
    }

    #[test]
    fn test_page_shell() {
        let shell = page_shell("<h1>Hello</h1>", &Head::default(), "<script>alert(1)</script>");
        assert!(shell.contains("<!DOCTYPE html>"));
        assert!(shell.contains("crow-root"));
        assert!(shell.contains("<h1>Hello</h1>"));
        assert!(shell.contains("<script>alert(1)</script>"));
        assert!(shell.contains("<title>Crow App</title>"), "a page with no title of its own");
        // the mobile theme comes after the runtime's own rules, which it
        // sizes for a phone, and before the app's stylesheet
        let (live, mobile) = (shell.find(".crow-notice{").unwrap_or(usize::MAX), shell.find(crow_runtime::layout::mobile_css()).unwrap_or(0));
        assert!(live < mobile, "the mobile theme after the runtime's rules");
        assert!(shell.contains("viewport-fit=cover"), "the page reaches the screen's edges and pads itself by the safe area");
    }

    /// A page's shell carries the head its first render placed: its title
    /// (escaped) and each meta, marked as the render's so a later head
    /// replaces it (spec, LiveView / Pages).
    #[test]
    fn a_page_s_shell_carries_the_head_its_render_placed() {
        let head = Head {
            title: Some("Cards & <boards>".to_string()),
            metas: vec![vec![("content".to_string(), "A \"board\"".to_string()), ("name".to_string(), "description".to_string())]],
        };
        let shell = page_shell("<p>x</p>", &head, "");
        assert!(shell.contains("<title>Cards &amp; &lt;boards&gt;</title>"), "{}", shell);
        assert!(shell.contains("<meta data-crow-head=\"\" content=\"A &quot;board&quot;\" name=\"description\">"), "{}", shell);
        assert!(!shell.contains("Crow App"), "{}", shell);
        let msg = head_message(&head);
        assert_eq!(msg["title"], "Cards & <boards>");
        assert_eq!(msg["meta"][0]["name"], "description");
        assert_eq!(head_message(&Head::default())["title"], "Crow App");
    }

    #[test]
    fn test_vnode_render_handle_pattern() {
        // Simulate the render/handle pattern
        let mut state = CrowLiveState::new();
        state.set("count", serde_json::json!(0));

        // Render function
        let render = |s: &CrowLiveState| -> CrowVNode {
            let count = s.get_i64("count", 0);
            CrowVNode::div(vec![
                CrowVNode::h1(vec![CrowVNode::text(&format!("Count: {}", count))]),
                CrowVNode::button(vec![CrowVNode::text("+")]).on_click("inc"),
                CrowVNode::button(vec![CrowVNode::text("-")]).on_click("dec"),
            ])
        };

        // Handle function
        let handle = |s: &mut CrowLiveState, event: &str, _value: Option<&str>| {
            let count = s.get_i64("count", 0);
            match event {
                "inc" => s.set("count", serde_json::json!(count + 1)),
                "dec" => s.set("count", serde_json::json!(count - 1)),
                _ => {}
            }
        };

        // Initial render
        let vnode1 = render(&state);
        let html1 = vnode1.to_html();
        assert!(html1.contains("Count: 0"));

        // Handle inc
        handle(&mut state, "inc", None);
        let vnode2 = render(&state);
        let html2 = vnode2.to_html();
        assert!(html2.contains("Count: 1"));

        // the render's changes are what moved
        let patches = CrowVNode::changes(&vnode1, &vnode2);
        assert!(!patches.is_empty());

        // Handle dec twice
        handle(&mut state, "dec", None);
        handle(&mut state, "dec", None);
        let vnode3 = render(&state);
        assert!(vnode3.to_html().contains("Count: -1"));
    }

    #[test]
    fn test_live_state_register_fetch() {
        let mut state = CrowLiveState::new();
        state.register_fetch("positions", "http://localhost:8000/api/positions", Vec::new());
        assert_eq!(state.sources.len(), 1);
        assert_eq!(state.sources[0].key, "positions");
        assert_eq!(state.sources[0].url, "http://localhost:8000/api/positions");
        assert!(state.sources[0].interval_secs.is_none());
    }

    #[test]
    fn test_live_state_register_poll() {
        let mut state = CrowLiveState::new();
        state.register_poll("prices", "http://localhost:8000/api/prices", 5, Vec::new());
        assert_eq!(state.sources.len(), 1);
        assert_eq!(state.sources[0].key, "prices");
        assert_eq!(state.sources[0].interval_secs, Some(5));
    }

    #[test]
    fn test_live_js_contains_change_handler() {
        let js = live_js("/ws/live");
        assert!(js.contains("data-crow-change"));
    }
}