/// Database schema introspection. Read-only: tables, columns, declared types,
/// and the constraints the database will actually enforce (unique indexes,
/// including partial ones, and primary keys).

use std::collections::BTreeMap;

use super::sql_facts::{terms, Term};
use sqlparser::ast as sql;
use sqlparser::dialect::{GenericDialect, SQLiteDialect};
use sqlparser::parser::Parser as SqlParser;

#[derive(Debug, Clone)]
pub struct UniqueRule {
    /// The index's name, or none for a constraint of the table's own.
    pub name: String,
    pub cols: Vec<String>,
    /// The terms of a partial index's predicate; none for a full one's.
    pub partial: Vec<Term>,
}

#[derive(Debug, Clone, Default)]
pub struct TableSchema {
    /// column name → declared type (uppercased, e.g. "INTEGER", "TEXT",
    /// "REAL"); none when only the table's name is known
    pub columns: BTreeMap<String, String>,
    pub unique: Vec<UniqueRule>,
    /// It has columns the script does not name: a child's its parents have,
    /// those of a table made `AS SELECT` or `LIKE` another.
    pub open: bool,
    /// A view: its rows are what its query makes them, and no index is its.
    pub view: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Schema {
    pub tables: BTreeMap<String, TableSchema>,
    /// Which introspector produced this ("sqlite"/"postgres"/"offline") —
    /// read by tests today; fix lowering will dispatch on it when the
    /// generated SQL diverges per backend.
    #[allow(dead_code)]
    pub backend: String,
}

impl Schema {
    pub fn table(&self, name: &str) -> Option<&TableSchema> {
        self.tables.get(&name.to_lowercase())
    }
}

impl TableSchema {
    /// Whether the table has a column, or the database gives every table one
    /// of the name.
    pub fn has_column(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.open || self.columns.is_empty() || self.columns.contains_key(&name) || is_row_id(&name) || matches!(name.as_str(), "xmin" | "xmax" | "tableoid")
    }

