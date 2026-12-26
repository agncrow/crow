/// Extract database facts from a Crow program: every `query` call with
/// a literal SQL string, parsed into which table it touches, which columns it
/// reads/writes, and how its condition filters — plus the surrounding context
/// (enclosing function, result variable, transact usage) that later detectors
/// need.

use crate::ast::{Expr, Stmt};
use sqlparser::ast as sql;
use sqlparser::dialect::SQLiteDialect;
use sqlparser::parser::Parser as SqlParser;
use sqlparser::tokenizer::{Location, Token, Tokenizer};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq)]
pub enum SqlKind {
    Select,
    Insert,
    Update,
    Delete,
    Other,
}

/// Right-hand side of an equality filter `col = X` in a WHERE clause.
#[derive(Debug, Clone, PartialEq)]
pub enum Rhs {
    /// The parameter of this number, from 0.
    Placeholder(usize),
    /// A literal as SQL writes it: `'active'`, `5`, `TRUE`.
    Literal(String),
    Expr,
}

/// Value written to a column in SET / VALUES.
#[derive(Debug, Clone, PartialEq)]
pub enum SetVal {
    /// A literal as SQL writes it.
    Constant(String),
    /// The parameter of this number, from 0.
    Placeholder(usize),
    /// col = col + ? / col - ? — already-atomic in-place arithmetic.
    SelfArith,
    Expr,
}

/// A parameter in the Crow-side params array; literals keep their value so
/// filters like `status = ?` with params `[…, 'active']` can be recognized
/// as literal predicates.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamLit {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    /// A variable reference (name kept for dataflow matching) or other expr.
    Var(Option<String>),
}

impl ParamLit {
    /// The literal as SQL writes it; None for a value the program works out.
    pub fn in_sql(&self) -> Option<String> {
        match self {
            ParamLit::Int(n) => Some(n.to_string()),
            ParamLit::Float(f) => Some(f.to_string()),
            ParamLit::Str(s) => Some(text_in_sql(s)),
            ParamLit::Bool(b) => Some(if *b { "TRUE" } else { "FALSE" }.to_string()),
            ParamLit::Var(_) => None,
        }
    }
}

fn text_in_sql(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// A condition on one column and literals alone, as a rule of its table can
/// hold it: `status = 'active'`, `closed_at IS NULL`, `qty > 0`.
#[derive(Debug, Clone, PartialEq)]
pub struct Term {
    pub text: String,
    /// The column and the literal, of an equality.
    pub equal: Option<(String, String)>,
}

/// A table's or a column's name as a statement holds it: in quotes where it
/// is a word of SQL's own, or has more in it than letters, digits and `_`.
pub fn sql_name(name: &str) -> String {
    use sqlparser::keywords::{RESERVED_FOR_COLUMN_ALIAS, RESERVED_FOR_TABLE_ALIAS};
    let plain = !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric());
    let word = name.to_uppercase();
    let kept = RESERVED_FOR_COLUMN_ALIAS.iter().chain(RESERVED_FOR_TABLE_ALIAS).any(|k| format!("{:?}", k) == word) || matches!(word.as_str(), "TABLE" | "INDEX" | "USER" | "TO" | "CHECK" | "DEFAULT" | "VALUES" | "PRIMARY" | "UNIQUE" | "REFERENCES" | "CASE" | "WHEN" | "THEN" | "ELSE" | "AND" | "OR" | "NOT" | "NULL" | "IN" | "IS" | "AS" | "BY");
    if plain && !kept { name.to_string() } else { format!("\"{}\"", name.replace('"', "\"\"")) }
}

impl Term {
    pub fn equal(col: &str, literal: &str) -> Term {
        Term { text: format!("{} = {}", sql_name(col), literal), equal: Some((col.to_string(), literal.to_string())) }
    }

