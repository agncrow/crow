//! Forward-only SQL migrations.
//!
//! Reads `.sql` files from a directory, sorts by filename, executes new ones.
//! Tracks applied migrations in a `_crow_migrations` table.

use crate::CrowDb;
use crow_runtime::sql::{pieces, Dialect, Piece};

/// The table a database keeps the names of its migrations in.
fn record_table(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Clickhouse => "CREATE TABLE IF NOT EXISTS _crow_migrations (name String, applied_at DateTime DEFAULT now()) ENGINE = MergeTree ORDER BY name",
        _ => "CREATE TABLE IF NOT EXISTS _crow_migrations (name TEXT PRIMARY KEY, applied_at TEXT DEFAULT CURRENT_TIMESTAMP)",
    }
}

const APPLIED: &str = "SELECT name FROM _crow_migrations WHERE name = ?";
const RECORD: &str = "INSERT INTO _crow_migrations (name) VALUES (?)";

/// Run migrations from a directory. Returns count of newly applied migrations.
///
/// A file's statements and its record are one transaction, under the
/// database's schema lock: a file that fails half way leaves nothing of
/// itself, a run that ends between the two does not apply the file again,
/// and of two processes that start at once one applies it. A file with a
/// statement no transaction can hold, and ClickHouse, which has none, is run
/// as it is and then recorded.
pub fn run_migrations(db: &dyn CrowDb, dir: &str) -> Result<i64, String> {
    let dialect = Dialect::of(db.backend_name());
    db.exec(record_table(dialect), &[])?;

    // Read and sort migration files
    let mut entries: Vec<String> = Vec::new();
    let read_dir = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read migrations directory '{}': {}", dir, e))?;

    for entry in read_dir {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("sql") {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                entries.push(name.to_string());
            }
        }
    }
    entries.sort();

    let mut count = 0i64;
    for name in &entries {
        let record = [serde_json::json!(name)];
        if db.query(APPLIED, &record)?.nrows() > 0 {
            continue;
        }

        let path = std::path::Path::new(dir).join(name);
        let sql = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read migration '{}': {}", name, e))?;

        let refused = |e: String| format!("migration '{}': {}", name, e);
        let alone = stands_alone(dialect, &sql);
        // (ClickHouse's HTTP interface takes one statement at a time, and
        // Postgres makes one transaction of those it is sent together)
        if dialect == Dialect::Clickhouse || (dialect == Dialect::Postgres && alone && !begins_its_own(dialect, &sql)) {
            for statement in statements(dialect, &sql) {
                db.exec(statement, &[]).map_err(refused)?;
            }
            db.exec(RECORD, &record)?;
        } else if alone {
            db.script(&sql).map_err(refused)?;
            db.exec(RECORD, &record)?;
        } else {
            let applied_here = std::cell::Cell::new(false);
            db.schema_lock(&|tx| {
                // (another process may have applied it as this one waited)
                if tx.query(APPLIED, &record)?.nrows() > 0 {
                    return Ok(());
                }
                tx.script(&sql)?;
                tx.exec(RECORD, &record)?;
                applied_here.set(true);
                Ok(())
            })
            .map_err(refused)?;
            if !applied_here.get() {
                continue;
            }
        }
        count += 1;
    }

    Ok(count)
}

/// A file's statements, as the semicolons between them part them: one in a
/// string, a quoted name, a comment or a `$$ … $$` parts nothing. What says
/// nothing (a comment after the last) is none.
pub fn statements(dialect: Dialect, sql: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut from, mut at, mut says) = (0, 0, false);
    for (piece, text) in pieces(sql, dialect) {
        let ends = (piece, text) == (Piece::Mark, ";");
        if ends && std::mem::take(&mut says) {
            out.push(sql[from..at].trim());
        }
        at += text.len();
        if ends {
            from = at;
        } else if piece != Piece::Space {
            says = true;
        }
    }
    if says {
        out.push(sql[from..].trim());
    }
    out
}

/// The words of a statement that are no name in quotes, in capitals.
fn words(dialect: Dialect, statement: &str) -> Vec<String> {
    pieces(statement, dialect).filter(|(p, _)| *p == Piece::Word).map(|(_, w)| w.to_ascii_uppercase()).collect()
}

/// Whether a file holds a statement that runs in no transaction, or one
/// that is a transaction's own.
fn stands_alone(dialect: Dialect, sql: &str) -> bool {
    begins_its_own(dialect, sql)
        || statements(dialect, sql).into_iter().any(|statement| {
            let words = words(dialect, statement);
            let word = |i: usize| words.get(i).map_or("", |w| w.as_str());
            matches!(word(0), "VACUUM" | "PRAGMA" | "ATTACH" | "DETACH")
                || (matches!(word(0), "CREATE" | "ALTER" | "DROP" | "REINDEX") && matches!(word(1), "DATABASE" | "TABLESPACE" | "SYSTEM" | "SUBSCRIPTION"))
                // (a value added to an enum is of no use before its commit)
                || (word(0) == "ALTER" && word(1) == "TYPE" && words.windows(2).any(|w| w == ["ADD", "VALUE"]))
                || words.iter().any(|w| w == "CONCURRENTLY")
        })
}