    /// Whether a unique rule allows at most one of the rows a check looks
    /// at: those where `cols` are each one value and every term of
    /// `predicate` holds. One does when each of its columns is held to one
    /// value there, and its own predicate, if it is partial, is among what
    /// the check asks: a rule for open trades says nothing of the others.
    pub fn unique_covers(&self, cols: &[String], predicate: &[Term]) -> bool {
        let one = |c: &String| cols.iter().any(|k| k.eq_ignore_ascii_case(c)) || predicate.iter().any(|t| t.equal.as_ref().is_some_and(|(p, _)| p.eq_ignore_ascii_case(c)));
        if cols.iter().any(|c| is_row_id(&c.to_lowercase()) && !self.columns.contains_key(&c.to_lowercase())) {
            return true;
        }
        self.unique.iter().any(|u| {
            !u.cols.is_empty()
                && u.cols.iter().all(one)
                // (a column held to a value is not null)
                && u.partial.iter().all(|t| predicate.iter().any(|p| p.same(t)) || t.text.strip_suffix(" IS NOT NULL").is_some_and(|c| one(&c.to_string())))
        })
    }
}

/// The name a database gives each row's own number.
fn is_row_id(name: &str) -> bool {
    matches!(name, "rowid" | "_rowid_" | "oid" | "ctid")
}

/// The rule a unique index is, when all of it is read. One on an expression
/// (`lower(email)`), or whose predicate is more than columns and literals,
/// is none a check can be held to.
fn index_rule(ci: &sql::CreateIndex) -> Option<UniqueRule> {
    Some(UniqueRule {
        name: ci.name.as_ref().and_then(|n| last_name(&n.to_string())).unwrap_or_default(),
        cols: ci.columns.iter().map(index_col_name).collect::<Option<_>>()?,
        partial: ci.predicate.as_ref().map_or(Some(Vec::new()), terms)?,
    })
}

/// Introspect through an open crow_db handle. Dispatches on backend.
pub fn introspect(db: &crow_db::DbHandle) -> Result<Schema, String> {
    match db.backend_name() {
        "sqlite" => introspect_sqlite(db),
        "postgres" => introspect_postgres(db),
        "clickhouse" => Err(
            "clickhouse does not enforce unique constraints, so schema-aware checks cannot \
             verify invariants against it; run crow check against your sqlite/postgres dev database"
                .to_string(),
        ),
        other => Err(format!(
            "schema introspection for '{}' is not implemented yet",
            other
        )),
    }
}

fn introspect_postgres(db: &crow_db::DbHandle) -> Result<Schema, String> {
    let mut schema = Schema {
        backend: "postgres".into(),
        ..Default::default()
    };
    // (every relation a query finds by its bare name, a view and a
    // materialized one too)
    let cols = db.query(
        "SELECT c.relname AS tbl, a.attname AS col, format_type(a.atttypid, a.atttypmod) AS typ, c.relkind::text AS kind \
         FROM pg_attribute a \
         JOIN pg_class c ON c.oid = a.attrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm') AND a.attnum > 0 AND NOT a.attisdropped \
           AND n.nspname = ANY (current_schemas(false)) \
         ORDER BY c.relname, a.attnum",
        &[],
    )?;
    let tnames = cols.col_as_strings("tbl").unwrap_or_default();
    let cnames = cols.col_as_strings("col").unwrap_or_default();
    let dtypes = cols.col_as_strings("typ").unwrap_or_default();
    let kinds = cols.col_as_strings("kind").unwrap_or_default();
    for i in 0..tnames.len() {
        let ts = schema.tables.entry(tnames[i].to_lowercase()).or_default();
        ts.view = kinds[i] == "v" || kinds[i] == "m";
        ts.columns.insert(cnames[i].to_lowercase(), dtypes[i].to_uppercase());
    }

    // Unique indexes (covers PRIMARY KEY and UNIQUE constraints too — both
    // are backed by unique indexes), with partial predicates decoded: its key
    // columns, not those it only INCLUDEs, and none on an expression.
    let idx = db.query(
        "SELECT t.relname AS tbl, i.relname AS idx, a.attname AS col, \
                coalesce(pg_get_expr(ix.indpred, ix.indrelid), '') AS pred \
         FROM pg_index ix \
         JOIN pg_class t ON t.oid = ix.indrelid \
         JOIN pg_namespace n ON n.oid = t.relnamespace \
         JOIN pg_class i ON i.oid = ix.indexrelid \
         JOIN LATERAL unnest(ix.indkey) WITH ORDINALITY AS k(attnum, place) ON k.place <= ix.indnkeyatts \
         JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum \
         WHERE ix.indisunique AND ix.indisvalid AND ix.indexprs IS NULL AND t.relkind IN ('r', 'p') \
           AND n.nspname = ANY (current_schemas(false)) \
         ORDER BY t.relname, i.relname, k.place",
        &[],
    )?;
    let itbl = idx.col_as_strings("tbl").unwrap_or_default();
    let iidx = idx.col_as_strings("idx").unwrap_or_default();
    let icol = idx.col_as_strings("col").unwrap_or_default();
    let ipred = idx.col_as_strings("pred").unwrap_or_default();
    let mut grouped: BTreeMap<(String, String), (Vec<String>, String)> = BTreeMap::new();
    for i in 0..iidx.len() {
        grouped.entry((itbl[i].to_lowercase(), iidx[i].clone())).or_insert_with(|| (Vec::new(), ipred[i].clone())).0.push(icol[i].to_lowercase());
    }
    for ((tbl, name), (cols, pred)) in grouped {
        let partial = if pred.trim().is_empty() {
            Some(Vec::new())
        } else {
            SqlParser::new(&GenericDialect {}).try_with_sql(&pred).and_then(|mut p| p.parse_expr()).ok().as_ref().and_then(terms)
        };
        if let (Some(ts), Some(partial)) = (schema.tables.get_mut(&tbl), partial) {
            ts.unique.push(UniqueRule { name, cols, partial });
        }
    }
    Ok(schema)
}

/// Offline mode: build the schema from migration files (CREATE TABLE /
/// CREATE UNIQUE INDEX statements) instead of a live database.
pub fn from_sql_dir(dir: &str) -> Result<Schema, String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read migrations dir '{}': {}", dir, e))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "sql").unwrap_or(false))
        .collect();
    entries.sort();
    if entries.is_empty() {
        return Err(format!("no .sql files in '{}'", dir));
    }
    let mut all = String::new();
    for p in entries {
        all.push_str(
            &std::fs::read_to_string(&p)
                .map_err(|e| format!("cannot read {}: {}", p.display(), e))?,
        );
        all.push('\n');
    }
    from_sql(&all)
}