    /// Whether two say the same: `done = 1` is `done = TRUE`.
    pub fn same(&self, other: &Term) -> bool {
        let number = |v: &str| match v {
            "TRUE" => "1".to_string(),
            "FALSE" => "0".to_string(),
            v => v.to_string(),
        };
        match (&self.equal, &other.equal) {
            (Some((a, v)), Some((b, w))) => a == b && number(v) == number(w),
            _ => self.text == other.text,
        }
    }
}

/// The terms a predicate joins with AND, or None when one is more than a
/// column and literals.
pub fn terms(e: &sql::Expr) -> Option<Vec<Term>> {
    match e {
        sql::Expr::Nested(inner) => terms(inner),
        sql::Expr::BinaryOp { left, op: sql::BinaryOperator::And, right } => {
            let mut all = terms(left)?;
            all.extend(terms(right)?);
            Some(all)
        }
        _ => Some(vec![term(e)?]),
    }
}

/// A condition as a term, however it is wrapped: Postgres shows an index's
/// as `((status)::text = 'active'::text)`.
fn term(e: &sql::Expr) -> Option<Term> {
    use sql::BinaryOperator as Op;
    let said = |text: String| Some(Term { text, equal: None });
    let column = |e: &sql::Expr| ident_of(bare(e));
    let literal = |e: &sql::Expr| literal_text(bare(e));
    let flag = |c: String, on: bool| Some(Term::equal(&c, if on { "TRUE" } else { "FALSE" }));
    match bare(e) {
        sql::Expr::BinaryOp { left, op, right } => {
            // (`5 < qty` is `qty > 5`)
            let (c, op, v) = match (column(left), literal(right)) {
                (Some(c), Some(v)) => (c, op.clone(), v),
                _ => {
                    let turned = match op {
                        Op::Lt => Op::Gt,
                        Op::LtEq => Op::GtEq,
                        Op::Gt => Op::Lt,
                        Op::GtEq => Op::LtEq,
                        other => other.clone(),
                    };
                    (column(right)?, turned, literal(left)?)
                }
            };
            match op {
                Op::Eq => Some(Term::equal(&c, &v)),
                Op::NotEq | Op::Lt | Op::LtEq | Op::Gt | Op::GtEq => said(format!("{} {} {}", sql_name(&c), op, v)),
                _ => None,
            }
        }
        sql::Expr::IsNull(x) => said(format!("{} IS NULL", sql_name(&column(x)?))),
        sql::Expr::IsNotNull(x) => said(format!("{} IS NOT NULL", sql_name(&column(x)?))),
        sql::Expr::InList { expr, list, negated } => {
            let held: Option<Vec<String>> = list.iter().map(literal).collect();
            said(format!("{} {}IN ({})", sql_name(&column(expr)?), if *negated { "NOT " } else { "" }, held?.join(", ")))
        }
        // a flag alone: `WHERE done`, `WHERE NOT done`
        sql::Expr::UnaryOp { op: sql::UnaryOperator::Not, expr } => flag(column(expr)?, false),
        e => flag(column(e)?, true),
    }
}

/// An expression without its parentheses and casts.
fn bare(e: &sql::Expr) -> &sql::Expr {
    match e {
        sql::Expr::Nested(x) | sql::Expr::Cast { expr: x, .. } => bare(x),
        e => e,
    }
}

