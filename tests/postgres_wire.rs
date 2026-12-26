//! The Postgres driver written in Crow (docs/db-in-crow-design.md), in
//! both modes, against a scratch cluster of the test's own: a query's rows
//! typed as the server names them, parameters typed by their kinds, a
//! command's count, a frame copied in, `describe`, the server's refusal in
//! its own words, `transact` committing and rolling back, and a declared
//! column added as the connection opens (the advisory lock); SCRAM-SHA-256
//! and md5 beside trust, a password written by its bytes in the url; a
//! statement that takes longer than half a minute; and what a transaction
//! says whose statement was refused. A machine without Postgres's binaries
//! skips it.

use std::process::Command;

mod common;
use common::Scratch;

const PROGRAM: &str = "use db, frame

port = args[][0]
user = args[][1]
password = args[][2]
conn = connect['postgres://`user`:`password`@127.0.0.1:`port`/postgres']
rows = query[conn, 'SELECT n AS id, n::float8 / 4 AS x, n::text AS s, (n = 2) AS even, now() > now() - interval \\'1 day\\' AS fresh FROM generate_series(1, 3) AS n']
log[rows]
log[int[rows.id[2]] * 2]
typed = query[conn, 'SELECT ?::int8 + 1 AS n, ?::text AS t, ? AS f, ? AS b, NULL::int8 AS gone', [41, 'hi', 2.5, true]]
log[typed]
made = query[conn, 'CREATE TABLE IF NOT EXISTS wire (k TEXT, v INT, w FLOAT8)']
log[len[made]]
log[len[query[conn, 'DELETE FROM wire RETURNING k']]]
log[len[query[conn, 'INSERT INTO wire (k, v) VALUES (?, ?), (?, ?) RETURNING k', ['a', 1, 'b', 2]]]]
log[len[query[conn, 'UPDATE wire SET v = v + 1 RETURNING k']]]
f = frame.new[k = ['c', 'd,e'], v = [3, 4], w = [0.5, 1.5]]
log[insert[conn, 'wire', f]]
back = query[conn, 'SELECT k, v, w FROM wire ORDER BY k']
log[back]
log[describe[conn, 'SELECT k, v, w, now() AS t FROM wire WHERE v = ?']]
bad = query[conn, 'SELECT nope FROM wire']
log[bad.ok]
log[bad.reason]
fn double[tx]
    query[tx, 'UPDATE wire SET v = v * 2']
transact[conn, double]
fn fails[tx]
    query[tx, 'UPDATE wire SET v = 100']
    return error['no', 'db']
r = transact[conn, fails]
log[r.ok]
log[query[conn, 'SELECT sum(v) AS total FROM wire']]
";

/// What had gone wrong a statement at a time, each line what it says now.
const STATEMENTS: &str = r#"use db, frame

port = args[][0]
conn = connect['postgres://crow@127.0.0.1:`port`/postgres']
query[conn, 'CREATE TABLE cells (id INT PRIMARY KEY, n INT)']
query[conn, 'CREATE TABLE odd ("Net Pay" INT, "order" TEXT)']

--- a ? is a parameter where one stands, and in no name, text or comment
asked = query[conn, 'SELECT ? + 1 AS a, 5 AS "what?", $$is it? it\'s$$ AS c -- isn\'t it?\nWHERE ? = \'a?\' /* one /* two? */ */', [1, 'a?']]
log[asked.ok, asked.reason, len[asked]]

--- a frame's columns are names, whatever is in them
pay = query[conn, 'SELECT 100 AS "Net Pay", \'x\' AS "order"']
log[insert[conn, 'odd', pay]]
sly = query[conn, 'SELECT 1 AS "id) FROM PROGRAM \'touch sly\' --"']
said = insert[conn, 'cells', sly]
log[said.ok, said.reason]

--- a missing cell is NULL, in a transaction as out of one; a refused
--- insert leaves no row, and its transaction goes on
fn filled[tx]
    rows = query[tx, 'SELECT 1 AS id, 7 AS n UNION ALL SELECT 2, NULL ORDER BY 1']
    put = insert[tx, 'cells', rows]
    twice = query[tx, 'SELECT 3 AS id, 1 AS n UNION ALL SELECT 3, 2']
    no = insert[tx, 'cells', twice]
    query[tx, 'INSERT INTO cells VALUES (9, 9)']
    return '`put` `no.ok`'
