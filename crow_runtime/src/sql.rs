//! Reading SQL text for what it touches: the tables a statement reads and
//! writes. The compiler reads a program's literals with it (a derivation's
//! read set, a handler's writes); the database layer reads the statements
//! it runs with it (the interpreter's handlers, whose writes wake readers).

/// Whose SQL a statement is, for what each database writes its own way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    Postgres,
    Clickhouse,
    /// Not known, as where the compiler reads a literal: what they share.
    Any,
}

impl Dialect {
    /// The dialect of a connection's backend, by the name it shows.
    pub fn of(backend: &str) -> Dialect {
        match backend {
            "sqlite" => Dialect::Sqlite,
            "postgres" => Dialect::Postgres,
            "clickhouse" => Dialect::Clickhouse,
            _ => Dialect::Any,
        }
    }
}

/// What a piece of a statement is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece {
    /// White space, or a comment whole.
    Space,
    /// A string whole: `'…'`, or what a pair of dollar tags holds.
    Text,
    /// A name in its quotes, or in SQLite's brackets.
    Quoted,
    /// A word: a keyword, a bare name, a number.
    Word,
    /// Any other character, alone.
    Mark,
}

/// A statement's pieces in order, which joined again are the statement: the
/// one reader of where a string, a quoted name and a comment end. What is
/// inside one of those — a quote, a `?`, a keyword — is its own text.
pub fn pieces(sql: &str, dialect: Dialect) -> Pieces<'_> {
    Pieces { sql, at: 0, dialect, escaped: false }
}

pub struct Pieces<'a> {
    sql: &'a str,
    at: usize,
    dialect: Dialect,
    /// The piece before is Postgres's `E`, whose string reads backslashes.
    escaped: bool,
}