#[derive(Debug, Clone)]
pub struct SqlCall {
    pub line: usize,
    /// The connection argument (`query[CONN, ...]`) when it's a plain
    /// variable — lets multi-database files scope checks to the checked db.
    pub conn_var: Option<String>,
    /// Enclosing function name; None at top level.
    pub func: Option<String>,
    /// The branches the call stands in, outermost first: which `if`, and
    /// whether in its first arm. Two calls in the two arms of one never both
    /// run.
    pub arms: Vec<(usize, bool)>,
    pub kind: SqlKind,
    /// The table the statement is about: the one it writes, or the first it
    /// reads.
    pub table: Option<String>,
    /// Every table it names as its source or target; not one the program
    /// does not declare (`sqlite_master`), nor a `WITH` query.
    pub tables: Vec<String>,
    /// Another source stands beside `table`: a condition on `table` alone
    /// does not say how many rows come back.
    pub joined: bool,
    /// One row comes back however many match (`count(*)`), or the statement
    /// says which comes first (ORDER BY).
    pub chosen: bool,
    /// Every column it names, with the tables it may be a column of.
    pub columns: Vec<(Vec<String>, String)>,
    /// Projected columns for SELECT (empty when `*`).
    pub select_cols: Vec<String>,
    pub star: bool,
    pub insert_cols: Vec<String>,
    pub set_cols: Vec<(String, SetVal)>,
    /// AND-connected equality filters.
    pub where_eq: Vec<(String, Rhs)>,
    /// Its other filters, as the statement says them, each with the term a
    /// rule of the table can hold it as, when one can.
    pub where_more: Vec<(String, Option<Term>)>,
    /// One for each `?`, in order of appearance: the column of `table` it is
    /// compared with or written to, when it is one.
    pub slots: Vec<Option<String>>,
    /// Literal kinds of the Crow-side params array, when it is an array
    /// literal and the statement's parameters are `?`s.
    pub params: Option<Vec<ParamLit>>,
    /// Variable the result was assigned to (`x = query[...]`).
    pub result_var: Option<String>,
    /// SQL string contains backtick interpolation.
    pub interpolated: bool,
    /// SQL failed to parse (reported nowhere yet — future lint).
    pub unparsed: bool,
}

#[derive(Debug, Default)]
pub struct Facts {
    pub calls: Vec<SqlCall>,
    /// Names of functions passed to transact[…] — their writes are transactional.
    pub transact_fns: BTreeSet<String>,
    /// Where the walk stands: the arms around it, how many `if`s it met,
    /// and how many loops it is in.
    arms: Vec<(usize, bool)>,
    ifs: usize,
    loops: usize,
}

pub fn collect(stmts: &[Stmt]) -> Facts {
    let mut facts = Facts::default();
    walk_stmts(stmts, None, &mut 0, &mut facts);
    facts
}

/// Whether a block hands back what follows it: its last statement returns.
fn returns(body: &[Stmt]) -> bool {
    matches!(body.iter().rev().find(|s| !matches!(s, Stmt::Line(_))), Some(Stmt::Return(_)))
}

fn walk_stmts(stmts: &[Stmt], func: Option<&str>, line: &mut usize, facts: &mut Facts) {
    let outer = facts.arms.len();
    for stmt in stmts {
        match stmt {
            Stmt::Line(n) => *line = *n,
            Stmt::Assign { name, value } => {
                walk_expr(value, func, *line, Some(name), facts);
            }
            Stmt::MultiAssign { values, .. } => {
                for v in values {
                    walk_expr(v, func, *line, None, facts);
                }
            }
            Stmt::FnDecl { name, body, .. } => {
                let mut fn_line = *line;
                let around = (std::mem::take(&mut facts.arms), std::mem::take(&mut facts.loops));
                walk_stmts(body, Some(name), &mut fn_line, facts);
                (facts.arms, facts.loops) = around;
            }
            Stmt::Return(Some(e)) => walk_expr(e, func, *line, None, facts),
            Stmt::Return(None) => {}
            Stmt::ExprStmt(e) => walk_expr(e, func, *line, None, facts),
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => {
                walk_expr(condition, func, *line, None, facts);
                if facts.loops > 0 {
                    // (a loop may take one arm and then the other)
                    walk_stmts(then_body, func, line, facts);
                    if let Some(eb) = else_body {
                        walk_stmts(eb, func, line, facts);
                    }
                    continue;
                }
                facts.ifs += 1;
                let this = facts.ifs;
                facts.arms.push((this, true));
                walk_stmts(then_body, func, line, facts);
                facts.arms.pop();
                facts.arms.push((this, false));
                if let Some(eb) = else_body {
                    walk_stmts(eb, func, line, facts);
                }
                // (what follows an arm that returns runs only when the other
                // was taken)
                match (returns(then_body), else_body.as_ref().is_some_and(|eb| returns(eb))) {
                    (true, _) => {}
                    (false, true) => *facts.arms.last_mut().expect("pushed above") = (this, true),
                    (false, false) => {
                        facts.arms.pop();
                    }
                }
            }
            Stmt::For { iter, body, .. } => {
                walk_expr(iter, func, *line, None, facts);
                facts.loops += 1;
                walk_stmts(body, func, line, facts);
                facts.loops -= 1;
            }
            Stmt::While { condition, body } => {
                walk_expr(condition, func, *line, None, facts);
                facts.loops += 1;
                walk_stmts(body, func, line, facts);
                facts.loops -= 1;
            }
            Stmt::FieldAssign { object, value, .. } => {
                walk_expr(object, func, *line, None, facts);
                walk_expr(value, func, *line, None, facts);
            }
            Stmt::IndexAssign {
                object,
                index,
                value,
            } => {
                walk_expr(object, func, *line, None, facts);
                walk_expr(index, func, *line, None, facts);
                walk_expr(value, func, *line, None, facts);
            }
            _ => {}
        }
    }
    facts.arms.truncate(outer);
}

