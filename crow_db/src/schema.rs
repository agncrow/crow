//! The schema a program declares (spec, db, The schema a program
//! declares). The lowering finds the literal `CREATE TABLE` statements a
//! program hands each connection and gives them to its `connect`; opening
//! the connection checks the database against them here, in the mode the
//! program runs in — the same code in both modes of running, and for
//! `crow db diff`.
//!
//! At connect only the tables the database has are compared: a declared
//! table it lacks is the program's own statement's to make as it runs (a
//! fresh database is no difference), and the tables and columns a database
//! has beyond the declared ones are its own.

pub use crate::shown_url;
use crate::{DbHandle, DbTx};
use crow_runtime::frame::CrowFrame;
use crow_runtime::sql::{pieces, Dialect, Piece};
use std::collections::BTreeSet;
use std::sync::Mutex;

// ── modes ───────────────────────────────────────────────────────────

/// What opening a connection does with the tables declared on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// What the database lacks is made, under its lock.
    Reconcile,
    /// The catalog is read, and a difference stops the program.
    Verify,
    /// Nothing is read, and every start says so.
    Trust,
}

impl Mode {
    pub fn parse(s: &str) -> Result<Mode, String> {
        match s.trim() {
            "reconcile" => Ok(Mode::Reconcile),
            "verify" => Ok(Mode::Verify),
            "trust" => Ok(Mode::Trust),
            other => Err(format!("'{}' is not a schema mode — 'reconcile', 'verify' or 'trust'", other)),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Reconcile => "reconcile",
            Mode::Verify => "verify",
            Mode::Trust => "trust",
        }
    }
}

/// The mode a built program starts with, when its crowfile says one.
static MODE: Mutex<Option<Mode>> = Mutex::new(None);

/// Set the mode this program starts with: a built program's crowfile's
/// `schema`. `CROW_SCHEMA` says otherwise for one run.
pub fn set_mode(mode: Mode) {
    *MODE.lock().unwrap_or_else(|p| p.into_inner()) = Some(mode);
}

/// The mode a connection opens in: `CROW_SCHEMA` when set (crow sets it
/// for the programs it runs from their source — reconcile, or the
/// crowfile's), else the mode the program starts with, else verify.
pub fn mode() -> Result<Mode, String> {
    match std::env::var("CROW_SCHEMA") {
        Ok(v) if !v.trim().is_empty() => Mode::parse(&v).map_err(|e| format!("CROW_SCHEMA: {}", e)),
        _ => Ok(MODE.lock().unwrap_or_else(|p| p.into_inner()).unwrap_or(Mode::Verify)),
    }
}

// ── what a statement declares ───────────────────────────────────────

/// A name as a statement writes it. An unquoted name is folded as its
/// database folds names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub quoted: bool,
}

/// A column as a `CREATE TABLE` declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: Name,
    /// Its type as written (`INTEGER`, `VARCHAR(20)`, `Nullable(String)`);
    /// empty where none is.
    pub ty: String,
    pub not_null: bool,
    /// It has a value no statement gives it: a default, a serial or an
    /// identity, a generated column.
    pub filled: bool,
    /// A key of its own (`PRIMARY KEY`, `UNIQUE`).
    pub key: bool,
    /// Its definition as written, for `ADD COLUMN`.
    pub def: String,
}

/// A table as a program's `CREATE TABLE` declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// The schema (in ClickHouse, the database) the statement names, if any.
    pub schema: Option<Name>,
    pub name: Name,
    /// The statement, as the program wrote it.
    pub create: String,
    /// What its parentheses hold: the columns and the table's constraints.
    pub body: String,
    /// What follows them: `STRICT`, an `ENGINE`.
    pub after: String,
    pub columns: Vec<Column>,
}