impl<'a> Iterator for Pieces<'a> {
    type Item = (Piece, &'a str);

    fn next(&mut self) -> Option<(Piece, &'a str)> {
        let b = self.sql.as_bytes();
        let i = self.at;
        let c = *b.get(i)?;
        let after = b.get(i + 1).copied().unwrap_or(0);
        let clickhouse = self.dialect == Dialect::Clickhouse;
        let (piece, end) = match c {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c => (Piece::Space, i + 1),
            b'-' if after == b'-' => (Piece::Space, past_first(b, i, b"\n")),
            b'#' if clickhouse && matches!(after, b' ' | b'!') => (Piece::Space, past_first(b, i, b"\n")),
            b'/' if after == b'*' => (Piece::Space, past_comment(b, i, self.dialect == Dialect::Postgres)),
            b'\'' => (Piece::Text, past_quote(b, i, clickhouse || self.escaped)),
            b'"' => (Piece::Quoted, past_quote(b, i, clickhouse)),
            b'`' if self.dialect != Dialect::Postgres => (Piece::Quoted, past_quote(b, i, clickhouse)),
            b'[' if self.dialect == Dialect::Sqlite => (Piece::Quoted, past_first(b, i, b"]")),
            b'$' if self.dialect != Dialect::Sqlite => past_dollars(b, i),
            c if in_name(c) => (Piece::Word, b[i..].iter().position(|c| !in_name(*c) && *c != b'$').map_or(b.len(), |n| i + n)),
            _ => (Piece::Mark, i + 1),
        };
        self.at = end;
        let text = &self.sql[i..end];
        self.escaped = self.dialect == Dialect::Postgres && piece == Piece::Word && text.eq_ignore_ascii_case("e");
        Some((piece, text))
    }
}

/// Whether a byte is one of a name's: a letter, a digit, `_`, or part of a
/// letter past ASCII.
fn in_name(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 128
}

/// Where the first of some bytes after a place ends, or the statement.
fn past_first(b: &[u8], i: usize, bytes: &[u8]) -> usize {
    b[i..].windows(bytes.len()).position(|w| w == bytes).map_or(b.len(), |n| i + n + bytes.len())
}

/// Where the string or the quoted name that begins at a byte ends: at its
/// closing quote, a doubled one (and one after a backslash, where those
/// escape) being the quote itself.
fn past_quote(b: &[u8], i: usize, escapes: bool) -> usize {
    let quote = b[i];
    let mut j = i + 1;
    while j < b.len() {
        if escapes && b[j] == b'\\' {
            j += 2;
        } else if b[j] != quote {
            j += 1;
        } else if b.get(j + 1) == Some(&quote) {
            j += 2;
        } else {
            return j + 1;
        }
    }
    b.len()
}

/// Where a `/* … */` ends; Postgres's hold others.
fn past_comment(b: &[u8], i: usize, nested: bool) -> usize {
    let mut depth = 0usize;
    let mut j = i;
    while j < b.len() {
        if b[j..].starts_with(b"/*") && (nested || depth == 0) {
            depth += 1;
            j += 2;
        } else if b[j..].starts_with(b"*/") {
            depth -= 1;
            j += 2;
            if depth == 0 {
                return j;
            }
        } else {
            j += 1;
        }
    }
    b.len()
}

/// The text between dollar tags that begins at a byte (`$$ … $$`,
/// `$fn$ … $fn$`), or the `$` alone where no tag does.
fn past_dollars(b: &[u8], i: usize) -> (Piece, usize) {
    let tag = b[i + 1..].iter().position(|c| !in_name(*c)).map_or(b.len(), |n| i + 1 + n);
    if b.get(tag) != Some(&b'$') || b[i + 1].is_ascii_digit() {
        return (Piece::Mark, i + 1);
    }
    (Piece::Text, past_first(b, tag + 1, &b[i..=tag]))
}

/// A table by the name its readers and its writers agree on: the name alone,
/// as a statement may write its schema before it or not, in small letters,
/// as a name out of quotes is the same one in any. Two tables read as one
/// wake a reader for nothing; one read as two had left a page as it was.
pub fn table_key(name: &str) -> String {
    // (SQLite reads a name in every quote one is written in: `"t"`, `` `t` ``,
    // `[t]` and `'t'`)
    let last = pieces(name, Dialect::Sqlite).filter(|(p, _)| matches!(p, Piece::Word | Piece::Quoted | Piece::Text)).last();
    last.map_or(name, |(_, n)| n).trim_matches(['`', '"', '\'', '[', ']']).to_lowercase()
}

/// The tables a SQL literal reads and writes: (reads, writes), each by its
/// `table_key`, as any of the databases reads it: whose SQL a literal is, the
/// compiler does not know, and one ends a string at `\'` where another goes
/// on, or takes `[owner's name]` for a name. (Read one way alone, such a
/// string had run on over the FROM behind it: the page of a derivation that
/// read no table kept its first answer. A table too many wakes a reader for
/// nothing.)
pub fn tables_of_sql(sql: &str) -> (Vec<String>, Vec<String>) {
    let (mut reads, mut writes) = tables_read_as(sql, Dialect::Any);
    // (a statement with none of these is one text to all of them)
    if sql.contains(['\\', '[', '$', '#']) || sql.contains("/*") {
        for dialect in [Dialect::Sqlite, Dialect::Postgres, Dialect::Clickhouse] {
            let (r, w) = tables_read_as(sql, dialect);
            reads.extend(r);
            writes.extend(w);
        }
    }
    for tables in [&mut reads, &mut writes] {
        tables.sort();
        tables.dedup();
    }
    (reads, writes)
}

/// The tables a statement of one database reads and writes. What follows
/// FROM, JOIN, INTO, UPDATE and their like is read — every dialect Crow
/// talks to agrees on those words.
fn tables_read_as(sql: &str, dialect: Dialect) -> (Vec<String>, Vec<String>) {
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    let toks: Vec<(Piece, &str)> = pieces(sql, dialect).filter(|(p, _)| *p != Piece::Space).collect();
    let word = |i: usize| match toks.get(i) {
        Some((Piece::Word, w)) => w.to_ascii_uppercase(),
        _ => String::new(),
    };
    let mark = |i: usize, m: &str| matches!(toks.get(i), Some((Piece::Mark, t)) if *t == m);
    // the table named at a place, past the words that may stand before its
    // name (`UPDATE OR IGNORE t`, `TRUNCATE TABLE IF EXISTS t`), and the
    // place after it; a subquery names none
    let named = |mut i: usize| -> Option<(String, usize)> {
        loop {
            match word(i).as_str() {
                "OR" => i += 2,
                "ONLY" | "TABLE" | "LATERAL" => i += 1,
                "IF" if word(i + 1) == "EXISTS" => i += 2,
                "SELECT" | "VALUES" | "WITH" | "SET" => return None,
                _ => break,
            }
        }
        let mut name = match toks.get(i)? {
            (Piece::Quoted, t) => *t,
            // (SQLite takes a table's name in a string's quotes)
            (Piece::Text, t) if t.starts_with('\'') => *t,
            (Piece::Word, t) if !t.starts_with(|c: char| c.is_ascii_digit()) => *t,
            _ => return None,
        };
        i += 1;
        while mark(i, ".") && matches!(toks.get(i + 1), Some((Piece::Word | Piece::Quoted | Piece::Text, _))) {
            name = toks[i + 1].1;
            i += 2;
        }
        Some((table_key(name), i))
    };
    let one = |i: usize| named(i).map(|(t, _)| t);
    // the tables a list names (`FROM a, b x, (c JOIN d ON …)`), up to the
    // clause after it
    let listed = |mut i: usize| -> Vec<String> {
        let mut out = Vec::new();
        // the brackets open, each whether it holds tables (a subquery's, a
        // function's and a condition's hold none of this list's)
        let mut open: Vec<bool> = Vec::new();
        let mut awaited = true;
        while i < toks.len() {
            let lists = !open.contains(&false);
            if mark(i, "(") {
                open.push(lists && awaited && !matches!(word(i + 1).as_str(), "SELECT" | "VALUES" | "WITH"));
            } else if mark(i, ")") {
                if open.pop().is_none() {
                    break;
                }
                awaited = false;
            } else if lists {
                if std::mem::take(&mut awaited) {
                    out.extend(one(i));
                }
                let ends = matches!(word(i).as_str(), "WHERE" | "GROUP" | "ORDER" | "LIMIT" | "HAVING" | "UNION" | "INTERSECT" | "EXCEPT" | "WINDOW" | "RETURNING" | "SELECT" | "SET");
                if open.is_empty() && (ends || mark(i, ";")) {
                    break;
                }
                awaited = mark(i, ",") || word(i) == "JOIN";
            }
            i += 1;
        }
        out
    };
    for i in 0..toks.len() {
        let before = if i > 0 { word(i - 1) } else { String::new() };
        match word(i).as_str() {
            // `DELETE FROM t` writes; any other FROM reads
            "FROM" if before == "DELETE" => writes.extend(one(i + 1)),
            "FROM" => reads.extend(listed(i + 1)),
            "JOIN" => reads.extend(one(i + 1)),
            // (`INSERT INTO`, `INSERT OR IGNORE INTO`, `REPLACE INTO`,
            // `MERGE INTO`; a SELECT's INTO makes the table it names)
            "INTO" => writes.extend(one(i + 1)),
            // (not `FOR UPDATE`, `DO UPDATE SET`, `THEN UPDATE SET`, `ON
            // UPDATE CASCADE`)
            "UPDATE" if !matches!(before.as_str(), "FOR" | "KEY" | "DO" | "ON" | "THEN") => writes.extend(one(i + 1)),
            "TRUNCATE" if i == 0 => writes.extend(listed(i + 1)),
            // ClickHouse changes rows so: `ALTER TABLE t DELETE WHERE …`
            "ALTER" if i == 0 && word(i + 1) == "TABLE" => {
                if let Some((t, after)) = named(i + 2)
                    && matches!(word(after).as_str(), "DELETE" | "UPDATE")
                {
                    writes.push(t);
                }
            }
            _ => {}
        }
    }
    (reads, writes)
}

/// What a write says about the rows it touches — for invalidating only the
/// derivations that read rows it may have changed (invalidation by key,
/// session-layer-design.md §3.5).
#[derive(Debug, Clone, PartialEq)]
pub struct WriteKeys {
    pub table: String,
    /// A value every row of the write has in a column: an INSERT's values
    /// (one per row), the equalities of an UPDATE's or DELETE's WHERE.
    pub known: Vec<(String, serde_json::Value)>,
    /// Columns an UPDATE sets, or an upsert may, as they are written there
    /// (a column out of quotes is the same one in any case): a row can move
    /// between any two values of these.
    pub changed: Vec<String>,
    /// Whether `known` is all the write touches. It is not for a WHERE with
    /// anything but equalities joined by AND, for no WHERE, for an INSERT of
    /// a SELECT: then every reader of the table is touched.
    pub exact: bool,
}

/// The keys of a write (`INSERT`, `UPDATE`, `DELETE`), with its `?`
/// parameters in order; `None` for anything else.
pub fn write_keys(sql: &str, params: &[serde_json::Value]) -> Option<WriteKeys> {
    let toks = tokens(sql);
    let upper: Vec<String> = toks.iter().map(|t| t.to_ascii_uppercase()).collect();
    let at = |i: usize| upper.get(i).map(|s| s.as_str()).unwrap_or("");
    let mut next_param = 0usize;
    let clean = |t: &str| t.trim_matches(|c: char| c == '`' || c == '"').to_string();
    match at(0) {
        "INSERT" | "REPLACE" => {
            let into = upper.iter().position(|t| t == "INTO")?;
            let table = table_key(toks.get(into + 1)?);
            let upsert = at(0) == "REPLACE" || at(1) == "OR" || upper.iter().any(|t| t == "CONFLICT" || t == "DUPLICATE");
            // the column list, then each row of VALUES
            let open = toks.iter().skip(into + 2).position(|t| t == "(")? + into + 2;
            let close = toks.iter().skip(open).position(|t| t == ")")? + open;
            let cols: Vec<String> = toks[open + 1..close].iter().filter(|t| *t != ",").map(|t| clean(t)).collect();
            let values = upper.iter().skip(close).position(|t| t == "VALUES").map(|p| p + close);
            let Some(values) = values else {
                // INSERT … SELECT: rows the write does not say
                return Some(WriteKeys { table, known: vec![], changed: cols, exact: false });
            };
            let mut known = Vec::new();
            let mut exact = true;
            let mut i = values + 1;
            while i < toks.len() && toks[i] == "(" {
                let end = toks.iter().skip(i).position(|t| t == ")")? + i;
                let row: Vec<&String> = toks[i + 1..end].iter().filter(|t| *t != ",").collect();
                if row.len() != cols.len() {
                    exact = false;
                }
                for (c, v) in cols.iter().zip(row) {
                    match value_at(v, params, &mut next_param) {
                        Some(v) => known.push((c.clone(), v)),
                        None => exact = false,
                    }
                }
                i = end + 1;
                if toks.get(i).map(|t| t.as_str()) == Some(",") {
                    i += 1;
                }
            }
            // an upsert may change a row that was there under another value
            let changed = if upsert { cols } else { vec![] };
            Some(WriteKeys { table, known, changed, exact })
        }
        "UPDATE" | "DELETE" => {
            let (table, from) = if at(0) == "UPDATE" { (table_key(toks.get(1)?), 2) } else { (table_key(toks.get(upper.iter().position(|t| t == "FROM")? + 1)?), 0) };
            let where_at = upper.iter().position(|t| t == "WHERE");
            // UPDATE's SET columns come first, and its ? before the WHERE's
            let mut changed = Vec::new();
            if at(0) == "UPDATE" {
                let set = upper.iter().skip(from).position(|t| t == "SET")? + from;
                let end = where_at.unwrap_or(toks.len());
                let mut j = set + 1;
                while j < end {
                    // (`SET (a, b) = (?, ?)`, first or after another, and
                    // `SET [a] = ?`: what it sets is not read)
                    if toks.get(j + 1).map(|t| t.as_str()) != Some("=") {
                        return Some(WriteKeys { table, known: vec![], changed: vec![], exact: false });
                    }
                    changed.push(clean(&toks[j]));
                    // the value's own parameters are counted, not kept
                    let mut k = j + 2;
                    let mut depth = 0;
                    while k < end && (depth > 0 || toks[k] != ",") {
                        match toks[k].as_str() {
                            "?" => next_param += 1,
                            "(" | "[" => depth += 1,
                            ")" | "]" => depth -= 1,
                            _ => {}
                        }
                        k += 1;
                    }
                    j = k + 1;
                }
            }
            let Some(w) = where_at else {
                return Some(WriteKeys { table, known: vec![], changed, exact: false });
            };
            // equalities joined by AND, and nothing else, say the rows
            let mut known = Vec::new();
            let mut exact = true;
            let mut j = w + 1;
            while j < toks.len() {
                let is_eq = toks.get(j + 1).map(|t| t.as_str()) == Some("=");
                let joined = matches!(upper.get(j + 3).map(|s| s.as_str()), None | Some("AND") | Some(";"));
                if is_eq && joined {
                    match value_at(&toks[j + 2], params, &mut next_param) {
                        Some(v) => known.push((clean(&toks[j]), v)),
                        None => exact = false,
                    }
                    j += 4;
                } else {
                    exact = false;
                    break;
                }
            }
            Some(WriteKeys { table, known, changed, exact })
        }
        _ => None,
    }
}

/// The rows a query reads, when a simple one says them: one table, and the
/// columns its WHERE fixes by equalities joined with AND, each with the
/// place of its `?` among the query's parameters. `None` for a join, a
/// subquery, or a WHERE with anything else: the query reads the table.
pub fn read_keys(sql: &str) -> Option<(String, Vec<(String, usize)>)> {
    let toks = tokens(sql);
    let upper: Vec<String> = toks.iter().map(|t| t.to_ascii_uppercase()).collect();
    if upper.first().map(|s| s.as_str()) != Some("SELECT") {
        return None;
    }
    if upper.iter().any(|t| matches!(t.as_str(), "JOIN" | "UNION" | "INTERSECT" | "EXCEPT" | "WITH")) || upper.iter().filter(|t| *t == "SELECT").count() > 1 {
        return None;
    }
    let from = upper.iter().position(|t| t == "FROM")?;
    let table = toks.get(from + 1).filter(|t| *t != "(").map(|t| table_key(t)).filter(|t| !t.is_empty())?;
    let where_at = upper.iter().position(|t| t == "WHERE")?;
    // a second table named after a comma is a join too
    if toks[from + 1..where_at].iter().any(|t| t == ",") {
        return None;
    }
    let placeholders_before = toks[..where_at].iter().filter(|t| *t == "?").count();
    let mut keys = Vec::new();
    let mut index = placeholders_before;
    let mut j = where_at + 1;
    let ends = |t: &str| matches!(t, "ORDER" | "GROUP" | "LIMIT" | "HAVING" | ";");
    while j < toks.len() && !ends(&upper[j]) {
        let is_eq = toks.get(j + 1).map(|t| t.as_str()) == Some("=");
        let joined = upper.get(j + 3).map_or(true, |t| t == "AND" || ends(t));
        if !(is_eq && joined) {
            return None;
        }
        let column = toks[j].trim_matches(|c: char| c == '`' || c == '"');
        // a column of the table, maybe named through its alias
        let column = column.rsplit('.').next().unwrap_or(column).to_string();
        if toks[j + 2] == "?" {
            keys.push((column, index));
            index += 1;
        }
        j += 3;
        if upper.get(j).map(|t| t.as_str()) == Some("AND") {
            j += 1;
        }
    }
    Some((table, keys))
}

/// The value a token stands for: a parameter by its place (`next` counts
/// the parameters met so far), or a literal.
fn value_at(tok: &str, params: &[serde_json::Value], next: &mut usize) -> Option<serde_json::Value> {
    if tok == "?" {
        let v = params.get(*next).cloned();
        *next += 1;
        return v;
    }
    if let Some(s) = tok.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return Some(serde_json::Value::String(s.replace("''", "'")));
    }
    if let Ok(n) = tok.parse::<i64>() {
        return Some(serde_json::json!(n));
    }
    if let Ok(x) = tok.parse::<f64>() {
        return Some(serde_json::json!(x));
    }
    None
}