fn walk_expr(
    expr: &Expr,
    func: Option<&str>,
    line: usize,
    assign_to: Option<&str>,
    facts: &mut Facts,
) {
    match expr {
        Expr::Call { callee, args } => {
            if let Some(name) = call_name(callee) {
                if name == "query" {
                    if let Some(Expr::Str(sql_text)) = args.get(1) {
                        let mut call = analyze_call(
                            sql_text,
                            args.get(2),
                            line,
                            func,
                            assign_to,
                        );
                        call.arms = facts.arms.clone();
                        match args.first() {
                            Some(Expr::Ident(cv)) => call.conn_var = Some(cv.clone()),
                            // another part's connection, as this file spells it
                            Some(Expr::FieldAccess { object, field }) => {
                                if let Expr::Ident(m) = object.as_ref() {
                                    call.conn_var = Some(format!("{}.{}", m, field));
                                }
                            }
                            _ => {}
                        }
                        facts.calls.push(call);
                    }
                } else if name == "transact" {
                    if let Some(Expr::Ident(fn_name)) = args.get(1) {
                        facts.transact_fns.insert(fn_name.clone());
                    }
                }
            }
            walk_expr(callee, func, line, None, facts);
            for a in args {
                walk_expr(a, func, line, None, facts);
            }
        }
        Expr::BinOp { left, right, .. } => {
            walk_expr(left, func, line, None, facts);
            walk_expr(right, func, line, None, facts);
        }
        Expr::UnaryOp { expr, .. } => walk_expr(expr, func, line, None, facts),
        Expr::FieldAccess { object, .. } => walk_expr(object, func, line, None, facts),
        Expr::Array(items) => {
            for i in items {
                walk_expr(i, func, line, None, facts);
            }
        }
        Expr::Map(pairs) => {
            for (k, v) in pairs {
                walk_expr(k, func, line, None, facts);
                walk_expr(v, func, line, None, facts);
            }
        }
        Expr::Named { value, .. } => walk_expr(value, func, line, None, facts),
        Expr::ForExpr { iter, body, .. } => {
            walk_expr(iter, func, line, None, facts);
            let mut l = line;
            facts.loops += 1;
            walk_stmts(body, func, &mut l, facts);
            facts.loops -= 1;
        }
        _ => {}
    }
}