/// Whether a file begins and ends transactions of its own.
fn begins_its_own(dialect: Dialect, sql: &str) -> bool {
    statements(dialect, sql).into_iter().any(|s| matches!(words(dialect, s).first().map(String::as_str), Some("BEGIN" | "START" | "COMMIT" | "ROLLBACK")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
    #[test]
    fn test_migrations() {
        use crate::sqlite::CrowSqliteDb;

        // Create temp dir with migration files
        let dir = std::env::temp_dir().join("crow_test_migrations");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(
            dir.join("001_create_users.sql"),
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)",
        ).unwrap();
        std::fs::write(
            dir.join("002_add_email.sql"),
            "ALTER TABLE users ADD COLUMN email TEXT",
        ).unwrap();

        let db = CrowSqliteDb::memory().unwrap();
        let count = run_migrations(&db, dir.to_str().unwrap()).unwrap();
        assert_eq!(count, 2);

        // Run again — should skip already applied
        let count2 = run_migrations(&db, dir.to_str().unwrap()).unwrap();
        assert_eq!(count2, 0);

        // Verify table exists with columns
        db.exec("INSERT INTO users (name, email) VALUES ('alice', 'alice@example.com')", &[]).unwrap();
        let frame = db.query("SELECT * FROM users", &[]).unwrap();
        assert_eq!(frame.nrows(), 1);

        // Cleanup
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder of migrations for one test, each file as given.
    #[cfg(feature = "sqlite")]
    fn folder(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crow_migrations_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, sql) in files {
            std::fs::write(dir.join(file), sql).unwrap();
        }
        dir
    }

    /// A file of several statements is one migration (SQLite had refused a
    /// second), and one that fails half way leaves nothing behind, so that it
    /// is applied again once mended
    #[cfg(feature = "sqlite")]
    #[test]
    fn a_file_is_applied_whole_or_not_at_all() {
        let dir = folder("whole", &[
            ("001_t.sql", "CREATE TABLE t (a TEXT); -- it's one; two\nINSERT INTO t VALUES ('x;y');\nCREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE t SET a = a || ';'; DELETE FROM t WHERE a = ''; END;\n-- the end\n"),
            ("002_u.sql", "CREATE TABLE u (a TEXT);\nINSERT INTO missing VALUES (1);\n"),
        ]);
        let db = crate::sqlite::CrowSqliteDb::memory().unwrap();
        let said = run_migrations(&db, dir.to_str().unwrap()).unwrap_err();
        assert!(said.starts_with("migration '002_u.sql': ") && said.contains("no such table: missing"), "{}", said);
        assert_eq!(db.query("SELECT a FROM t WHERE a = 'x;y'", &[]).unwrap().nrows(), 1);
        assert_eq!(db.query("SELECT name FROM sqlite_master WHERE name = 'u'", &[]).unwrap().nrows(), 0);
        std::fs::write(dir.join("002_u.sql"), "CREATE TABLE u (a TEXT);\nINSERT INTO u VALUES (1);\n").unwrap();
        assert_eq!(run_migrations(&db, dir.to_str().unwrap()), Ok(1));
        assert_eq!(db.query("SELECT a FROM u", &[]).unwrap().nrows(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Of several programs that start at once, one applies each file
    #[cfg(feature = "sqlite")]
    #[test]
    fn a_file_is_applied_once_by_all_who_start_together() {
        let dir = folder("once", &[("001_n.sql", "CREATE TABLE IF NOT EXISTS n (a INTEGER);"), ("002_one.sql", "INSERT INTO n VALUES (1);"), ("003_two.sql", "INSERT INTO n VALUES (2);")]);
        let url = format!("sqlite://{}", dir.join("n.db").display());
        let ready = std::sync::Barrier::new(6);
        let applied: Vec<Result<i64, String>> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..6)
                .map(|_| {
                    s.spawn(|| {
                        let db = crate::sqlite::CrowSqliteDb::open(dir.join("n.db").to_str().unwrap()).unwrap();
                        ready.wait();
                        run_migrations(&db, dir.to_str().unwrap())
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        assert_eq!(applied.iter().map(|r| r.clone().unwrap()).sum::<i64>(), 3, "{:?}", applied);
        assert_eq!(crate::connect(&url, None).unwrap().query("SELECT a FROM n", &[]).unwrap().nrows(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_files_statements() {
        use Dialect::{Clickhouse, Postgres, Sqlite};
        assert_eq!(statements(Sqlite, "a; -- b; c\n; 'd;''e' \"f;\" [g;];;/* h; */"), vec!["a", "'d;''e' \"f;\" [g;]"]);
        assert_eq!(statements(Postgres, "DO $x$ BEGIN a; $$;$$ END $x$; SELECT E'\\';' "), vec!["DO $x$ BEGIN a; $$;$$ END $x$", "SELECT E'\\';'"]);
        assert_eq!(statements(Clickhouse, "SELECT 'a\\';b'; # c;\nSELECT `d;`"), vec!["SELECT 'a\\';b'", "# c;\nSELECT `d;`"]);
        assert_eq!(statements(Sqlite, " ; -- nothing\n"), Vec::<&str>::new());
        for (alone, sql) in [
            (true, "VACUUM"),
            (true, "CREATE TABLE t (a INT);\n-- not in a transaction\nPRAGMA journal_mode = WAL"),
            (true, "CREATE UNIQUE INDEX CONCURRENTLY i ON t (a)"),
            (true, "CREATE DATABASE d"),
            (true, "ALTER TYPE side ADD VALUE IF NOT EXISTS 'short'; INSERT INTO t VALUES ('short')"),
            (true, "BEGIN; CREATE TABLE t (a INT); COMMIT"),
            (false, "CREATE TABLE t (begin INT, vacuum TEXT DEFAULT 'VACUUM; CONCURRENTLY')"),
            (false, "CREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE t SET a = 1; END"),
        ] {
            assert_eq!(stands_alone(Sqlite, sql), alone, "{}", sql);
        }
    }
}