log[transact[conn, filled]]
log[query[conn, 'SELECT count(*) AS n, count(n) AS held FROM cells']]

--- a transaction the server ended by rolling it back is no success
fn swallowed[tx]
    query[tx, 'INSERT INTO cells VALUES (20, 20)']
    refused = query[tx, 'INSERT INTO cells VALUES (20, 21)']
    return refused.ok
kept = transact[conn, swallowed]
log[kept.ok, kept.reason]
log[len[query[conn, 'SELECT id FROM cells WHERE id = 20']]]

--- a statement prepared before its table changed
fn columns_now[conn]
    return len[query[conn, 'SELECT * FROM odd WHERE "Net Pay" > ?', [1]].columns]
log[columns_now[conn]]
query[conn, 'ALTER TABLE odd ADD COLUMN more INT']
log[columns_now[conn]]
"#;

const SAID: &str = "true  1
1
false postgres insert error: column \"id) FROM PROGRAM 'touch sly' --\" of relation \"cells\" does not exist
2 false
n  held
int   int
-  ----
3     2

[1 rows x 2 cols]
false transaction rolled back: the database refused the commit: postgres commit: a statement in the transaction had failed, and the server rolled back all of it
0
2
3
";

/// Longer than the half minute a statement had been given: it had failed,
/// after it was sent a second time.
const SLOW: &str = "use db

port = args[][0]
conn = connect['postgres://crow@127.0.0.1:`port`/postgres']
r = query[conn, 'INSERT INTO slow SELECT 1 FROM pg_sleep(31)']
log[r.ok, r.reason]
log[query[conn, 'SELECT n FROM slow'].n]
";