/// SQL's words, strings, `?`, and its punctuation as tokens of their own; a
/// column named through its table (`t.id`) is one, and so is a number with
/// its sign.
fn tokens(sql: &str) -> Vec<String> {
    let ps: Vec<(Piece, &str)> = pieces(sql, Dialect::Any).collect();
    let name = |i: usize| matches!(ps.get(i), Some((Piece::Word | Piece::Quoted, _)));
    let mark = |i: usize, m: &str| matches!(ps.get(i), Some((Piece::Mark, t)) if *t == m);
    let number = |i: usize| matches!(ps.get(i), Some((Piece::Word, t)) if t.starts_with(|c: char| c.is_ascii_digit()));
    let mut out = Vec::new();
    let mut i = 0;
    while i < ps.len() {
        let from = i;
        i += 1;
        if ps[from].0 == Piece::Space {
            continue;
        }
        if mark(from, "-") && number(i) && !(from > 0 && name(from - 1)) {
            i += 1;
        }
        while name(i - 1) && mark(i, ".") && name(i + 1) {
            i += 2;
        }
        out.push(ps[from..i].iter().map(|(_, t)| *t).collect());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A statement's pieces are its text, and what a string, a quoted name
    /// or a comment holds is its own: a quote there opens nothing, a `?` is
    /// no parameter, as each database reads them
    #[test]
    fn a_statement_is_read_piece_by_piece() {
        let marks = |sql: &str, d: Dialect| {
            assert_eq!(pieces(sql, d).map(|(_, t)| t).collect::<String>(), sql);
            pieces(sql, d).filter(|(p, t)| *p == Piece::Mark && *t == "?").count()
        };
        for d in [Dialect::Sqlite, Dialect::Postgres, Dialect::Clickhouse, Dialect::Any] {
            assert_eq!(marks("SELECT ? -- it's the first?\n, ?", d), 2, "{:?}", d);
            assert_eq!(marks("SELECT /* it's? */ ?, \"it's?\", 'it''s?', '?' -- ?", d), 1, "{:?}", d);
            assert_eq!(marks("SELECT 'é?', é FROM t WHERE x=?", d), 1, "{:?}", d);
            assert_eq!(marks("SELECT 'not closed ?", d), 0, "{:?}", d);
        }
        assert_eq!(marks("SELECT 'it\\'s?', ?", Dialect::Clickhouse), 1);
        assert_eq!(marks("SELECT ? # one's?\n", Dialect::Clickhouse), 1);
        assert_eq!(marks("SELECT 'C:\\', ?", Dialect::Postgres), 1);
        assert_eq!(marks("SELECT E'it\\'s?', ?", Dialect::Postgres), 1);
        assert_eq!(marks("SELECT /* a /* it's? */ ? */ ?", Dialect::Postgres), 1);
        assert_eq!(marks("SELECT /* a /* it's? */ ?", Dialect::Sqlite), 1);
        assert_eq!(marks("SELECT $$it's?$$, $fn$ $$?$$ $fn$, ?, a$b$ + ?", Dialect::Postgres), 2);
        assert_eq!(marks("SELECT [it's?], `it's?`, $name, ?", Dialect::Sqlite), 1);
    }

    /// Every way a statement names the tables it writes and reads, each by
    /// the one name its readers and writers agree on (`INSERT OR REPLACE`,
    /// `REPLACE INTO`, another case, a schema before the name and the second
    /// table of a list had each left a page as it was)
    #[test]
    fn the_tables_a_statement_reads_and_writes() {
        let w = |sql: &str| {
            let (r, w) = tables_of_sql(sql);
            (r.join(" "), w.join(" "))
        };
        let says = |r: &str, t: &str| (r.to_string(), t.to_string());
        for sql in [
            "INSERT INTO trades (a) VALUES (?)",
            "INSERT OR REPLACE INTO trades (a) VALUES (?)",
            "insert or ignore into Trades (a) values (?)",
            "REPLACE INTO trades (a) VALUES (?)",
            "INSERT INTO main.trades (a) VALUES (?)",
            "INSERT INTO \"public\".\"trades\"(a) VALUES (?)",
            "INSERT INTO trades (a) VALUES (?) ON CONFLICT (a) DO UPDATE SET b = ?",
            "-- from the desk, into the book\nUPDATE trades SET a = 'taken from orders'",
            "UPDATE OR REPLACE trades SET a = 1",
            "UPDATE ONLY trades SET a = 1",
            "DELETE FROM ONLY trades",
            "TRUNCATE TABLE trades",
            "TRUNCATE TABLE IF EXISTS trades",
            "ALTER TABLE trades DELETE WHERE a = 1",
            "MERGE INTO trades USING (VALUES (1)) v(x) ON x = a WHEN MATCHED THEN UPDATE SET a = 2",
        ] {
            assert_eq!(w(sql), says("", "trades"), "{}", sql);
        }
        assert_eq!(w("WITH gone AS (DELETE FROM trades RETURNING a) SELECT a FROM gone"), says("gone", "trades"));
        assert_eq!(w("TRUNCATE trades, orders"), says("", "orders trades"));
        assert_eq!(w("ALTER TABLE trades ADD COLUMN b TEXT"), says("", ""));
        assert_eq!(w("SELECT a FROM trades t, public.orders AS o, notes WHERE t.a = o.a"), says("notes orders trades", ""));
        assert_eq!(w("SELECT a FROM trades, (SELECT b FROM notes, marks) x, orders ORDER BY a, b"), says("marks notes orders trades", ""));
        assert_eq!(w("SELECT a FROM trades t JOIN orders o ON o.a = t.a, notes FOR UPDATE SKIP LOCKED"), says("notes orders trades", ""));
        assert_eq!(w("SELECT a FROM (trades t JOIN orders o ON (o.a = t.a)), notes"), says("notes orders trades", ""));
        assert_eq!(w("SELECT a FROM ((trades), marks JOIN (orders, notes) ON true) WHERE a IN (1, b)"), says("marks notes orders trades", ""));
        assert_eq!(w("SELECT a FROM generate_series(1, n) g, trades"), says("generate_series trades", ""));
        assert_eq!(w("SELECT a FROM trades WHERE a = 'x from y' UNION SELECT a, b FROM orders"), says("orders trades", ""));
        // (as whichever database the statement is for reads it: a string that
        // ends at `\'` in one and goes on in another, a name in brackets or in
        // a string's quotes)
        assert_eq!(w(r"SELECT replaceAll(a, '\'', '') AS a FROM trades"), says("trades", ""));
        assert_eq!(w(r"SELECT replace(a, E'\'', '') AS a FROM trades JOIN orders ON true"), says("orders trades", ""));
        assert_eq!(w(r"UPDATE trades SET a = '\' WHERE b = 'x'"), says("", "trades"));
        assert_eq!(w("SELECT [owner's name] AS a FROM trades"), says("trades", ""));
        assert_eq!(w("SELECT a # it's\n FROM trades"), says("trades", ""));
        for name in ["[Trades]", "'trades'", "`trades`", "main.'trades'", "[main].[trades]"] {
            assert_eq!(w(&format!("SELECT a FROM {}", name)), says("trades", ""), "{}", name);
            assert_eq!(w(&format!("INSERT INTO {} (a) VALUES (?)", name)), says("", "trades"), "{}", name);
        }
        assert_eq!(w("SELECT a FROM [my trades]"), w("SELECT a FROM \"my trades\""));
        assert_eq!(table_key("\"Public\".\"Trades\""), "trades");
        assert_eq!(table_key("trades"), "trades");
        assert_eq!(table_key("[My Trades]"), "my trades");
    }

    /// The parameters of a value's calls are counted, so the WHERE's are its
    /// own, and `>=` is no equality, written with spaces or without
    #[test]
    fn a_writes_keys_count_every_parameter() {
        let k = write_keys("UPDATE cards SET note = coalesce(?, ?), stars = -1 WHERE board = ?", &[json!("a"), json!("b"), json!(2)]).unwrap();
        assert_eq!((k.known, k.changed, k.exact), (vec![("board".to_string(), json!(2))], vec!["note".to_string(), "stars".to_string()], true));
        assert!(!write_keys("UPDATE cards SET (board, pos) = (?, ?) WHERE board = ?", &[json!(1), json!(2), json!(3)]).unwrap().exact);
        assert!(!write_keys("UPDATE cards SET pos = ?, (board, note) = (?, ?) WHERE board = ?", &[json!(1), json!(2), json!("a"), json!(3)]).unwrap().exact);
        assert!(!write_keys("UPDATE cards SET [board] = 3 WHERE board = 2", &[]).unwrap().exact);
        let k = write_keys("UPDATE cards SET tags = ['a', 'b'], stars = ? WHERE board = ?", &[json!(4), json!(2)]).unwrap();
        assert_eq!((k.known, k.changed, k.exact), (vec![("board".to_string(), json!(2))], vec!["tags".to_string(), "stars".to_string()], true));
        assert!(!write_keys("DELETE FROM trades WHERE qty>=?", &[json!(5)]).unwrap().exact);
        assert_eq!(read_keys("SELECT * FROM trades WHERE qty>=?"), None);
        let k = write_keys("INSERT INTO Main.Trades (a, b) VALUES (-1, 'it''s') -- the first", &[]).unwrap();
        assert_eq!((k.table.as_str(), k.known, k.exact), ("trades", vec![("a".to_string(), json!(-1)), ("b".to_string(), json!("it's"))], true));
    }

    #[test]
    fn a_writes_keys() {
        let k = write_keys("INSERT INTO trades (session_id, symbol, qty) VALUES (?, ?, 10)", &[json!(7), json!("IMRN")]).unwrap();
        assert_eq!(k.table, "trades");
        assert_eq!(k.known, vec![("session_id".into(), json!(7)), ("symbol".into(), json!("IMRN")), ("qty".into(), json!(10))]);
        assert!(k.exact && k.changed.is_empty());

        let k = write_keys("DELETE FROM trades WHERE session_id = ?", &[json!(7)]).unwrap();
        assert_eq!(k.known, vec![("session_id".into(), json!(7))]);
        assert!(k.exact);

        let k = write_keys("UPDATE cards SET stars = ?, title = 'x' WHERE board = ? AND id = ?", &[json!(4), json!(2), json!(9)]).unwrap();
        assert_eq!(k.table, "cards");
        assert_eq!(k.known, vec![("board".into(), json!(2)), ("id".into(), json!(9))]);
        assert_eq!(k.changed, vec!["stars".to_string(), "title".to_string()]);
        assert!(k.exact);

        // what the write does not say: every reader of the table
        assert!(!write_keys("DELETE FROM trades", &[]).unwrap().exact);
        assert!(!write_keys("DELETE FROM trades WHERE qty > ?", &[json!(1)]).unwrap().exact);
        assert!(!write_keys("UPDATE t SET a = 1 WHERE b = ? OR c = ?", &[json!(1), json!(2)]).unwrap().exact);
        assert!(!write_keys("INSERT INTO t (a) SELECT a FROM u", &[]).unwrap().exact);
        let up = write_keys("INSERT OR REPLACE INTO t (id, owner) VALUES (?, ?)", &[json!(1), json!("b")]).unwrap();
        assert_eq!(up.changed, vec!["id".to_string(), "owner".to_string()]);
        assert!(write_keys("SELECT * FROM t", &[]).is_none());
    }

    #[test]
    fn a_reads_keys() {
        assert_eq!(read_keys("SELECT id, title FROM cards WHERE board = ? ORDER BY id"), Some(("cards".to_string(), vec![("board".to_string(), 0)])));
        assert_eq!(
            read_keys("SELECT count(*) AS n FROM trades t WHERE t.session_id = ? AND status = 'open' AND day = ?"),
            Some(("trades".to_string(), vec![("session_id".to_string(), 0), ("day".to_string(), 1)]))
        );
        // a placeholder before the WHERE takes its place
        assert_eq!(read_keys("SELECT ? AS a FROM t WHERE k = ?"), Some(("t".to_string(), vec![("k".to_string(), 1)])));
        // what reads more than a keyed slice of one table
        assert_eq!(read_keys("SELECT * FROM t"), None);
        assert_eq!(read_keys("SELECT * FROM a JOIN b ON a.id = b.id WHERE a.k = ?"), None);
        assert_eq!(read_keys("SELECT * FROM a, b WHERE a.k = ?"), None);
        assert_eq!(read_keys("SELECT * FROM t WHERE k > ?"), None);
        assert_eq!(read_keys("SELECT * FROM (SELECT * FROM t) WHERE k = ?"), None);
    }
}