impl Table {
    /// The table as a message names it.
    fn shown(&self) -> String {
        match &self.schema {
            Some(s) => format!("{}.{}", s.text, self.name.text),
            None => self.name.text.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok<'a> {
    /// A bare word: a keyword or an unquoted name.
    Word(&'a str),
    /// A quoted name, without its quotes.
    Quoted(&'a str),
    /// What a pair of parentheses holds.
    Group(&'a str),
    /// A string, a number, an operator.
    Other(&'a str),
}

/// A statement's tokens at its top level, each with where it starts and
/// ends. Comments are skipped; a group is one token.
fn tokens(s: &str) -> Vec<(Tok<'_>, usize, usize)> {
    let mut out = Vec::new();
    // the group that is open: where it began, and how many are open in it
    let mut group: Option<(usize, usize)> = None;
    let mut j = 0;
    for (piece, text) in pieces(s, Dialect::Any) {
        let i = j;
        j += text.len();
        if let Some((from, depth)) = &mut group {
            match (piece, text) {
                (Piece::Mark, "(") => *depth += 1,
                (Piece::Mark, ")") => *depth -= 1,
                _ => {}
            }
            if *depth == 0 {
                out.push((Tok::Group(&s[*from + 1..i]), *from, j));
                group = None;
            }
            continue;
        }
        let t = match piece {
            Piece::Space => continue,
            Piece::Word => Tok::Word(text),
            // (one that is not closed goes to the end)
            Piece::Quoted => Tok::Quoted(text[1..].strip_suffix(&text[..1]).unwrap_or(&text[1..])),
            Piece::Mark if text == "(" => {
                group = Some((i, 1));
                continue;
            }
            Piece::Text | Piece::Mark => Tok::Other(text),
        };
        out.push((t, i, j));
    }
    if let Some((from, _)) = group {
        out.push((Tok::Group(&s[from + 1..]), from, s.len()));
    }
    out
}

fn is(t: &Tok<'_>, keyword: &str) -> bool {
    matches!(t, Tok::Word(w) if w.eq_ignore_ascii_case(keyword))
}

fn name_of(t: Tok<'_>) -> Option<Name> {
    match t {
        Tok::Word(w) => Some(Name { text: w.to_string(), quoted: false }),
        Tok::Quoted(q) => Some(Name { text: q.replace("\"\"", "\"").replace("``", "`"), quoted: true }),
        _ => None,
    }
}

/// What a body's top-level commas separate.
fn items(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0;
    for (t, i, j) in tokens(body) {
        if t == Tok::Other(",") {
            if let Some(s) = start.take() {
                out.push(&body[s..end]);
            }
            continue;
        }
        start.get_or_insert(i);
        end = j;
    }
    if let Some(s) = start {
        out.push(&body[s..end]);
    }
    out
}

/// A table's name after `keywords` and an optional `IF [NOT] EXISTS`: its
/// schema (if named), its name, and the tokens' position after them.
fn table_name<'a>(toks: &[(Tok<'a>, usize, usize)], keywords: &[&str]) -> Option<(Option<Name>, Name, usize)> {
    if toks.len() < keywords.len() || !keywords.iter().enumerate().all(|(i, k)| is(&toks[i].0, k)) {
        return None;
    }
    let word = |i: usize, k: &str| toks.get(i).is_some_and(|(t, _, _)| is(t, k));
    let mut i = keywords.len();
    if word(i, "IF") && word(i + 1, "NOT") && word(i + 2, "EXISTS") {
        i += 3;
    } else if word(i, "IF") && word(i + 1, "EXISTS") {
        i += 2;
    }
    let first = name_of(toks.get(i)?.0)?;
    if toks.get(i + 1).is_some_and(|(t, _, _)| *t == Tok::Other(".")) {
        let name = name_of(toks.get(i + 2)?.0)?;
        return Some((Some(first), name, i + 3));
    }
    Some((None, first, i + 1))
}

/// What a `CREATE TABLE` statement declares: `None` for any other
/// statement, and for one that declares no columns (`CREATE TABLE … AS
/// SELECT`).
pub fn parse_table(sql: &str) -> Option<Table> {
    let toks = tokens(sql);
    let (schema, name, mut i) = table_name(&toks, &["CREATE", "TABLE"])?;
    // the column list is the first group (ClickHouse's ON CLUSTER comes
    // before it); an AS first is a table made from a query
    let (body, end) = loop {
        match toks.get(i)?.0 {
            Tok::Group(g) => break (g, toks[i].2),
            t if is(&t, "AS") => return None,
            _ => i += 1,
        }
    };
    let columns = items(body).into_iter().filter_map(parse_column).collect();
    let written = |s: &str| s.trim().trim_end_matches(';').trim_end().to_string();
    Some(Table { schema, name, create: written(sql), body: body.to_string(), after: written(&sql[end..]), columns })
}

/// The table a `DROP TABLE` statement drops.
pub fn dropped_table(sql: &str) -> Option<Name> {
    table_name(&tokens(sql), &["DROP", "TABLE"]).map(|(_, name, _)| name)
}

/// The words that end a column's type: its constraints and clauses, in
/// SQLite, Postgres and ClickHouse.
const CLAUSES: &[&str] = &[
    "NOT", "NULL", "DEFAULT", "PRIMARY", "REFERENCES", "UNIQUE", "CHECK", "COLLATE", "GENERATED", "CONSTRAINT", "AUTOINCREMENT", "AUTO_INCREMENT",
    "IDENTITY", "AS", "ON", "CODEC", "TTL", "MATERIALIZED", "ALIAS", "EPHEMERAL", "COMMENT", "SETTINGS",
];

/// The words that begin a table's constraint rather than a column.
const CONSTRAINTS: &[&str] = &["CONSTRAINT", "PRIMARY", "FOREIGN", "UNIQUE", "CHECK", "EXCLUDE", "LIKE", "PERIOD"];

/// Which token of a column's definition its type ends before: 1 where it
/// has none.
fn type_end(toks: &[(Tok<'_>, usize, usize)]) -> usize {
    toks.iter().skip(1).position(|(t, _, _)| CLAUSES.iter().any(|k| is(t, k))).map_or(toks.len(), |p| p + 1)
}

/// The column an item of a table's body declares, or `None` for a
/// constraint.
fn parse_column(item: &str) -> Option<Column> {
    let toks = tokens(item);
    let first = toks.first()?.0;
    if CONSTRAINTS.iter().any(|k| is(&first, k)) {
        return None;
    }
    // MySQL's `KEY idx (a)`, ClickHouse's `INDEX i expr TYPE minmax` and
    // `PROJECTION p (SELECT …)` — where a column may be named key or index
    let group_at = |i: usize| matches!(toks.get(i), Some((Tok::Group(_), _, _)));
    if ["KEY", "INDEX", "PROJECTION"].iter().any(|k| is(&first, k)) && (group_at(1) || group_at(2) || toks.iter().any(|(t, _, _)| is(t, "TYPE"))) {
        return None;
    }
    let name = name_of(first)?;
    let ty_end = type_end(&toks);
    let ty = if ty_end > 1 { item[toks[1].1..toks[ty_end - 1].2].to_string() } else { String::new() };
    let rest = &toks[ty_end..];
    let has = |k: &str| rest.iter().any(|(t, _, _)| is(t, k));
    let primary = has("PRIMARY");
    let not_null = primary || rest.windows(2).any(|w| is(&w[0].0, "NOT") && is(&w[1].0, "NULL"));
    let filled = ["DEFAULT", "GENERATED", "AS", "IDENTITY", "AUTOINCREMENT", "AUTO_INCREMENT", "MATERIALIZED", "ALIAS", "EPHEMERAL"].iter().any(|k| has(k))
        || ty.to_ascii_uppercase().contains("SERIAL");
    Some(Column { name, ty, not_null, filled, key: primary || has("UNIQUE"), def: item.trim().to_string() })
}

// ── kinds ───────────────────────────────────────────────────────────

/// A column type's kind, as Crow reads the cells it holds (`describe`'s
/// words: int, float, str, bool, datetime).
fn kind(backend: &str, ty: &str) -> String {
    match backend {
        #[cfg(feature = "sqlite")]
        "sqlite" => crate::sqlite::kind_of_decl(ty).unwrap_or_default(),
        "clickhouse" => clickhouse_kind(ty).to_string(),
        _ => postgres_kind(ty).to_string(),
    }
}

/// A type's name folded: lower case, without its modifiers
/// (`numeric(10, 2)`, `timestamp(3) with time zone`), one space between
/// its words.
fn folded(ty: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in ty.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if depth == 0 => out.push(c.to_ascii_lowercase()),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A Postgres type's kind, by the name a statement or the catalog gives
/// it — as `postgres::pg_kind` reads a column of that type.
fn postgres_kind(ty: &str) -> &'static str {
    let t = folded(ty);
    if t.ends_with("[]") || t == "array" {
        return "str";
    }
    match t.as_str() {
        "smallint" | "integer" | "int" | "int2" | "int4" | "int8" | "bigint" | "serial" | "serial2" | "serial4" | "serial8" | "smallserial" | "bigserial" | "oid" => "int",
        "real" | "float" | "float4" | "float8" | "double precision" | "numeric" | "decimal" => "float",
        "boolean" | "bool" => "bool",
        "timestamp" | "timestamptz" | "timestamp without time zone" | "timestamp with time zone" | "date" => "datetime",
        _ => "str",
    }
}

/// A ClickHouse type's kind: a SQL name it takes for one of its types
/// (`INT`, `TEXT`, `DOUBLE`), or its own name as the catalog gives it.
fn clickhouse_kind(ty: &str) -> &'static str {
    match folded(ty).as_str() {
        "int" | "integer" | "tinyint" | "smallint" | "mediumint" | "bigint" | "int1" | "byte" | "signed" | "unsigned" => "int",
        "float" | "double" | "real" | "double precision" | "decimal" | "numeric" | "dec" => "float",
        "bool" | "boolean" => "bool",
        "text" | "varchar" | "char" | "character" | "character varying" | "string" | "tinytext" | "mediumtext" | "longtext" | "blob" | "clob" | "nvarchar"
        | "varbinary" | "binary" => "str",
        "date" | "datetime" | "timestamp" => "datetime",
        _ => crate::driven::ch_kind(ty),
    }
}

// ── the catalog ─────────────────────────────────────────────────────

/// A name as its database holds it: Postgres folds an unquoted name to
/// lower case; SQLite and ClickHouse keep it.
fn held(backend: &str, n: &Name) -> String {
    if backend == "postgres" && !n.quoted { n.text.to_lowercase() } else { n.text.clone() }
}

/// Whether two column names are one: SQLite's names ignore case.
fn same(backend: &str, a: &str, b: &str) -> bool {
    if backend == "sqlite" { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// A name quoted for a statement.
fn quoted(backend: &str, n: &str) -> String {
    if backend == "clickhouse" { format!("`{}`", n.replace('`', "``")) } else { format!("\"{}\"", n.replace('"', "\"\"")) }
}

/// The table as a statement names it.
fn table_ref(backend: &str, t: &Table) -> String {
    let name = quoted(backend, &held(backend, &t.name));
    match &t.schema {
        Some(s) => format!("{}.{}", quoted(backend, &held(backend, s)), name),
        None => name,
    }
}

fn strings(f: &CrowFrame, col: &str) -> Vec<String> {
    f.col_as_strings(col).unwrap_or_default()
}

/// The columns a table has, each with its type, or `None` when the
/// database has no such table. Only the catalog is read.
fn columns_of(tx: &dyn DbTx, backend: &str, t: &Table) -> Result<Option<Vec<(String, String)>>, String> {
    let name = serde_json::Value::String(held(backend, &t.name));
    let schema = t.schema.as_ref().map(|s| serde_json::Value::String(held(backend, s)));
    let (sql, params) = match (backend, schema) {
        // xinfo: a generated column too
        ("sqlite", None) => ("SELECT name, type FROM pragma_table_xinfo(?)", vec![name]),
        ("sqlite", Some(s)) => ("SELECT name, type FROM pragma_table_xinfo(?, ?)", vec![name, s]),
        ("clickhouse", None) => ("SELECT name, type FROM system.columns WHERE database = currentDatabase() AND table = ? ORDER BY position", vec![name]),
        ("clickhouse", Some(s)) => ("SELECT name, type FROM system.columns WHERE database = ? AND table = ? ORDER BY position", vec![s, name]),
        (_, None) => (
            "SELECT column_name::text AS name, COALESCE(domain_name::text, data_type::text) AS type FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = ? ORDER BY ordinal_position",
            vec![name],
        ),
        (_, Some(s)) => (
            "SELECT column_name::text AS name, COALESCE(domain_name::text, data_type::text) AS type FROM information_schema.columns \
             WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position",
            vec![s, name],
        ),
    };
    let f = tx.query(sql, &params)?;
    let names = strings(&f, "name");
    if names.is_empty() {
        return Ok(None);
    }
    let types = strings(&f, "type");
    Ok(Some(names.into_iter().zip(types.into_iter().chain(std::iter::repeat(String::new()))).collect()))
}

/// Whether a table holds a row.
fn has_rows(tx: &dyn DbTx, backend: &str, t: &Table) -> Result<bool, String> {
    Ok(tx.query(&format!("SELECT 1 AS one FROM {} LIMIT 1", table_ref(backend, t)), &[])?.nrows() > 0)
}

// ── differences ─────────────────────────────────────────────────────

/// One way a database differs from what a program declares on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// What differs, in words.
    pub what: String,
    /// The statements that would make the database hold what is declared.
    pub mend: Vec<String>,
    /// Why reconciling does not make it — it would lose data or guess —
    /// or `None` when it does.
    pub refused: Option<String>,
}

/// How the database differs from the tables declared on it. `missing`:
/// whether a declared table it lacks is a difference (`crow db diff`'s
/// draft makes it; at connect the program's own statement does).
fn differences(tx: &dyn DbTx, backend: &str, tables: &[Table], missing: bool) -> Result<Vec<Difference>, String> {
    let mut out = Vec::new();
    for t in tables {
        let Some(has) = columns_of(tx, backend, t)? else {
            if missing {
                out.push(Difference { what: format!("table '{}' is missing", t.shown()), mend: vec![t.create.clone()], refused: None });
            }
            continue;
        };
        let mut lacking: Vec<&Column> = Vec::new();
        let mut changed: Vec<&Column> = Vec::new();
        let mut kinds: Vec<Difference> = Vec::new();
        for c in &t.columns {
            let want = held(backend, &c.name);
            let Some((_, ty)) = has.iter().find(|(n, _)| same(backend, n, &want)) else {
                lacking.push(c);
                continue;
            };
            // a column declared without a type, or held without one
            // (SQLite), is of any kind
            if c.ty.trim().is_empty() || ty.trim().is_empty() || kind(backend, &c.ty) == kind(backend, ty) {
                continue;
            }
            changed.push(c);
            kinds.push(Difference {
                what: format!("column '{}' of table '{}' is {} in the database, declared {}", c.name.text, t.shown(), ty, c.ty),
                mend: retype(backend, t, c),
                refused: Some("reconciling does not change a column's kind: the values it holds may not convert".to_string()),
            });
        }
        // SQLite changes a column only by making its table anew: once for all
        // that change, and with those it lacks
        let anew = backend == "sqlite" && !changed.is_empty();
        if let (true, Some(last)) = (anew, kinds.last_mut()) {
            let (mend, why) = made_anew(tx, t, &changed, &lacking)?;
            if !mend.is_empty() {
                // (foreign keys held, dropping it deletes the rows that refer
                // to its; no transaction can let them go)
                let (begin, end) = (["PRAGMA foreign_keys = OFF", "BEGIN"], ["COMMIT", "PRAGMA foreign_keys = ON"]);
                last.mend = begin.map(String::from).into_iter().chain(mend).chain(end.map(String::from)).collect();
            }
            if let (Some(why), Some(refused)) = (why, &mut last.refused) {
                refused.push_str(&format!("; {}", why));
            }
        }
        if lacking.is_empty() {
            out.append(&mut kinds);
            continue;
        }
        // SQLite cannot add a key column in place, nor a NOT NULL one without
        // a default, nor, to a table with rows, one whose default is worked
        // out; no database can add a NOT NULL column without a value for the
        // rows a table has (a ClickHouse column takes its type's)
        let sqlite_cannot = |c: &Column| backend == "sqlite" && (c.key || (c.not_null && !c.filled));
        let works_out = |c: &Column| backend == "sqlite" && default_works_out(&c.def);
        let needs_value = |c: &Column| c.not_null && !c.filled && backend != "clickhouse";
        let full = lacking.iter().any(|c| sqlite_cannot(c) || works_out(c) || needs_value(c)) && has_rows(tx, backend, t)?;
        if !anew && !full && lacking.iter().any(|c| sqlite_cannot(c)) {
            // a table with no rows is made anew, nothing of its own lost
            let names: Vec<String> = lacking.iter().map(|c| format!("'{}'", c.name.text)).collect();
            let (mend, why) = made_anew(tx, t, &[], &lacking)?;
            out.push(Difference { what: format!("table '{}' lacks column{} {}", t.shown(), if names.len() == 1 { "" } else { "s" }, names.join(", ")), mend, refused: why });
            continue;
        }
        for c in lacking {
            let refused = if full && needs_value(c) {
                Some("it is NOT NULL without a default, and the table has rows: a value for them would be a guess".to_string())
            } else if anew {
                None
            } else if full && sqlite_cannot(c) {
                Some("SQLite cannot add a PRIMARY KEY or UNIQUE column to a table that has rows".to_string())
            } else if full && works_out(c) {
                Some("SQLite cannot add a column whose default is not a constant to a table that has rows".to_string())
            } else {
                None
            };
            // (the table made anew has it: added here too, it was there twice)
            let mend = if anew { Vec::new() } else { vec![format!("ALTER TABLE {} ADD COLUMN {}{}", table_ref(backend, t), if backend == "clickhouse" { "IF NOT EXISTS " } else { "" }, c.def)] };
            out.push(Difference { what: format!("table '{}' lacks column '{}'", t.shown(), c.name.text), mend, refused });
        }
        out.append(&mut kinds);
    }
    Ok(out)
}

/// Whether a SQLite column's default is worked out as a row is written
/// (`CURRENT_TIMESTAMP`, `(datetime('now'))`), not a constant (`0`,
/// `(-1.5)`, `(x'00')`): SQLite's own answer.
fn default_works_out(def: &str) -> bool {
    let toks = tokens(def);
    let Some(i) = toks.iter().position(|(t, _, _)| is(t, "DEFAULT")) else { return false };
    let Some((Tok::Group(_) | Tok::Word(_), from, to)) = toks.get(i + 1) else { return false };
    sqlite_refuses(&["CREATE TABLE t (a)", "INSERT INTO t VALUES (1)", &format!("ALTER TABLE t ADD COLUMN c DEFAULT {}", &def[*from..*to])]).is_some_and(|why| why.contains("non-constant default"))
}

/// Why SQLite refuses one of some statements, asked of a database in memory.
#[cfg(feature = "sqlite")]
fn sqlite_refuses(statements: &[&str]) -> Option<String> {
    use crate::CrowDb;
    let scratch = crate::sqlite::CrowSqliteDb::memory().ok()?;
    statements.iter().find_map(|s| scratch.exec(s, &[]).err())
}

#[cfg(not(feature = "sqlite"))]
fn sqlite_refuses(_statements: &[&str]) -> Option<String> {
    None
}

/// The statements that made what a SQLite database holds, in order, of the
/// kinds and names `which` asks for: each `?` in it is the table's name.
fn kept_statements(tx: &dyn DbTx, t: &Table, schema: &str, which: &str) -> Result<Vec<String>, String> {
    let named = vec![serde_json::json!(t.name.text); which.matches('?').count()];
    Ok(strings(&tx.query(&format!("SELECT sql FROM {}sqlite_master WHERE sql IS NOT NULL AND {} ORDER BY rowid", schema, which), &named)?, "sql"))
}

/// The statements that make a SQLite table anew in one transaction, and why
/// they would not do, where they would not. It is made from its own
/// statement, as the database keeps it, with the `changed` columns' types as
/// they are declared and the `lacking` ones after its last: a column or a rule
/// the program does not declare, its rows, the number its next row takes, and
/// what was made on it all stay.
fn made_anew(tx: &dyn DbTx, t: &Table, changed: &[&Column], lacking: &[&Column]) -> Result<(Vec<String>, Option<String>), String> {
    let quote = |n: &str| quoted("sqlite", n);
    let schema = t.schema.as_ref().map(|s| format!("{}.", quote(&s.text))).unwrap_or_default();
    let own = kept_statements(tx, t, &schema, "type = 'table' AND lower(name) = lower(?)")?;
    let Some(own) = own.first().and_then(|sql| parse_table(sql)) else {
        return Ok((Vec::new(), Some(format!("what makes '{}' is no CREATE TABLE of columns, to make it anew from", t.shown()))));
    };
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut last = 0;
    for item in items(&own.body) {
        let at = item.as_ptr() as usize - own.body.as_ptr() as usize;
        let Some(column) = parse_column(item) else { continue };
        last = at + item.len();
        let toks = tokens(item);
        let end = type_end(&toks);
        if let (Some(c), true) = (changed.iter().find(|c| same("sqlite", &c.name.text, &column.name.text)), end > 1) {
            edits.push((at + toks[1].1, at + toks[end - 1].2, c.ty.clone()));
        }
    }
    edits.push((last, last, lacking.iter().map(|c| format!(", {}", c.def)).collect()));
    let mut body = own.body.clone();
    for (from, to, text) in edits.into_iter().rev() {
        body.replace_range(from..to, &text);
    }
    let name = own.name.text.as_str();
    let new = format!("{}_new", name);
    let (table, fresh) = (format!("{}{}", schema, quote(name)), format!("{}{}", schema, quote(&new)));
    // (a line comment at the end of the body ends with its line)
    let made = |name: &str| format!("CREATE TABLE {} ({}){}{}", name, body, if own.after.is_empty() { "" } else { " " }, own.after);
    if let Some(why) = sqlite_refuses(&[&made(&quote(name))]) {
        return Ok((Vec::new(), Some(format!("SQLite would have to make the table anew, and refuses it as declared: {}", why))));
    }
    let mut out = vec![made(&fresh)];
    if pieces(&own.body, Dialect::Sqlite).any(|(p, w)| p == Piece::Word && w.eq_ignore_ascii_case("AUTOINCREMENT")) {
        let text = |n: &str| format!("'{}'", n.replace('\'', "''"));
        out.push(format!("INSERT INTO {schema}sqlite_sequence (name, seq) SELECT {}, seq FROM {schema}sqlite_sequence WHERE name = {}", text(&new), text(name)));
    }
    // (a generated column is given no value)
    let (from, of) = match &t.schema {
        Some(s) => ("pragma_table_xinfo(?, ?)", vec![serde_json::json!(t.name.text), serde_json::json!(s.text)]),
        None => ("pragma_table_xinfo(?)", vec![serde_json::json!(t.name.text)]),
    };
    let columns = strings(&tx.query(&format!("SELECT name FROM {} WHERE hidden = 0", from), &of)?, "name").iter().map(|n| quote(n)).collect::<Vec<_>>().join(", ");
    out.push(format!("INSERT INTO {} ({}) SELECT {} FROM {}", fresh, columns, columns, table));
    out.push(format!("DROP TABLE {}", table));
    let rename = format!("ALTER TABLE {} RENAME TO {}", fresh, quote(name));
    // (a view that reads the table, or another's trigger that writes it, stops
    // the rename, which looks at them while the table is gone)
    if kept_statements(tx, t, &schema, "type IN ('view', 'trigger') AND lower(tbl_name) <> lower(?) AND instr(lower(sql), lower(?)) > 0")?.is_empty() {
        out.push(rename);
    } else {
        out.extend(["PRAGMA legacy_alter_table = ON".to_string(), rename, "PRAGMA legacy_alter_table = OFF".to_string()]);
    }
    out.extend(kept_statements(tx, t, &schema, "type IN ('index', 'trigger') AND lower(tbl_name) = lower(?)")?);
    Ok((out, None))
}

/// The statements that would give a column its declared type, where the
/// database can change one in place.
fn retype(backend: &str, t: &Table, c: &Column) -> Vec<String> {
    let table = table_ref(backend, t);
    let col = quoted(backend, &held(backend, &c.name));
    match backend {
        "postgres" => vec![format!("ALTER TABLE {} ALTER COLUMN {} TYPE {} USING {}::{}", table, col, c.ty, col, c.ty)],
        "clickhouse" => vec![format!("ALTER TABLE {} MODIFY COLUMN {} {}", table, col, c.ty)],
        _ => Vec::new(),
    }
}

/// Differences as a stop's words: each (with why reconciling does not
/// make it, when that is the stop), and the statements that would mend it.
fn report(head: String, diffs: &[&Difference], reasons: bool) -> String {
    let mut out = head;
    for d in diffs {
        out.push_str("\n  ");
        out.push_str(&d.what);
        if let (true, Some(why)) = (reasons, &d.refused) {
            out.push_str(" — ");
            out.push_str(why);
        }
        for m in &d.mend {
            out.push_str("\n      ");
            out.push_str(m);
            out.push(';');
        }
    }
    out
}

// ── at connect ──────────────────────────────────────────────────────

/// Statements on a handle, outside any transaction: what verifying reads
/// through.
struct Direct<'a>(&'a DbHandle);

impl DbTx for Direct<'_> {
    fn query(&self, sql: &str, params: &[serde_json::Value]) -> Result<CrowFrame, String> {
        self.0.query(sql, params)
    }
    fn exec(&self, sql: &str, params: &[serde_json::Value]) -> Result<i64, String> {
        self.0.exec(sql, params)
    }
}

/// Check that the database holds the tables declared on it, in `mode`:
/// reconciling makes what it lacks, or stops with what it will not make,
/// making nothing; verifying stops with every difference.
pub(crate) fn check(handle: &DbHandle, url: &str, tables: &[Table], mode: Mode) -> Result<(), String> {
    let backend = handle.backend_name().to_string();
    match mode {
        Mode::Trust => Ok(()),
        Mode::Verify => {
            let diffs = differences(&Direct(handle), &backend, tables, false)?;
            if diffs.is_empty() {
                return Ok(());
            }
            let head = format!("the database at {} does not hold what the program declares (schema = 'verify'):", shown_url(url));
            Err(report(head, &diffs.iter().collect::<Vec<_>>(), false))
        }
        Mode::Reconcile => handle.schema_lock(&|tx| {
            let diffs = differences(tx, &backend, tables, false)?;
            let refused: Vec<&Difference> = diffs.iter().filter(|d| d.refused.is_some()).collect();
            if !refused.is_empty() {
                let head = format!("the database at {} differs from what the program declares in ways reconciling will not make (schema = 'reconcile'):", shown_url(url));
                return Err(report(head, &refused, true));
            }
            for d in &diffs {
                for m in &d.mend {
                    tx.exec(m, &[])?;
                }
            }
            Ok(())
        }),
    }
}

/// Open a connection — the one `connect` of both modes — and check the
/// database holds the tables the program declares on it (`declared`: the
/// statements declaring them, as the lowering found them), in the mode the
/// program runs in. A `pool_size` of `None` or 0 is the backend's default.
pub fn connect(url: &str, pool_size: Option<usize>, declared: &[&str]) -> Result<DbHandle, String> {
    let handle = crate::connect(url, pool_size.filter(|n| *n > 0))?;
    let tables: Vec<Table> = declared.iter().filter_map(|s| parse_table(s)).collect();
    // (a replay has no database to compare: its reads are what was kept)
    if tables.is_empty() || crate::fixtures::replaying_for(url).is_some() {
        return Ok(handle);
    }
    let mode = mode()?;
    if mode == Mode::Trust {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| eprintln!("schema not verified — schema = 'trust'"));
        return Ok(handle);
    }
    // a database opened new holds no tables: nothing to compare
    if url.strip_prefix("sqlite://").is_some_and(|p| p.is_empty() || p.contains(":memory:")) {
        return Ok(handle);
    }
    // each database once a run for what is declared on it: parts that open
    // one connection check it once
    static CHECKED: Mutex<BTreeSet<(String, Vec<String>)>> = Mutex::new(BTreeSet::new());
    let key = (url.to_string(), declared.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    if CHECKED.lock().unwrap_or_else(|p| p.into_inner()).contains(&key) {
        return Ok(handle);
    }
    check(&handle, url, &tables, mode)?;
    CHECKED.lock().unwrap_or_else(|p| p.into_inner()).insert(key);
    Ok(handle)
}

/// What `crow db diff` prints for one connection: the statements that
/// would make the database at `url` hold what is declared on it —
/// reconciling's, a declared table it lacks included, and, commented out,
/// the changes reconciling will not make. Only the catalog is read; a
/// SQLite file that is not there is not made.
pub fn diff(url: &str, declared: &[&str]) -> Result<String, String> {
    let tables: Vec<Table> = declared.iter().filter_map(|s| parse_table(s)).collect();
    let absent = url.strip_prefix("sqlite://").is_some_and(|p| p.is_empty() || p.contains(":memory:") || !std::path::Path::new(p).exists());
    let diffs = if absent {
        tables.iter().map(|t| Difference { what: format!("table '{}' is missing", t.shown()), mend: vec![t.create.clone()], refused: None }).collect()
    } else {
        let handle = crate::connect(url, Some(1))?;
        let backend = handle.backend_name().to_string();
        differences(&Direct(&handle), &backend, &tables, true)?
    };
    let mut out = String::new();
    for d in &diffs {
        out.push_str(&format!("-- {}\n", d.what));
        match &d.refused {
            None => {
                for m in &d.mend {
                    out.push_str(&format!("{};\n", m));
                }
            }
            Some(why) => {
                out.push_str(&format!("-- not made by reconciling: {}\n", why));
                for m in &d.mend {
                    for line in format!("{};", m).lines() {
                        out.push_str(&format!("-- {}\n", line));
                    }
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(sql: &[&str]) -> Vec<Table> {
        sql.iter().filter_map(|s| parse_table(s)).collect()
    }

    #[test]
    fn a_create_statement_declares_its_table_and_columns() {
        let t = parse_table(
            "CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, \"Title\" TEXT NOT NULL, points NUMERIC(10, 2) DEFAULT 0, \
             board INTEGER REFERENCES boards(id), UNIQUE (board, \"Title\"), FOREIGN KEY (board) REFERENCES boards(id)) STRICT;",
        )
        .expect("a table");
        assert_eq!(t.name, Name { text: "cards".into(), quoted: false });
        assert_eq!(t.schema, None);
        assert_eq!(t.create, "CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, \"Title\" TEXT NOT NULL, points NUMERIC(10, 2) DEFAULT 0, board INTEGER REFERENCES boards(id), UNIQUE (board, \"Title\"), FOREIGN KEY (board) REFERENCES boards(id)) STRICT");
        let cols: Vec<(&str, &str, bool, bool, bool)> = t.columns.iter().map(|c| (c.name.text.as_str(), c.ty.as_str(), c.not_null, c.filled, c.key)).collect();
        assert_eq!(
            cols,
            vec![
                ("id", "INTEGER", true, false, true),
                ("Title", "TEXT", true, false, false),
                ("points", "NUMERIC(10, 2)", false, true, false),
                ("board", "INTEGER", false, false, false),
            ]
        );
        assert!(t.columns[1].name.quoted);
        assert_eq!(t.columns[2].def, "points NUMERIC(10, 2) DEFAULT 0");
        // a schema, ClickHouse's clauses, a column named key
        let t = parse_table("create table analytics.events (ts DateTime64(3, 'UTC'), key String, v Nullable(Float64) CODEC(ZSTD), INDEX i v TYPE minmax GRANULARITY 1) ENGINE = MergeTree ORDER BY (ts, key)").expect("a table");
        assert_eq!(t.schema.map(|s| s.text), Some("analytics".to_string()));
        let cols: Vec<(&str, &str)> = t.columns.iter().map(|c| (c.name.text.as_str(), c.ty.as_str())).collect();
        assert_eq!(cols, vec![("ts", "DateTime64(3, 'UTC')"), ("key", "String"), ("v", "Nullable(Float64)")]);
        // a column with no type, a serial, a comment
        let t = parse_table("CREATE TABLE t (a, id SERIAL NOT NULL, -- the name\n name TEXT)").expect("a table");
        let cols: Vec<(&str, &str, bool)> = t.columns.iter().map(|c| (c.name.text.as_str(), c.ty.as_str(), c.filled)).collect();
        assert_eq!(cols, vec![("a", "", false), ("id", "SERIAL", true), ("name", "TEXT", false)]);
        // a comment's apostrophe and parenthesis are its own
        let t = parse_table("CREATE TABLE t (id INTEGER, -- it's the key :)\n name TEXT /* not (yet */ NOT NULL) STRICT").expect("a table");
        assert_eq!(t.columns.iter().map(|c| c.def.as_str()).collect::<Vec<_>>(), vec!["id INTEGER", "name TEXT /* not (yet */ NOT NULL"]);
        // a default worked out as a row is written, and one that is not
        for (def, works_out) in [("a TEXT DEFAULT CURRENT_TIMESTAMP", true), ("a TEXT DEFAULT (datetime('now'))", true), ("a INT DEFAULT (1 + 1)", true), ("a TEXT DEFAULT (CURRENT_DATE)", true), ("a INT DEFAULT (0)", false), ("a REAL DEFAULT (-1.5)", false), ("a TEXT DEFAULT ('now')", false), ("a TEXT DEFAULT 'now'", false), ("a TEXT", false), ("a INT DEFAULT (0x10)", false), ("a INT DEFAULT (- 5)", false), ("a INT DEFAULT (1_000)", false), ("a BLOB DEFAULT (x'00')", false), ("a INT DEFAULT (0 /* none */) NOT NULL", false), ("a INT DEFAULT TRUE", false)] {
            assert_eq!(default_works_out(def), works_out, "{}", def);
        }
        // what declares no table
        assert_eq!(parse_table("CREATE TABLE t AS SELECT 1 AS one"), None);
        assert_eq!(parse_table("CREATE INDEX i ON t (a)"), None);
        assert_eq!(parse_table("CREATE TEMP TABLE t (a INTEGER)"), None);
        assert_eq!(dropped_table("DROP TABLE IF EXISTS \"Cards\"").map(|n| n.text), Some("Cards".to_string()));
        assert_eq!(dropped_table("DROP INDEX i"), None);
    }

    #[test]
    fn a_type_is_of_the_kind_its_cells_are_read_as() {
        assert_eq!(postgres_kind("timestamp(3) with time zone"), "datetime");
        assert_eq!(postgres_kind("TIMESTAMPTZ"), "datetime");
        assert_eq!(postgres_kind("NUMERIC(10, 2)"), "float");
        assert_eq!(postgres_kind("character varying"), "str");
        assert_eq!(postgres_kind("INTEGER[]"), "str");
        assert_eq!(postgres_kind("BIGSERIAL"), "int");
        {
            assert_eq!(clickhouse_kind("INT"), "int");
            assert_eq!(clickhouse_kind("Int32"), "int");
            assert_eq!(clickhouse_kind("TEXT"), "str");
            assert_eq!(clickhouse_kind("LowCardinality(Nullable(String))"), "str");
            assert_eq!(clickhouse_kind("DateTime64(3)"), "datetime");
        }
    }

    #[cfg(feature = "sqlite")]
    mod sqlite {
        use super::super::*;
        use super::tables;

        /// A file database in a directory of its own, removed when dropped.
        struct Scratch(std::path::PathBuf);

        impl Scratch {
            fn new(name: &str) -> (Scratch, String) {
                let dir = std::env::temp_dir().join(format!("crow_schema_{}_{}", name, std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                let url = format!("sqlite://{}", dir.join("app.db").display());
                (Scratch(dir), url)
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn columns(h: &DbHandle, table: &str) -> Vec<String> {
            h.query(&format!("SELECT name FROM pragma_table_info('{}')", table), &[]).unwrap().col_as_strings("name").unwrap_or_default()
        }

        const CARDS: &str = "CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, title TEXT, done INTEGER NOT NULL DEFAULT 0)";

        /// Reconciling adds the columns a table the database has lacks, and
        /// then verifying finds nothing to say; a table it lacks is left to
        /// the program's own statement.
        #[test]
        fn reconciling_adds_the_columns_a_table_lacks() {
            let (_dir, url) = Scratch::new("adds");
            let h = crate::connect(&url, None).unwrap();
            h.exec("CREATE TABLE cards (id INTEGER PRIMARY KEY)", &[]).unwrap();
            h.exec("INSERT INTO cards (id) VALUES (1)", &[]).unwrap();
            let declared = tables(&[CARDS, "CREATE TABLE IF NOT EXISTS boards (id INTEGER PRIMARY KEY)"]);
            let refused = check(&h, &url, &declared, Mode::Verify).unwrap_err();
            assert!(refused.contains("table 'cards' lacks column 'title'\n      ALTER TABLE \"cards\" ADD COLUMN title TEXT;"), "{}", refused);
            assert!(refused.contains("table 'cards' lacks column 'done'"), "{}", refused);
            assert!(!refused.contains("boards"), "{}", refused);
            check(&h, &url, &declared, Mode::Reconcile).unwrap();
            assert_eq!(columns(&h, "cards"), vec!["id", "title", "done"]);
            assert_eq!(columns(&h, "boards"), Vec::<String>::new());
            check(&h, &url, &declared, Mode::Verify).unwrap();
            let done = h.query("SELECT done FROM cards", &[]).unwrap();
            assert_eq!(done.col_as_strings("done").unwrap(), vec!["0"]);
        }

        /// What reconciling cannot make without a guess or a loss stops it,
        /// and nothing is made: a NOT NULL column without a default for a
        /// table with rows, a column of another kind.
        #[test]
        fn reconciling_refuses_what_would_lose_data_or_guess() {
            let (_dir, url) = Scratch::new("refuses");
            let h = crate::connect(&url, None).unwrap();
            h.exec("CREATE TABLE cards (id INTEGER PRIMARY KEY, points TEXT)", &[]).unwrap();
            h.exec("INSERT INTO cards (id, points) VALUES (1, 'three')", &[]).unwrap();
            let declared = tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, points TEXT, title TEXT, due TEXT NOT NULL)"]);
            let refused = check(&h, &url, &declared, Mode::Reconcile).unwrap_err();
            assert!(refused.contains("table 'cards' lacks column 'due' — it is NOT NULL without a default, and the table has rows"), "{}", refused);
            assert!(refused.contains("ALTER TABLE \"cards\" ADD COLUMN due TEXT NOT NULL;"), "{}", refused);
            // all or nothing: 'title' was not added either
            assert_eq!(columns(&h, "cards"), vec!["id", "points"]);
            let declared = tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, points INTEGER)"]);
            for mode in [Mode::Reconcile, Mode::Verify] {
                let refused = check(&h, &url, &declared, mode).unwrap_err();
                assert!(refused.contains("column 'points' of table 'cards' is TEXT in the database, declared INTEGER"), "{}", refused);
                assert!(refused.contains("CREATE TABLE \"cards_new\" (id INTEGER PRIMARY KEY, points INTEGER);"), "{}", refused);
            }
        }

        /// A column SQLite cannot add in place, to a table with no rows, is
        /// made by making the table anew.
        #[test]
        fn an_empty_table_is_made_anew_for_a_column_sqlite_cannot_add() {
            let (_dir, url) = Scratch::new("anew");
            let h = crate::connect(&url, None).unwrap();
            h.exec("CREATE TABLE cards (id INTEGER PRIMARY KEY)", &[]).unwrap();
            let declared = tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, due TEXT NOT NULL)"]);
            check(&h, &url, &declared, Mode::Reconcile).unwrap();
            assert_eq!(columns(&h, "cards"), vec!["id", "due"]);
        }

        /// What was made on the table by hand is made on it again, and a
        /// column the program does not declare is never dropped with it.
        #[test]
        fn a_table_made_anew_keeps_what_is_not_the_programs() {
            let (_dir, url) = Scratch::new("anew_keeps");
            let h = crate::connect(&url, None).unwrap();
            h.exec("CREATE TABLE cards (id INTEGER PRIMARY KEY, title TEXT)", &[]).unwrap();
            h.exec("CREATE INDEX by_title ON Cards (title)", &[]).unwrap();
            h.exec("CREATE TRIGGER told AFTER INSERT ON cards BEGIN UPDATE cards SET title = 'new' WHERE id = new.id; END", &[]).unwrap();
            let made = |h: &DbHandle| h.query("SELECT name FROM sqlite_master ORDER BY name", &[]).unwrap().col_as_strings("name").unwrap();
            check(&h, &url, &tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, title TEXT, due TEXT NOT NULL)"]), Mode::Reconcile).unwrap();
            assert_eq!(columns(&h, "cards"), vec!["id", "title", "due"]);
            assert_eq!(made(&h), vec!["by_title", "cards", "told"]);
            // (a column of its own is no reason to stop)
            check(&h, &url, &tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, due TEXT NOT NULL, at TEXT NOT NULL)"]), Mode::Reconcile).unwrap();
            assert_eq!(columns(&h, "cards"), vec!["id", "title", "due", "at"]);
            assert_eq!(made(&h), vec!["by_title", "cards", "told"]);
            let refused = check(&h, &url, &tables(&["CREATE TABLE IF NOT EXISTS cards (nr INTEGER PRIMARY KEY, title TEXT)"]), Mode::Reconcile).unwrap_err();
            assert!(refused.contains("table 'cards' lacks column 'nr' — SQLite would have to make the table anew, and refuses it as declared: ") && refused.contains("more than one primary key"), "{}", refused);
            assert_eq!(columns(&h, "cards"), vec!["id", "title", "due", "at"]);
        }

        /// A table's own rules, which no program declares, and the number its
        /// next row takes are not lost with it: a table made anew had taken a
        /// second card of one name, of minus five points, and numbered it 1
        #[test]
        fn a_table_made_anew_keeps_its_rules_and_its_counter() {
            let (_dir, url) = Scratch::new("anew_rules");
            let h = crate::connect(&url, None).unwrap();
            for sql in [
                "CREATE TABLE people (id INTEGER PRIMARY KEY)",
                "INSERT INTO people VALUES (1)",
                "CREATE TABLE cards (id INTEGER PRIMARY KEY AUTOINCREMENT, -- the number\n slug TEXT COLLATE NOCASE, points INTEGER CHECK (points >= 0) /* no less */, owner INTEGER REFERENCES people(id) ON DELETE CASCADE,\n UNIQUE (owner, slug) -- one each\n) STRICT",
                "CREATE VIEW owned AS SELECT slug FROM cards WHERE owner IS NOT NULL",
                "INSERT INTO cards VALUES (500, 'last', 1, 1)",
                "DELETE FROM cards",
            ] {
                h.exec(sql, &[]).unwrap();
            }
            check(&h, &url, &tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, slug TEXT, points INTEGER, owner INTEGER, due TEXT NOT NULL)"]), Mode::Reconcile).unwrap();
            assert_eq!(columns(&h, "cards"), vec!["id", "slug", "points", "owner", "due"]);
            let add = |slug: &str, points: i64, owner: i64| h.exec("INSERT INTO cards (slug, points, owner, due) VALUES (?, ?, ?, 'now')", &[slug.into(), points.into(), owner.into()]).map_err(|e| e.split(':').next().unwrap_or("").to_string());
            assert_eq!(add("one", 1, 1), Ok(1));
            assert_eq!(add("ONE", 1, 1), Err("UNIQUE constraint failed".to_string()));
            assert_eq!(add("two", -5, 1), Err("CHECK constraint failed".to_string()));
            assert_eq!(add("two", 1, 2), Err("FOREIGN KEY constraint failed".to_string()));
            assert!(h.exec("INSERT INTO cards (slug, points, due) VALUES ('s', 'many', 'now')", &[]).is_err(), "the table is STRICT");
            let said = h.query("SELECT id, slug FROM cards", &[]).unwrap();
            assert_eq!((said.col_as_strings("id").unwrap(), said.col_as_strings("slug").unwrap()), (vec!["501".to_string()], vec!["one".to_string()]));
            assert_eq!(h.query("SELECT slug FROM owned", &[]).unwrap().nrows(), 1);
        }

        /// The draft that changes a column's kind, applied as it is given:
        /// the rows of the tables that refer to this one, its columns no
        /// program declares and what was made on it had gone with it, and the
        /// column it lacked came twice
        #[test]
        fn a_drafted_change_of_kind_loses_nothing() {
            let (dir, url) = Scratch::new("kind");
            let h = crate::connect(&url, None).unwrap();
            for sql in [
                "CREATE TABLE cards (id INTEGER PRIMARY KEY, points TEXT, price TEXT DEFAULT '1', note TEXT, twice TEXT AS (points || points))",
                "CREATE UNIQUE INDEX one_note ON cards (note)",
                "CREATE TABLE told (n INTEGER)",
                "CREATE TRIGGER tells AFTER INSERT ON cards BEGIN INSERT INTO told VALUES (new.id); END",
                "CREATE TABLE marks (card INTEGER REFERENCES cards(id) ON DELETE CASCADE)",
                "CREATE TRIGGER marked AFTER INSERT ON marks BEGIN UPDATE cards SET note = note || '!' WHERE id = new.card; END",
                "INSERT INTO cards (id, points, note) VALUES (1, '3', 'a'), (2, '40', 'b')",
                "INSERT INTO marks VALUES (1), (2)",
            ] {
                h.exec(sql, &[]).unwrap();
            }
            let declared = ["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, points INTEGER, price REAL, due TEXT)"];
            let refused = check(&h, &url, &tables(&declared), Mode::Reconcile).unwrap_err();
            assert_eq!(refused.matches("CREATE TABLE \"cards_new\"").count(), 1, "one table, made once: {}", refused);
            let draft = diff(&url, &declared).unwrap();
            assert!(!draft.contains("ADD COLUMN"), "{}", draft);
            assert!(draft.starts_with("-- table 'cards' lacks column 'due'\n-- column 'points' of table 'cards' is TEXT in the database, declared INTEGER\n"), "{}", draft);
            let migration: Vec<&str> = draft.lines().skip_while(|l| !l.contains("PRAGMA")).filter_map(|l| l.strip_prefix("-- ")).collect();
            let files = dir.0.join("migrations");
            std::fs::create_dir_all(&files).unwrap();
            std::fs::write(files.join("001_points.sql"), migration.join("\n")).unwrap();
            assert_eq!(h.migrate(files.to_str().unwrap()), Ok(1), "{}", draft);
            assert_eq!(columns(&h, "cards"), vec!["id", "points", "price", "note", "due"]);
            let one = |sql: &str| h.query(sql, &[]).unwrap().col_as_strings("n").unwrap().join(" ");
            assert_eq!(one("SELECT id || typeof(points) || points || typeof(price) || note || twice AS n FROM cards ORDER BY id"), "1integer3reala!33 2integer40realb!4040");
            assert_eq!(one("SELECT card AS n FROM marks"), "1 2");
            assert_eq!(one("SELECT name AS n FROM sqlite_master WHERE type IN ('index', 'trigger') AND sql IS NOT NULL ORDER BY name"), "marked one_note tells");
            assert_eq!(one("SELECT count(*) AS n FROM told"), "2", "a row copied is none inserted by a program");
            assert_eq!(one("SELECT foreign_keys AS n FROM pragma_foreign_keys"), "1");
            check(&h, &url, &tables(&declared), Mode::Verify).unwrap();
        }

        /// A default SQLite works out as a row is written is no value for the
        /// rows a table has: the stop says which column, where it had been
        /// SQLite's own words alone.
        #[test]
        fn a_default_worked_out_is_added_to_an_empty_table_alone() {
            let (_dir, url) = Scratch::new("works_out");
            let h = crate::connect(&url, None).unwrap();
            h.exec("CREATE TABLE cards (id INTEGER PRIMARY KEY)", &[]).unwrap();
            check(&h, &url, &tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, made TEXT DEFAULT CURRENT_TIMESTAMP)"]), Mode::Reconcile).unwrap();
            assert_eq!(columns(&h, "cards"), vec!["id", "made"]);
            h.exec("INSERT INTO cards (id) VALUES (1)", &[]).unwrap();
            let refused = check(&h, &url, &tables(&["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, made TEXT, seen TEXT DEFAULT (datetime('now')))"]), Mode::Reconcile).unwrap_err();
            assert!(refused.contains("table 'cards' lacks column 'seen' — SQLite cannot add a column whose default is not a constant to a table that has rows"), "{}", refused);
        }

        /// Two processes starting at once reconcile one after the other: the
        /// second finds the column made.
        #[test]
        fn two_connections_reconcile_one_after_the_other() {
            let (dir, url) = Scratch::new("race");
            let first = crate::connect(&url, None).unwrap();
            first.exec("CREATE TABLE cards (id INTEGER PRIMARY KEY)", &[]).unwrap();
            let path = dir.0.join("app.db").display().to_string();
            let declared = tables(&[CARDS]);
            std::thread::scope(|s| {
                for _ in 0..4 {
                    let (path, url, declared) = (path.clone(), url.clone(), declared.clone());
                    s.spawn(move || {
                        // a connection of its own, as another process has
                        let h = DbHandle::new(crate::sqlite::CrowSqliteDb::open(&path).unwrap());
                        check(&h, &url, &declared, Mode::Reconcile).unwrap();
                    });
                }
            });
            assert_eq!(columns(&first, "cards"), vec!["id", "title", "done"]);
        }

        /// `crow db diff`'s draft: a missing table's statement, a missing
        /// column's, and, commented out, what reconciling will not make.
        #[test]
        fn the_diff_drafts_every_change_and_comments_out_the_unsafe() {
            let (_dir, url) = Scratch::new("diff");
            let h = crate::connect(&url, None).unwrap();
            h.exec("CREATE TABLE cards (id INTEGER PRIMARY KEY, points TEXT)", &[]).unwrap();
            let draft = diff(&url, &[CARDS, "CREATE TABLE IF NOT EXISTS boards (id INTEGER PRIMARY KEY)", "CREATE TABLE IF NOT EXISTS points (p TEXT)"]).unwrap();
            assert!(draft.contains("-- table 'cards' lacks column 'title'\nALTER TABLE \"cards\" ADD COLUMN title TEXT;\n"), "{}", draft);
            assert!(draft.contains("-- table 'boards' is missing\nCREATE TABLE IF NOT EXISTS boards (id INTEGER PRIMARY KEY);\n"), "{}", draft);
            let draft = diff(&url, &["CREATE TABLE IF NOT EXISTS cards (id INTEGER PRIMARY KEY, points INTEGER)"]).unwrap();
            assert!(draft.contains("-- not made by reconciling: "), "{}", draft);
            assert!(draft.contains("-- DROP TABLE \"cards\";"), "{}", draft);
            // a file that is not there is not made
            let absent = url.replace("app.db", "absent.db");
            assert!(diff(&absent, &[CARDS]).unwrap().contains("-- table 'cards' is missing"));
            assert!(!std::path::Path::new(absent.trim_start_matches("sqlite://")).exists());
        }
    }
}