#[test]
fn the_postgres_driver_written_in_crow_speaks_to_a_cluster_in_both_modes() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/crow_postgres_wire");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let Some(db) = Scratch::new(dir.join("cluster")) else { return };
    // roles authenticated by SCRAM-SHA-256 and by md5, ahead of trust for everyone else
    let hba = db.dir.join("pg_hba.conf");
    let was = std::fs::read_to_string(&hba).unwrap();
    std::fs::write(&hba, format!("host all scram 127.0.0.1/32 scram-sha-256\nhost all md5u 127.0.0.1/32 md5\n{}", was)).unwrap();
    db.stop();
    db.start();
    assert!(db.psql("SET password_encryption = 'scram-sha-256'; CREATE ROLE scram WITH LOGIN PASSWORD 'p@ss/w:rd'; SET password_encryption = 'md5'; CREATE ROLE md5u WITH LOGIN PASSWORD 'pw'; GRANT ALL ON SCHEMA public TO scram, md5u"), "the roles");
    std::fs::write(dir.join("main.co"), PROGRAM).unwrap();
    std::fs::write(dir.join("statements.co"), STATEMENTS).unwrap();
    std::fs::write(dir.join("slow.co"), SLOW).unwrap();
    assert!(db.psql("CREATE TABLE slow (n INT)"), "the table of the slow statement");
    let slow = Command::new(env!("CARGO_BIN_EXE_crow")).args(["run", "-i", "slow.co"]).arg(db.port.to_string()).current_dir(&dir).stdout(std::process::Stdio::piped()).spawn().unwrap();
    for (user, password) in [("crow", "pw"), ("scram", "p%40ss%2Fw%3Ard"), ("md5u", "pw")] {
        // the table as an older program left it: the program's declaration
        // adds `w` as the connection opens (crow runs from source under
        // `reconcile`), through the advisory lock, as the user who owns it
        let mut said: Vec<String> = Vec::new();
        for mode in [&["run", "-i"][..], &["run"][..]] {
            assert!(db.psql(&format!("DROP TABLE IF EXISTS wire; SET ROLE {}; CREATE TABLE wire (k TEXT, v INT)", user)), "the table for {}", user);
            let out = Command::new(env!("CARGO_BIN_EXE_crow")).args(mode).arg("main.co").arg(db.port.to_string()).arg(user).arg(password).current_dir(&dir).env("CROW_BUILD_PROFILE", "dev").output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            assert!(out.status.success(), "{} {:?} failed: {}\n{}", user, mode, stdout, stderr);
            assert!(stdout.contains("[3 rows x 5 cols]\n6\n"), "the rows, typed\n{} {:?}: {}", user, mode, stdout);
            assert!(stdout.contains("42  hi  2.5  true"), "typed parameters\n{} {:?}: {}", user, mode, stdout);
            assert!(stdout.contains("[1 rows x 5 cols]\n0\n0\n2\n2\n2\n"), "a CREATE answers no rows; the rows a DELETE, an INSERT and an UPDATE read back; a COPY's count\n{} {:?}: {}", user, mode, stdout);
            assert!(stdout.contains("d,e"), "a copied cell with a comma\n{} {:?}: {}", user, mode, stdout);
            assert!(stdout.contains("[4 rows x 3 cols]\n"), "the rows copied in beside the rows inserted\n{} {:?}: {}", user, mode, stdout);
            assert!(stdout.contains("datetime"), "describe types the server's columns\n{} {:?}: {}", user, mode, stdout);
            // (and marks those that can hold NULL, as the compiler reads them:
            // `k` and `w` are declared without NOT NULL — it had marked none)
            let described = |name: &str, kind: &str| stdout.lines().any(|l| l.trim_start().starts_with(&format!("{} ", name)) && l.trim_end().ends_with(kind));
            assert!(described("k", "str?") && described("w", "float?"), "describe marks the columns that can hold NULL\n{} {:?}: {}", user, mode, stdout);
            assert!(stdout.contains("\nfalse\npostgres query error: column \"nope\" does not exist\n"), "the server's words\n{} {:?}: {}", user, mode, stdout);
            // a: 2, b: 3, c: 3, d,e: 4, doubled by the transaction that committed; the one that failed rolled back
            assert!(stdout.contains("\nfalse\ntotal\n"), "the failed transaction's value\n{} {:?}: {}", user, mode, stdout);
            assert!(stdout.ends_with("   24\n\n[1 rows x 1 cols]\n"), "transactions\n{} {:?}: {}", user, mode, stdout);
            said.push(stdout);
        }
        assert_eq!(said[0], said[1], "the modes agree for {}", user);
    }
    for mode in [&["run", "-i"][..], &["run"][..]] {
        assert!(db.psql("DROP TABLE IF EXISTS cells, odd"), "the tables");
        let out = Command::new(env!("CARGO_BIN_EXE_crow")).args(mode).arg("statements.co").arg(db.port.to_string()).current_dir(&dir).env("CROW_BUILD_PROFILE", "dev").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), SAID, "{:?}: {}", mode, String::from_utf8_lossy(&out.stderr));
    }
    // a migration's file is one transaction, or, where no transaction holds
    // one of its statements, those statements one by one
    let files = dir.join("migrations");
    std::fs::create_dir_all(&files).unwrap();
    for (name, sql) in [
        ("001_one.sql", "CREATE TABLE one (a INT); -- it's one; not two\nINSERT INTO one VALUES (1);"),
        ("002_by_one.sql", "CREATE TABLE two (a INT);\nINSERT INTO two VALUES (1);\nCREATE INDEX CONCURRENTLY two_a ON two (a);"),
        ("003_its_own.sql", "BEGIN; CREATE TABLE three (a INT); INSERT INTO three VALUES (1); COMMIT;"),
        ("004_half.sql", "INSERT INTO one VALUES (2); INSERT INTO missing VALUES (1);"),
    ] {
        std::fs::write(files.join(name), sql).unwrap();
    }
    let url = format!("postgres://crow@127.0.0.1:{}/postgres", db.port);
    let apply = || {
        let out = Command::new(env!("CARGO_BIN_EXE_crow")).args(["db", "apply", "migrations", &url]).current_dir(&dir).output().unwrap();
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    };
    let said = apply();
    assert!(said.contains("migration '004_half.sql'") && said.contains("relation \"missing\" does not exist"), "{}", said);
    std::fs::write(files.join("004_half.sql"), "INSERT INTO one SELECT count(*) FROM one, two, three;").unwrap();
    let said = apply();
    assert!(said.contains("applied 1 migration from"), "the three before it are recorded: {}", said);
    assert!(db.psql("DO $$ BEGIN IF (SELECT array_agg(a ORDER BY a) FROM one) <> ARRAY[1, 1] OR (SELECT count(*) FROM pg_indexes WHERE indexname = 'two_a') <> 1 THEN RAISE 'not as written'; END IF; END $$"), "what the files wrote");
    assert_eq!(String::from_utf8_lossy(&slow.wait_with_output().unwrap().stdout), "true \n[1]\n", "one row, by one statement, however long it took");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