/// A call's name, bare or module-qualified (`query`, `db.query`).
fn call_name(callee: &Expr) -> Option<&str> {
    match callee {
        Expr::Ident(n) => Some(n.as_str()),
        Expr::FieldAccess { object, field } => match object.as_ref() {
            Expr::Ident(m) if m == "db" => Some(field.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn analyze_call(
    sql_text: &str,
    params_arg: Option<&Expr>,
    line: usize,
    func: Option<&str>,
    assign_to: Option<&str>,
) -> SqlCall {
    let mut call = SqlCall {
        line,
        conn_var: None,
        func: func.map(|f| f.to_string()),
        arms: vec![],
        kind: SqlKind::Other,
        table: None,
        tables: vec![],
        joined: false,
        chosen: false,
        columns: vec![],
        select_cols: vec![],
        star: false,
        insert_cols: vec![],
        set_cols: vec![],
        where_eq: vec![],
        where_more: vec![],
        slots: vec![],
        params: None,
        result_var: assign_to.map(|s| s.to_string()),
        interpolated: sql_text.contains('`'),
        unparsed: false,
    };

    // (a list the program worked out is as long as it is: nothing is said
    // of it)
    call.params = params_arg.and_then(|p| match p {
        Expr::Array(items) => Some(
            items
                .iter()
                .map(|i| match i {
                    Expr::Int(n) => ParamLit::Int(*n),
                    Expr::Float(f) => ParamLit::Float(*f),
                    Expr::Str(s) => ParamLit::Str(s.clone()),
                    Expr::Bool(b) => ParamLit::Bool(*b),
                    Expr::Ident(v) => ParamLit::Var(Some(v.clone())),
                    _ => ParamLit::Var(None),
                })
                .collect(),
        ),
        _ => None,
    });

    if call.interpolated {
        // Interpolated SQL text is not statically parseable — the injection
        // hazard itself is reported; skip structural analysis.
        return call;
    }

    let dialect = SQLiteDialect {};
    let Ok(tokens) = Tokenizer::new(&dialect, sql_text).tokenize_with_location() else {
        call.unparsed = true;
        return call;
    };
    let marks: Vec<(String, Location)> = tokens
        .iter()
        .filter_map(|t| match &t.token {
            Token::Placeholder(p) => Some((p.clone(), t.span.start)),
            _ => None,
        })
        .collect();
    if marks.iter().any(|(p, _)| p != "?") {
        // (`?1` twice is one parameter)
        call.params = None;
    }
    call.slots = vec![None; marks.len()];
    let parsed = match SqlParser::new(&dialect).with_tokens_with_locations(tokens).parse_statements() {
        Ok(stmts) if !stmts.is_empty() => stmts,
        _ => {
            call.unparsed = true;
            return call;
        }
    };
    let mut reading = Reading { call: &mut call, marks: marks.into_iter().map(|(_, at)| at).collect(), queries: vec![], sources: vec![], aliases: vec![] };
    reading.statement(&parsed[0]);
    call
}

/// A statement as it is read.
struct Reading<'a> {
    call: &'a mut SqlCall,
    /// Where each `?` stands, in order.
    marks: Vec<Location>,
    /// The names its `WITH` gives.
    queries: Vec<String>,
    /// What it reads or writes, each by the name the statement calls it, and
    /// the table it is; None for what is no table of the program's schema.
    sources: Vec<(String, Option<String>)>,
    /// The names its select list gives (`count(*) AS n`).
    aliases: Vec<String>,
}

impl Reading<'_> {
    fn statement(&mut self, stmt: &sql::Statement) {
        match stmt {
            sql::Statement::Query(q) => {
                self.queries.extend(q.with.iter().flat_map(|w| w.cte_tables.iter().map(|c| c.alias.name.value.to_lowercase())));
                match q.body.as_ref() {
                    // (`WITH … INSERT INTO …`)
                    sql::SetExpr::Insert(s) | sql::SetExpr::Update(s) | sql::SetExpr::Delete(s) => self.statement(s),
                    sql::SetExpr::Select(sel) => {
                        self.call.kind = SqlKind::Select;
                        self.call.chosen = q.order_by.is_some() || one_row(sel);
                        self.select(sel);
                    }
                    _ => self.call.kind = SqlKind::Select,
                }
            }
            sql::Statement::Insert(ins) => {
                self.call.kind = SqlKind::Insert;
                if let sql::TableObject::TableName(name) = &ins.table {
                    self.sources.push(self.named_table(name, None));
                }
                self.sourced();
                self.call.insert_cols = ins.columns.iter().filter_map(|c| object_name_text(c.to_string())).collect();
                for col in self.call.insert_cols.clone() {
                    self.column(None, &col);
                }
                if let Some(src) = &ins.source
                    && let sql::SetExpr::Values(vals) = src.body.as_ref()
                {
                    for row in &vals.rows {
                        for (i, v) in row.iter().enumerate() {
                            let col = self.call.insert_cols.get(i).cloned();
                            self.fill(v, col);
                        }
                    }
                }
            }
            sql::Statement::Update(upd) => {
                self.call.kind = SqlKind::Update;
                self.tables(std::slice::from_ref(&upd.table));
                if let Some(sql::UpdateTableFromKind::BeforeSet(from) | sql::UpdateTableFromKind::AfterSet(from)) = &upd.from {
                    self.tables(from);
                }
                self.sourced();
                for a in &upd.assignments {
                    // (the column set is the table's, whatever else is read)
                    let Some(col) = assignment_col(a) else { continue };
                    if let Some(t) = self.call.table.clone() {
                        self.note(vec![t], &col);
                    }
                    let set = if let Some(n) = self.number(&a.value) {
                        self.call.slots[n] = Some(col.clone());
                        SetVal::Placeholder(n)
                    } else if let Some(lit) = literal_text(&a.value) {
                        SetVal::Constant(lit)
                    } else if let Some(by) = moved_by(&a.value, &col) {
                        self.fill(by, Some(col.clone()));
                        SetVal::SelfArith
                    } else {
                        SetVal::Expr
                    };
                    self.call.set_cols.push((col, set));
                }
                if let Some(w) = &upd.selection {
                    self.filter(w);
                }
            }
            sql::Statement::Delete(del) => {
                self.call.kind = SqlKind::Delete;
                let (sql::FromTable::WithFromKeyword(tables) | sql::FromTable::WithoutKeyword(tables)) = &del.from;
                self.tables(tables);
                if let Some(using) = &del.using {
                    self.tables(using);
                }
                self.sourced();
                if let Some(w) = &del.selection {
                    self.filter(w);
                }
            }
            _ => {}
        }
    }

    fn select(&mut self, sel: &sql::Select) {
        self.tables(&sel.from);
        self.sourced();
        for item in &sel.projection {
            match item {
                sql::SelectItem::UnnamedExpr(e) => {
                    let own = self.named(e);
                    self.call.select_cols.extend(own);
                }
                sql::SelectItem::ExprWithAlias { expr, .. } => {
                    let own = self.named(expr);
                    self.call.select_cols.extend(own);
                }
                sql::SelectItem::Wildcard(_) | sql::SelectItem::QualifiedWildcard(..) => self.call.star = true,
                _ => {}
            }
        }
        // (after the list, whose own names it does not see)
        self.aliases = sel
            .projection
            .iter()
            .filter_map(|item| match item {
                sql::SelectItem::ExprWithAlias { alias, .. } => Some(alias.value.to_lowercase()),
                _ => None,
            })
            .collect();
        if let Some(w) = &sel.selection {
            self.filter(w);
        }
    }

    /// The tables of a FROM, their joins' with them.
    fn tables(&mut self, from: &[sql::TableWithJoins]) {
        for t in from {
            for relation in std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)) {
                let source = match relation {
                    sql::TableFactor::Table { name, alias, args: None, .. } => self.named_table(name, alias.as_ref()),
                    // a subquery, or a function's rows
                    _ => (String::new(), None),
                };
                self.sources.push(source);
            }
        }
    }

    /// A name in a FROM: what the statement calls it, and the table it is.
    /// One of a schema other than the program's own, one the database keeps
    /// for itself and one of the `WITH`'s are none.
    fn named_table(&self, name: &sql::ObjectName, alias: Option<&sql::TableAlias>) -> (String, Option<String>) {
        let parts: Vec<String> = name.0.iter().filter_map(|p| p.as_ident()).map(|i| i.value.to_lowercase()).collect();
        let table = parts.last().cloned().unwrap_or_default();
        let ours = match parts.len() {
            1 => !self.queries.contains(&table) && !table.starts_with("sqlite_") && !table.starts_with("pg_"),
            2 => parts[0] == "main" || parts[0] == "public",
            _ => false,
        };
        (alias.map(|a| a.name.value.to_lowercase()).unwrap_or_else(|| table.clone()), ours.then_some(table))
    }

    /// The sources are all known: what the call says of them.
    fn sourced(&mut self) {
        self.call.table = self.sources.first().and_then(|(_, t)| t.clone());
        self.call.joined = self.sources.len() > 1;
        for t in self.sources.iter().filter_map(|(_, t)| t.as_ref()) {
            if !self.call.tables.contains(t) {
                self.call.tables.push(t.clone());
            }
        }
    }

    /// The tables a column may be of, or None when that cannot be told: a
    /// source that is no table may have it, and so may the select list.
    fn column_of(&self, qualifier: Option<&str>, col: &str) -> Option<Vec<String>> {
        if qualifier.is_none() && self.aliases.iter().any(|a| a == col) {
            return None;
        }
        let of: Option<Vec<String>> = self.sources.iter().filter(|(name, _)| qualifier.is_none_or(|q| q == name)).map(|(_, t)| t.clone()).collect();
        of.filter(|of| !of.is_empty())
    }

    /// A column the statement names: noted, and its name when it is the
    /// call's own table's and no other's.
    fn column(&mut self, qualifier: Option<&str>, col: &str) -> Option<String> {
        let of = self.column_of(qualifier, col)?;
        let own = of.len() == 1 && of.first() == self.call.table.as_ref();
        self.note(of, col);
        own.then(|| col.to_string())
    }

    fn note(&mut self, of: Vec<String>, col: &str) {
        let named = (of, col.to_string());
        if !self.call.columns.contains(&named) {
            self.call.columns.push(named);
        }
    }

    fn named(&mut self, e: &sql::Expr) -> Option<String> {
        let col = ident_of(e)?;
        self.column(qualifier_of(e).as_deref(), &col)
    }

    /// Which parameter an expression is, when it is a `?`.
    fn number(&self, e: &sql::Expr) -> Option<usize> {
        match e {
            sql::Expr::Value(v) if matches!(&v.value, sql::Value::Placeholder(_)) => self.marks.iter().position(|at| *at == v.span.start),
            _ => None,
        }
    }

    /// The column a `?` stands for.
    fn fill(&mut self, e: &sql::Expr, col: Option<String>) {
        if let Some(n) = self.number(e) {
            self.call.slots[n] = col;
        }
    }

    fn filter(&mut self, e: &sql::Expr) {
        match e {
            sql::Expr::Nested(inner) => self.filter(inner),
            sql::Expr::BinaryOp { left, op: sql::BinaryOperator::And, right } => {
                self.filter(left);
                self.filter(right);
            }
            sql::Expr::BinaryOp { left, op, right } => {
                // (`? = col` is `col = ?`)
                let (left, right) = if ident_of(left).is_none() { (right, left) } else { (left, right) };
                let own = self.named(left);
                self.fill(right, own.clone());
                match own {
                    Some(col) if *op == sql::BinaryOperator::Eq => {
                        let rhs = match (self.number(right), literal_text(right)) {
                            (Some(n), _) => Rhs::Placeholder(n),
                            (None, Some(lit)) => Rhs::Literal(lit),
                            (None, None) => Rhs::Expr,
                        };
                        self.call.where_eq.push((col, rhs));
                    }
                    _ => self.more(e),
                }
            }
            _ => self.more(e),
        }
    }

    /// A filter that is no equality of the table's own.
    fn more(&mut self, e: &sql::Expr) {
        let held = if self.call.joined { None } else { term(e) };
        self.call.where_more.push((e.to_string(), held));
    }
}