/// A script's SQL, without what is only `psql`'s: a command of its own (a
/// line that begins with a backslash), and the rows a dump writes after a
/// `COPY … FROM stdin;`, a line each up to `\.` (an apostrophe in one had
/// hidden the tables made after it).
fn sql_of(script: &str) -> String {
    let mut out = String::new();
    let mut lines = script.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        if line.starts_with('\\') {
            continue;
        }
        out.push_str(line);
        let words: Vec<String> = line.split_whitespace().map(|w| w.trim_end_matches(';').to_uppercase()).collect();
        let rows_follow = words.first().is_some_and(|w| w == "COPY") && words.windows(2).any(|w| w[0] == "FROM" && w[1] == "STDIN") && line.trim_end().ends_with(';');
        if rows_follow && lines.clone().any(|l| l.trim_end() == "\\.") {
            lines.by_ref().find(|l| l.trim_end() == "\\.");
        }
    }
    out
}

pub fn from_sql(script: &str) -> Result<Schema, String> {
    let ddl = &sql_of(script);
    let mut schema = Schema {
        backend: "offline".into(),
        ..Default::default()
    };
    // (one statement at a time: a file holds more than tables — a function,
    // a trigger, a grant — and one the parser does not know says nothing of
    // them)
    for text in crow_db::migrate::statements(crow_runtime::sql::Dialect::Any, ddl) {
        match SqlParser::parse_sql(&GenericDialect {}, text) {
            Ok(stmts) => stmts.into_iter().for_each(|stmt| schema.after(stmt)),
            Err(e) => {
                let words: Vec<String> = text.split_whitespace().take(3).map(|w| w.to_uppercase()).collect();
                if words.iter().any(|w| w == "TABLE") {
                    return Err(format!("could not parse migration SQL: {} in {}", e, text));
                }
            }
        }
    }
    Ok(schema)
}

