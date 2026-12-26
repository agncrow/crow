/// Rendering for db_check hazards: plain-language messages with a two-actor
/// timeline for concurrency hazards and a ranked fix menu. The exact wording
/// is golden-tested below — detectors must satisfy these messages, not the
/// other way around.

use super::fix::Migrations;
use super::sql_facts::{sql_name, Term};
use super::{FixKind, FixOption, Hazard, HazardKind};

/// What a printed fix says of the `crow fix` that applies it, exactly as
/// that command will act: the `--db` it is run with (the url the check was
/// handed; one the crowfile names `crow fix` reads itself, and without
/// either it found no hazard to fix), and the file its migration is
/// written as.
pub struct Fixing {
    pub db_flag: Option<String>,
    pub migrations: Migrations,
}

/// Render the full report section. Concurrency hazards first, then
/// verification findings. Returns None when there is nothing to say.
pub fn render_all(hazards: &[Hazard], source: &str, fixing: &Fixing) -> Option<String> {
    if hazards.is_empty() {
        return None;
    }
    let ordered = ordered(hazards);
    let mut out = String::new();
    for (i, h) in ordered.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&render_hazard(h, i + 1, source, fixing));
    }
    Some(out)
}

/// Display order: concurrency hazards first, then verification findings, by
/// line. `crow fix --hazard n` resolves n against this same ordering.
pub fn ordered(hazards: &[Hazard]) -> Vec<&Hazard> {
    let mut ordered: Vec<&Hazard> = hazards.iter().collect();
    ordered.sort_by_key(|h| (!h.kind.is_concurrency(), h.span.0));
    ordered
}

/// Render one hazard, numbered `n` (1-indexed, used by `crow fix --hazard n`).
pub fn render_hazard(h: &Hazard, n: usize, source: &str, fixing: &Fixing) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "{}:{} — {}\n",
        h.file,
        span_text(h.span),
        headline(&h.kind)
    ));
    s.push('\n');
    excerpt(&mut s, source, h.span);
    body(&mut s, h);
    let fixes = fix_options(&h.kind, &fixing.migrations);
    if !fixes.is_empty() {
        s.push('\n');
        s.push_str("  fixes, safest first:\n");
        for (i, f) in fixes.iter().enumerate() {
            s.push_str(&format!("  [{}] {}\n", i + 1, f.headline));
            for line in &f.body {
                s.push_str(&format!("      {}\n", line));
            }
        }
        if fixes.iter().any(|f| !matches!(f.kind, FixKind::Advice)) {
            s.push('\n');
            let db = fixing.db_flag.as_ref().map(|u| format!(" --db '{}'", u)).unwrap_or_default();
            s.push_str(&format!(
                "  apply: crow fix {} --hazard {} --option 1{}\n",
                h.file, n, db
            ));
        }
    }
    if h.kind.is_concurrency() {
        s.push_str(&format!(
            "  accept as-is: put `--- crow: single-writer` on the line above line {}\n",
            h.span.0
        ));
    }
    s
}

fn span_text(span: (usize, usize)) -> String {
    if span.0 == span.1 {
        format!("{}", span.0)
    } else {
        format!("{}-{}", span.0, span.1)
    }
}

pub(crate) fn headline(k: &HazardKind) -> String {
    match k {
        HazardKind::WriteSkew { .. } => "two programs can pass this check at the same time".into(),
        HazardKind::LostUpdate { column, .. } => {
            format!("concurrent updates to '{}' can vanish here", column)
        }
        HazardKind::OneWayLatch { column, .. } => {
            format!("'{}' only ever moves one way", column)
        }
        HazardKind::AssumedUnique { .. } => {
            "this code assumes one matching row; the schema allows many".into()
        }
        HazardKind::UnpairedWrites { .. } => "these writes succeed or fail separately".into(),
        HazardKind::UnknownTable { table, suggestion } => match suggestion {
            Some(sg) => format!(
                "table '{}' does not exist in the database — did you mean '{}'? (a query on a DIFFERENT database's connection is out of this check's scope)",
                table, sg
            ),
            None => format!(
                "table '{}' does not exist in the database — check the name, or note this query may target a different database than the checked one",
                table
            ),
        },
        HazardKind::UnknownColumn { table, column, .. } => {
            format!("column '{}.{}' does not exist", table, column)
        }
        HazardKind::TypeMismatch {
            table,
            column,
            db_type,
            used_as,
        } => format!(
            "column '{}.{}' is {} in the database but used as {}",
            table, column, db_type, used_as
        ),
        HazardKind::ParamCountMismatch {
            placeholders,
            given,
        } => format!(
            "this SQL has {} placeholder{} but {} value{} given",
            placeholders,
            plural(*placeholders),
            given,
            plural(*given)
        ),
        HazardKind::InterpolatedSql => {
            "SQL built by string interpolation — injection risk".into()
        }
    }
}