/// Whether a SELECT answers one row however many match: aggregates alone,
/// and no GROUP BY.
fn one_row(sel: &sql::Select) -> bool {
    let whole = matches!(&sel.group_by, sql::GroupByExpr::Expressions(by, _) if by.is_empty());
    let one = |e: &sql::Expr| match e {
        sql::Expr::Function(f) => f.over.is_none() && matches!(f.name.to_string().to_lowercase().as_str(), "count" | "sum" | "total" | "avg" | "max" | "min" | "group_concat" | "string_agg" | "array_agg" | "json_group_array" | "json_agg" | "jsonb_agg" | "bool_and" | "bool_or"),
        _ => false,
    };
    // (`coalesce(sum(qty), 0)`)
    let answers = |e: &sql::Expr| {
        one(e)
            || matches!(e, sql::Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("coalesce")
                && matches!(&f.args, sql::FunctionArguments::List(l) if matches!(l.args.first(), Some(sql::FunctionArg::Unnamed(sql::FunctionArgExpr::Expr(first))) if one(first))))
    };
    whole
        && !sel.projection.is_empty()
        && sel.projection.iter().all(|item| match item {
            sql::SelectItem::UnnamedExpr(e) | sql::SelectItem::ExprWithAlias { expr: e, .. } => answers(bare(e)),
            _ => false,
        })
}