impl Schema {
    /// The schema after one more of its migrations' statements.
    fn after(&mut self, stmt: sql::Statement) {
        let name_of = |n: &sql::ObjectName| last_name(&n.to_string()).unwrap_or_default();
        match stmt {
            sql::Statement::CreateTable(ct) => {
                let tname = name_of(&ct.name);
                if ct.if_not_exists && self.tables.contains_key(&tname) {
                    return;
                }
                let mut ts = TableSchema::default();
                for col in &ct.columns {
                    ts.add_column(col);
                }
                for constraint in &ct.constraints {
                    ts.add_constraint(constraint);
                }
                // (a column that counts by itself has a sequence of its own)
                for column in ct.columns.iter().filter(|c| counts_by_itself(c)) {
                    self.tables.insert(format!("{}_{}_seq", tname, column.name.value.to_lowercase()), TableSchema::default());
                }
                ts.open = ct.inherits.is_some() || ts.columns.is_empty();
                self.tables.insert(tname, ts);
            }
            // (read as a table: `SELECT last_value FROM ids`)
            sql::Statement::CreateSequence { name, .. } => {
                self.tables.insert(name_of(&name), TableSchema::default());
            }
            sql::Statement::CreateView(cv) => {
                let columns = cv.columns.iter().map(|c| (c.name.value.to_lowercase(), String::new())).collect();
                self.tables.insert(name_of(&cv.name), TableSchema { columns, view: true, ..Default::default() });
            }
            sql::Statement::CreateIndex(ci) if ci.unique => {
                if let (Some(ts), Some(rule)) = (self.tables.get_mut(&name_of(&ci.table_name)), index_rule(&ci)) {
                    ts.unique.push(rule);
                }
            }
            sql::Statement::AlterTable(alter) => {
                let tname = name_of(&alter.name);
                for op in &alter.operations {
                    if let sql::AlterTableOperation::RenameTable { table_name: sql::RenameTableNameKind::To(to) | sql::RenameTableNameKind::As(to) } = op {
                        if let Some(ts) = self.tables.remove(&tname) {
                            self.tables.insert(name_of(to), ts);
                        }
                    } else if let Some(ts) = self.tables.get_mut(&tname) {
                        ts.alter(op);
                    }
                }
            }
            sql::Statement::Drop { object_type, names, .. } => {
                for name in names.iter().map(name_of) {
                    match object_type {
                        sql::ObjectType::Table | sql::ObjectType::View | sql::ObjectType::MaterializedView => {
                            self.tables.remove(&name);
                        }
                        sql::ObjectType::Index => self.tables.values_mut().for_each(|ts| ts.unique.retain(|u| u.name != name)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Whether a column counts by itself: `SERIAL`, or `GENERATED … AS IDENTITY`.
fn counts_by_itself(c: &sql::ColumnDef) -> bool {
    let kind = c.data_type.to_string().to_uppercase();
    kind.contains("SERIAL") || c.options.iter().any(|o| matches!(&o.option, sql::ColumnOption::Generated { generation_expr: None, .. }))
}

impl TableSchema {
    fn add_column(&mut self, col: &sql::ColumnDef) {
        let cname = col.name.value.to_lowercase();
        self.columns.insert(cname.clone(), col.data_type.to_string().to_uppercase());
        for opt in &col.options {
            if matches!(&opt.option, sql::ColumnOption::Unique { .. } | sql::ColumnOption::PrimaryKey { .. }) {
                self.unique.push(UniqueRule { name: String::new(), cols: vec![cname.clone()], partial: vec![] });
            }
        }
    }

    fn add_constraint(&mut self, constraint: &sql::TableConstraint) {
        let (name, cols) = match constraint {
            sql::TableConstraint::Unique(u) => (&u.name, &u.columns),
            sql::TableConstraint::PrimaryKey(pk) => (&pk.name, &pk.columns),
            _ => return,
        };
        if let Some(cols) = cols.iter().map(index_col_name).collect::<Option<_>>() {
            self.unique.push(UniqueRule { name: name.as_ref().map(|n| n.value.to_lowercase()).unwrap_or_default(), cols, partial: vec![] });
        }
    }

    fn alter(&mut self, op: &sql::AlterTableOperation) {
        match op {
            sql::AlterTableOperation::AddColumn { column_def, .. } => self.add_column(column_def),
            sql::AlterTableOperation::AddConstraint { constraint, .. } => self.add_constraint(constraint),
            sql::AlterTableOperation::DropConstraint { name, .. } => self.unique.retain(|u| u.name != name.value.to_lowercase()),
            sql::AlterTableOperation::DropColumn { column_names, .. } => {
                for name in column_names.iter().map(|n| n.value.to_lowercase()) {
                    self.columns.remove(&name);
                    self.unique.retain(|u| !u.cols.contains(&name));
                }
            }
            sql::AlterTableOperation::RenameColumn { old_column_name, new_column_name } => {
                let (old, new) = (old_column_name.value.to_lowercase(), new_column_name.value.to_lowercase());
                if let Some(ty) = self.columns.remove(&old) {
                    self.columns.insert(new.clone(), ty);
                }
                self.unique.iter_mut().flat_map(|u| u.cols.iter_mut()).filter(|c| **c == old).for_each(|c| *c = new.clone());
            }
            sql::AlterTableOperation::AlterColumn { column_name, op: sql::AlterColumnOperation::SetDataType { data_type, .. } } => {
                self.columns.insert(column_name.value.to_lowercase(), data_type.to_string().to_uppercase());
            }
            _ => {}
        }
    }
}

fn last_name(s: &str) -> Option<String> {
    s.rsplit('.')
        .next()
        .map(|p| p.trim_matches('"').trim_matches('`').to_lowercase())
}

fn index_col_name(c: &sql::IndexColumn) -> Option<String> {
    let mut e = &c.column.expr;
    // (`email COLLATE NOCASE`: a rule that allows fewer, not more)
    while let sql::Expr::Collate { expr, .. } | sql::Expr::Nested(expr) = e {
        e = expr;
    }
    match e {
        sql::Expr::Identifier(i) => Some(i.value.to_lowercase()),
        _ => None,
    }
}

fn introspect_sqlite(db: &crow_db::DbHandle) -> Result<Schema, String> {
    let mut schema = Schema {
        backend: "sqlite".into(),
        ..Default::default()
    };
    let tables = db.query(
        "SELECT name, type FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'",
        &[],
    )?;
    let kinds = tables.col_as_strings("type").unwrap_or_default();
    for (tname, kind) in tables.col_as_strings("name").unwrap_or_default().into_iter().zip(kinds) {
        let mut ts = TableSchema { view: kind == "view", ..Default::default() };
        let mut pk_cols: Vec<(i64, String)> = Vec::new();
        let named = [serde_json::Value::String(tname.clone())];

        // (xinfo: a generated column is one too)
        let info = match db.query("SELECT name, type, pk FROM pragma_table_xinfo(?)", &named) {
            Ok(info) => info,
            // a view over a table that is gone has no columns to read
            Err(_) if ts.view => continue,
            Err(e) => return Err(e),
        };
        let names = info.col_as_strings("name").unwrap_or_default();
        let types = info.col_as_strings("type").unwrap_or_default();
        let pks = info.col_as_strings("pk").unwrap_or_default();
        for i in 0..names.len() {
            let ty = types.get(i).cloned().unwrap_or_default().to_uppercase();
            ts.columns.insert(names[i].to_lowercase(), ty);
            let pk_rank: i64 = pks.get(i).and_then(|p| p.parse().ok()).unwrap_or(0);
            if pk_rank > 0 {
                pk_cols.push((pk_rank, names[i].to_lowercase()));
            }
        }
        if !pk_cols.is_empty() {
            pk_cols.sort();
            ts.unique.push(UniqueRule {
                name: String::new(),
                cols: pk_cols.into_iter().map(|(_, c)| c).collect(),
                partial: vec![],
            });
        }

        let idx = db.query("SELECT name FROM pragma_index_list(?) WHERE \"unique\" = 1", &named)?;
        for iname in idx.col_as_strings("name").unwrap_or_default() {
            let index = [serde_json::Value::String(iname.clone())];
            // an index made by CREATE INDEX is read from that; one a
            // constraint of the table made has no text, and is its columns
            let made = db.query("SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ? AND sql IS NOT NULL", &index)?;
            let rule = match made.col_as_strings("sql").unwrap_or_default().first() {
                Some(text) => match SqlParser::parse_sql(&SQLiteDialect {}, text).unwrap_or_default().first() {
                    Some(sql::Statement::CreateIndex(ci)) => index_rule(ci),
                    _ => None,
                },
                None => {
                    let cols = db.query("SELECT name FROM pragma_index_info(?)", &index)?;
                    let cols = cols.col_as_strings("name").unwrap_or_default().into_iter().map(|c| c.to_lowercase()).collect();
                    Some(UniqueRule { name: iname, cols, partial: vec![] })
                }
            };
            ts.unique.extend(rule);
        }

        schema.tables.insert(tname.to_lowercase(), ts);
    }
    Ok(schema)
}