fn excerpt(s: &mut String, source: &str, span: (usize, usize)) {
    let lines: Vec<&str> = source.lines().collect();
    let start = span.0.max(1);
    let end = span.1.min(lines.len()).max(start);
    let mut shown = 0;
    for n in start..=end {
        if n > lines.len() {
            break;
        }
        if shown == 4 && end - start >= 4 {
            s.push_str("      │ …\n");
            break;
        }
        s.push_str(&format!("  {:>3} │ {}\n", n, lines[n - 1]));
        shown += 1;
    }
}

fn body(s: &mut String, h: &Hazard) {
    match &h.kind {
        HazardKind::WriteSkew {
            invariant,
            read_line,
            write_line,
            ..
        } => {
            s.push('\n');
            s.push_str("  what can happen:\n");
            s.push_str(&format!(
                "    1. program A runs the query (line {}) — the check passes\n",
                read_line
            ));
            s.push_str(
                "    2. program B runs the same query — the check passes too (A hasn't written yet)\n",
            );
            s.push_str(&format!(
                "    3. A writes (line {}).  4. B writes.\n",
                write_line
            ));
            s.push_str("    5. the rule the check was protecting is now broken\n");
            s.push('\n');
            s.push_str(&format!(
                "  the database has no rule saying '{}',\n",
                invariant
            ));
            s.push_str(
                "  so this if is the only guard — and an if cannot hold between two programs.\n",
            );
        }
        HazardKind::LostUpdate {
            table,
            column,
            read_line,
            write_line,
        } => {
            s.push('\n');
            s.push_str("  what can happen:\n");
            s.push_str(&format!(
                "    1. program A reads {}.{} (line {}) — say it is 100\n",
                table, column, read_line
            ));
            s.push_str(&format!("    2. program B reads {} — also 100\n", column));
            s.push_str(&format!(
                "    3. A computes and writes its new value (line {})\n",
                write_line
            ));
            s.push_str("    4. B computes from the stale 100 and writes over it\n");
            s.push_str("    5. A's update is gone, silently\n");
        }
        HazardKind::OneWayLatch {
            table,
            column,
            set_value,
            write_line,
            gate_line,
        } => {
            s.push('\n');
            s.push_str(&format!(
                "  '{}.{}' is set to {} (line {}) and never set back; work is gated on it (line {}).\n",
                table, column, set_value, write_line, gate_line
            ));
            s.push_str(
                "  a flag that moves one way records that something happened once — not what is true now.\n",
            );
            s.push_str(
                "  when new work appears after the flag flips, that work is invisible forever.\n",
            );
        }
        HazardKind::AssumedUnique { table, column, access_line } => {
            s.push('\n');
            s.push_str(&format!(
                "  line {} takes one row from this result, but '{}.{}' has no unique rule —\n",
                access_line, table, column
            ));
            s.push_str("  two rows can match, and which one you get is luck.\n");
        }
        HazardKind::UnpairedWrites {
            tables,
            write_lines,
        } => {
            s.push('\n');
            s.push_str(&format!(
                "  a crash between line {} and line {} leaves {} half-updated — the first write applied, the rest lost.\n",
                write_lines.first().unwrap_or(&0),
                write_lines.last().unwrap_or(&0),
                tables.join(", ")
            ));
        }
        HazardKind::UnknownTable { suggestion, .. }
        | HazardKind::UnknownColumn { suggestion, .. } => {
            if let Some(sug) = suggestion {
                s.push_str(&format!("  did you mean '{}'?\n", sug));
            }
        }
        HazardKind::TypeMismatch { .. } | HazardKind::ParamCountMismatch { .. } => {}
        HazardKind::InterpolatedSql => {
            s.push_str(
                "  a value interpolated into SQL text becomes part of the command itself.\n",
            );
            s.push_str("  use ? placeholders and pass values in the params array.\n");
        }
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The ranked fix menu for a hazard. `crow fix` executes the same list,
/// so menu text and applied behavior cannot drift apart: a migration's is
/// named as the file `crow fix` writes (it had been named without its
/// number, `one_active_per_symbol.sql`, and written as
/// `0001_one_active_per_symbol.sql`).
pub fn fix_options(k: &HazardKind, migrations: &Migrations) -> Vec<FixOption> {
    match k {
        HazardKind::WriteSkew {
            table,
            key_cols,
            partial,
            whole,
            ..
        } => {
            let (name, sql) = unique_index_sql(table, key_cols, partial);
            let mut options = vec![
                FixOption {
                    headline: format!(
                        "let the database enforce it — writes {}:",
                        migrations.next_path(&name)
                    ),
                    body: vec![
                        format!("  {}", sql),
                        "the losing write then returns an error (kind = 'db') instead of breaking the rule.".into(),
                        "protects every writer — including programs that are not this one.".into(),
                    ],
                    kind: FixKind::Migration { name, sql },
                },
                FixOption {
                    headline: "fuse the check and the write into one atomic statement".into(),
                    body: vec![],
                    kind: FixKind::Fusion,
                },
                FixOption {
                    headline: "run the check and the write in one transact[…] that admits no other".into(),
                    body: vec![
                        "sqlite: transact[…] is one already.".into(),
                        "postgres: begin it with query[tx, 'SET TRANSACTION ISOLATION LEVEL SERIALIZABLE'], and run it again when it is refused.".into(),
                    ],
                    kind: FixKind::TransactWrap,
                },
            ];
            // (an index without the filter it cannot hold would refuse rows
            // the check allows)
            if !whole {
                options.remove(0);
            }
            options
        }
        HazardKind::LostUpdate { column, .. } => vec![
            FixOption {
                headline: "move the arithmetic into the database — one atomic statement:".into(),
                body: vec![format!("  UPDATE … SET {c} = {c} + ? WHERE …", c = column)],
                kind: FixKind::Fusion,
            },
            FixOption {
                headline: "run the read and the write in one transact[…] that holds the row".into(),
                body: vec!["sqlite: transact[…] does already.  postgres: read it with SELECT … FOR UPDATE.".into()],
                kind: FixKind::TransactWrap,
            },
        ],
        HazardKind::OneWayLatch { column, .. } => vec![
            FixOption {
                headline: format!(
                    "derive it: replace reads of '{}' with a query of the ground truth it summarizes",
                    column
                ),
                body: vec![],
                kind: FixKind::Advice,
            },
            FixOption {
                headline: "keep the flag, but add a reconciliation job that re-derives it on a schedule".into(),
                body: vec![],
                kind: FixKind::Advice,
            },
        ],
        HazardKind::AssumedUnique { table, column, .. } => {
            let (name, sql) = unique_index_sql(table, &[column.clone()], &[]);
            vec![
                FixOption {
                    headline: format!(
                        "make it actually unique — writes {}:",
                        migrations.next_path(&name)
                    ),
                    body: vec![format!("  {}", sql)],
                    kind: FixKind::Migration { name, sql },
                },
                FixOption {
                    headline: "handle multiple rows explicitly (sort and choose, or aggregate)".into(),
                    body: vec![],
                    kind: FixKind::Advice,
                },
            ]
        }
        HazardKind::UnpairedWrites { .. } => vec![FixOption {
            headline: "run them inside transact[…] so they succeed or fail together".into(),
            body: vec![],
            kind: FixKind::TransactWrap,
        }],
        // Verification findings: the message itself is the fix.
        _ => vec![],
    }
}

/// Build the CREATE UNIQUE INDEX statement and its migration name.
fn unique_index_sql(
    table: &str,
    key_cols: &[String],
    partial: &[Term],
) -> (String, String) {
    let name = match partial {
        [Term { equal: Some((_, v)), .. }] => format!("one_{}_per_{}", v.trim_matches('\''), key_cols.join("_")),
        _ => format!("unique_{}_{}", table, key_cols.join("_")),
    };
    // (the index's name and its file's: `in progress` is no part of either)
    let name: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let mut sql = format!(
        "CREATE UNIQUE INDEX {} ON {}({})",
        name,
        sql_name(table),
        key_cols.iter().map(|c| sql_name(c)).collect::<Vec<_>>().join(", ")
    );
    if !partial.is_empty() {
        let preds: Vec<&str> = partial.iter().map(|t| t.text.as_str()).collect();
        sql.push_str(&format!(" WHERE {}", preds.join(" AND ")));
    }
    sql.push(';');
    (name, sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As a check with no `--db` renders it: the crowfile's url, if any, is
    /// `crow fix`'s too.
    fn fixing() -> Fixing {
        Fixing { db_flag: None, migrations: Migrations::for_url(None) }
    }

    fn h(kind: HazardKind, span: (usize, usize)) -> Hazard {
        Hazard {
            kind,
            file: "trading.co".into(),
            span,
        }
    }

    const TRADING_SRC: &str = "\
use db

conn = connect['sqlite://trading.db']

fn hello[]
    log['hi']

fn f[]
    log['x']
\n\
\n\
\n\
open_trades = query[conn, 'SELECT id FROM trades WHERE symbol = ? AND status = ?', [sym, 'active']]
if len[open_trades] eq 0
    query[conn, 'INSERT INTO trades (symbol, qty, entry) VALUES (?, ?, ?)', [sym, qty, price]]
";

    #[test]
    fn write_skew_message() {
        let hz = h(
            HazardKind::WriteSkew {
                table: "trades".into(),
                invariant: "at most one active trades row per symbol".into(),
                key_cols: vec!["symbol".into()],
                partial: vec![Term::equal("status", "'active'")],
                whole: true,
                read_line: 13,
                write_line: 15,
            },
            (13, 15),
        );
        let expected = "\
trading.co:13-15 — two programs can pass this check at the same time

   13 │ open_trades = query[conn, 'SELECT id FROM trades WHERE symbol = ? AND status = ?', [sym, 'active']]
   14 │ if len[open_trades] eq 0
   15 │     query[conn, 'INSERT INTO trades (symbol, qty, entry) VALUES (?, ?, ?)', [sym, qty, price]]

  what can happen:
    1. program A runs the query (line 13) — the check passes
    2. program B runs the same query — the check passes too (A hasn't written yet)
    3. A writes (line 15).  4. B writes.
    5. the rule the check was protecting is now broken

  the database has no rule saying 'at most one active trades row per symbol',
  so this if is the only guard — and an if cannot hold between two programs.

  fixes, safest first:
  [1] let the database enforce it — writes migrations/0001_one_active_per_symbol.sql:
        CREATE UNIQUE INDEX one_active_per_symbol ON trades(symbol) WHERE status = 'active';
      the losing write then returns an error (kind = 'db') instead of breaking the rule.
      protects every writer — including programs that are not this one.
  [2] fuse the check and the write into one atomic statement
  [3] run the check and the write in one transact[…] that admits no other
      sqlite: transact[…] is one already.
      postgres: begin it with query[tx, 'SET TRANSACTION ISOLATION LEVEL SERIALIZABLE'], and run it again when it is refused.

  apply: crow fix trading.co --hazard 1 --option 1
  accept as-is: put `--- crow: single-writer` on the line above line 13
";
        assert_eq!(render_hazard(&hz, 1, TRADING_SRC, &fixing()), expected);
        // a check handed its url prints the command with it, which `crow
        // fix` needs unless the crowfile names the database: without it the
        // fix had found no hazard to fix
        let with_db = Fixing { db_flag: Some("sqlite://dev.db".into()), migrations: Migrations::for_url(Some("sqlite://dev.db")) };
        assert!(render_hazard(&hz, 1, TRADING_SRC, &with_db).contains("  apply: crow fix trading.co --hazard 1 --option 1 --db 'sqlite://dev.db'\n"));
        // an offline schema's migration goes in its own directory
        let offline = Fixing { db_flag: Some("migrations://schema".into()), migrations: Migrations::for_url(Some("migrations://schema")) };
        assert!(render_hazard(&hz, 1, TRADING_SRC, &offline).contains("writes schema/0001_one_active_per_symbol.sql:"));
    }

    /// The index a fix writes holds the rows the check looked at, and no
    /// others: a literal in its own case and kind, a name in its quotes
    /// where it is a word of SQL's; and where a filter is one no index can
    /// hold, there is no index to write
    #[test]
    fn the_index_a_fix_writes() {
        let index = |partial: Vec<Term>| unique_index_sql("order", &["symbol".to_string(), "group".to_string()], &partial);
        assert_eq!(index(vec![]).1, "CREATE UNIQUE INDEX unique_order_symbol_group ON \"order\"(symbol, \"group\");");
        let (name, sql) = index(vec![Term::equal("status", "'In Progress'")]);
        assert_eq!((name.as_str(), sql.as_str()), ("one_in_progress_per_symbol_group", "CREATE UNIQUE INDEX one_in_progress_per_symbol_group ON \"order\"(symbol, \"group\") WHERE status = 'In Progress';"));
        assert!(index(vec![Term::equal("done", "TRUE"), Term::equal("n", "5")]).1.ends_with("WHERE done = TRUE AND n = 5;"));
        let skew = |whole| HazardKind::WriteSkew { table: "trades".into(), invariant: String::new(), key_cols: vec!["symbol".into()], partial: vec![], whole, read_line: 1, write_line: 2 };
        let writes_one = |k: &HazardKind| fix_options(k, &Migrations::for_url(None)).iter().any(|f| matches!(f.kind, FixKind::Migration { .. }));
        assert!(writes_one(&skew(true)) && !writes_one(&skew(false)));
    }

    #[test]
    fn lost_update_message() {
        let src = "\
row = query[conn, 'SELECT balance FROM accounts WHERE id = ?', [acct]]
bal = row.balance[0] + amount
query[conn, 'UPDATE accounts SET balance = ? WHERE id = ?', [bal, acct]]
";
        let hz = Hazard {
            kind: HazardKind::LostUpdate {
                table: "accounts".into(),
                column: "balance".into(),
                read_line: 1,
                write_line: 3,
            },
            file: "bank.co".into(),
            span: (1, 3),
        };
        let expected = "\
bank.co:1-3 — concurrent updates to 'balance' can vanish here

    1 │ row = query[conn, 'SELECT balance FROM accounts WHERE id = ?', [acct]]
    2 │ bal = row.balance[0] + amount
    3 │ query[conn, 'UPDATE accounts SET balance = ? WHERE id = ?', [bal, acct]]

  what can happen:
    1. program A reads accounts.balance (line 1) — say it is 100
    2. program B reads balance — also 100
    3. A computes and writes its new value (line 3)
    4. B computes from the stale 100 and writes over it
    5. A's update is gone, silently

  fixes, safest first:
  [1] move the arithmetic into the database — one atomic statement:
        UPDATE … SET balance = balance + ? WHERE …
  [2] run the read and the write in one transact[…] that holds the row
      sqlite: transact[…] does already.  postgres: read it with SELECT … FOR UPDATE.

  apply: crow fix bank.co --hazard 1 --option 1
  accept as-is: put `--- crow: single-writer` on the line above line 1
";
        assert_eq!(render_hazard(&hz, 1, src, &fixing()), expected);
    }

    #[test]
    fn one_way_latch_message() {
        let src = "\
query[conn, 'UPDATE rooms SET checked_out = 1 WHERE room = ?', [room_no]]
";
        let hz = Hazard {
            kind: HazardKind::OneWayLatch {
                table: "rooms".into(),
                column: "checked_out".into(),
                set_value: "1".into(),
                write_line: 1,
                gate_line: 9,
            },
            file: "hotel.co".into(),
            span: (1, 1),
        };
        let expected = "\
hotel.co:1 — 'checked_out' only ever moves one way

    1 │ query[conn, 'UPDATE rooms SET checked_out = 1 WHERE room = ?', [room_no]]

  'rooms.checked_out' is set to 1 (line 1) and never set back; work is gated on it (line 9).
  a flag that moves one way records that something happened once — not what is true now.
  when new work appears after the flag flips, that work is invisible forever.

  fixes, safest first:
  [1] derive it: replace reads of 'checked_out' with a query of the ground truth it summarizes
  [2] keep the flag, but add a reconciliation job that re-derives it on a schedule
  accept as-is: put `--- crow: single-writer` on the line above line 1
";
        assert_eq!(render_hazard(&hz, 1, src, &fixing()), expected);
    }

    #[test]
    fn assumed_unique_message() {
        let src = "\
u = query[conn, 'SELECT name FROM users WHERE email = ?', [email]]
name = u.name[0]
";
        let hz = Hazard {
            kind: HazardKind::AssumedUnique {
                table: "users".into(),
                column: "email".into(),
                access_line: 2,
            },
            file: "app.co".into(),
            span: (1, 2),
        };
        let expected = "\
app.co:1-2 — this code assumes one matching row; the schema allows many

    1 │ u = query[conn, 'SELECT name FROM users WHERE email = ?', [email]]
    2 │ name = u.name[0]

  line 2 takes one row from this result, but 'users.email' has no unique rule —
  two rows can match, and which one you get is luck.

  fixes, safest first:
  [1] make it actually unique — writes migrations/0001_unique_users_email.sql:
        CREATE UNIQUE INDEX unique_users_email ON users(email);
  [2] handle multiple rows explicitly (sort and choose, or aggregate)

  apply: crow fix app.co --hazard 1 --option 1
  accept as-is: put `--- crow: single-writer` on the line above line 1
";
        assert_eq!(render_hazard(&hz, 1, src, &fixing()), expected);
    }

    #[test]
    fn unpaired_writes_message() {
        let src = "\
query[conn, 'UPDATE accounts SET balance = balance - ? WHERE id = ?', [amt, from_id]]
query[conn, 'UPDATE accounts SET balance = balance + ? WHERE id = ?', [amt, to_id]]
";
        let hz = Hazard {
            kind: HazardKind::UnpairedWrites {
                tables: vec!["accounts".into()],
                write_lines: vec![1, 2],
            },
            file: "transfer.co".into(),
            span: (1, 2),
        };
        let expected = "\
transfer.co:1-2 — these writes succeed or fail separately

    1 │ query[conn, 'UPDATE accounts SET balance = balance - ? WHERE id = ?', [amt, from_id]]
    2 │ query[conn, 'UPDATE accounts SET balance = balance + ? WHERE id = ?', [amt, to_id]]

  a crash between line 1 and line 2 leaves accounts half-updated — the first write applied, the rest lost.

  fixes, safest first:
  [1] run them inside transact[…] so they succeed or fail together

  apply: crow fix transfer.co --hazard 1 --option 1
  accept as-is: put `--- crow: single-writer` on the line above line 1
";
        assert_eq!(render_hazard(&hz, 1, src, &fixing()), expected);
    }

    #[test]
    fn verification_messages() {
        let src = "df = query[conn, 'SELECT nmae FROM users']\n";
        let hz = Hazard {
            kind: HazardKind::UnknownColumn {
                table: "users".into(),
                column: "nmae".into(),
                suggestion: Some("name".into()),
            },
            file: "app.co".into(),
            span: (1, 1),
        };
        let expected = "\
app.co:1 — column 'users.nmae' does not exist

    1 │ df = query[conn, 'SELECT nmae FROM users']
  did you mean 'name'?
";
        assert_eq!(render_hazard(&hz, 1, src, &fixing()), expected);
    }
}