/// What a column is moved by, where it is set to itself and that much more
/// or less: the `?` of `balance = balance + ?`.
fn moved_by<'e>(e: &'e sql::Expr, col: &str) -> Option<&'e sql::Expr> {
    match e {
        sql::Expr::BinaryOp { left, op: sql::BinaryOperator::Plus | sql::BinaryOperator::Minus, right }
            if ident_of(left).as_deref() == Some(col) && (is_placeholder(right) || literal_text(right).is_some()) =>
        {
            Some(right)
        }
        _ => None,
    }
}

fn ident_of(e: &sql::Expr) -> Option<String> {
    match e {
        sql::Expr::Identifier(i) => Some(i.value.to_lowercase()),
        sql::Expr::CompoundIdentifier(parts) => {
            parts.last().map(|i| i.value.to_lowercase())
        }
        sql::Expr::Nested(inner) => ident_of(inner),
        _ => None,
    }
}

/// The name a column is written after: `n` in `n.title`.
fn qualifier_of(e: &sql::Expr) -> Option<String> {
    match e {
        sql::Expr::CompoundIdentifier(parts) => parts.iter().rev().nth(1).map(|i| i.value.to_lowercase()),
        sql::Expr::Nested(inner) => qualifier_of(inner),
        _ => None,
    }
}

fn is_placeholder(e: &sql::Expr) -> bool {
    matches!(
        e,
        sql::Expr::Value(v) if matches!(&v.value, sql::Value::Placeholder(_))
    )
}

/// A literal as SQL writes it. Its case is its own: the rule a fix writes
/// is held to the rows as they are.
fn literal_text(e: &sql::Expr) -> Option<String> {
    match e {
        sql::Expr::Value(v) => match &v.value {
            sql::Value::SingleQuotedString(s) => Some(text_in_sql(s)),
            sql::Value::Number(n, _) => Some(n.clone()),
            sql::Value::Boolean(b) => Some(if *b { "TRUE" } else { "FALSE" }.to_string()),
            _ => None,
        },
        sql::Expr::UnaryOp { op: sql::UnaryOperator::Minus, expr } => match expr.as_ref() {
            sql::Expr::Value(v) if matches!(&v.value, sql::Value::Number(..)) => Some(format!("-{}", literal_text(expr)?)),
            _ => None,
        },
        _ => None,
    }
}

fn assignment_col(a: &sql::Assignment) -> Option<String> {
    match &a.target {
        sql::AssignmentTarget::ColumnName(name) => object_name_text(name.to_string()),
        _ => None,
    }
}

fn object_name_text(s: String) -> Option<String> {
    s.rsplit('.')
        .next()
        .map(|p| p.trim_matches('"').trim_matches('`').to_lowercase())
}
