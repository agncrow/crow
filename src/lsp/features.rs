/// Editor features answered from an Analysis: completion, hover,
/// go-to-definition, document symbols. All are pure functions over
/// (analysis, position) so they test without any protocol machinery.

use crate::ast::Stmt;
use crate::token::{SpannedToken, Token};
use crate::type_infer::Ty;
use lsp_types::{
    CompletionItem, CompletionItemKind, DocumentSymbol, Location, Position, Range, SymbolKind,
    Uri,
};

use super::analysis::Analysis;
use super::wire;

use crate::lexer::KEYWORDS;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub fn completions(a: &Analysis) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for (inlined, sig) in &a.ctx.functions {
        // Function completion inserts the full call with every parameter as
        // a tab-stopped placeholder — tab through to accept the names
        // (which resolve when same-named facts are in scope: the threading
        // idiom typed for you), or type over any slot. The committed code
        // is always the fully explicit call. A part's function is offered
        // as the program calls it (`greet.loud`), never as it is inlined
        // (`greet·loud`, which no program can write), and its parameters
        // by their names in the part (`x`, not the renamed `x__greet·`).
        let name = &crate::as_the_program_writes(inlined);
        if seen.insert(name.to_string()) {
            let insert = if sig.params.is_empty() {
                format!("{}[]", name)
            } else {
                let slots: Vec<String> = sig
                    .params
                    .iter()
                    .enumerate()
                    .map(|(i, (p, _))| format!("${{{}:{}}}", i + 1, crate::as_the_program_writes(p)))
                    .collect();
                format!("{}[{}]", name, slots.join(", "))
            };
            items.push(CompletionItem {
                label: name.to_string(),
                kind: Some(CompletionItemKind::FUNCTION),
                detail: Some(fn_signature(name, sig)),
                insert_text: Some(insert),
                insert_text_format: Some(lsp_types::InsertTextFormat::SNIPPET),
                ..Default::default()
            });
        }
    }
    let mut push = |label: &str, kind: CompletionItemKind, detail: Option<String>,
                    items: &mut Vec<CompletionItem>| {
        if seen.insert(label.to_string()) {
            items.push(CompletionItem {
                label: label.to_string(),
                kind: Some(kind),
                detail,
                ..Default::default()
            });
        }
    };

    for (inlined, s) in &a.ctx.structs {
        let name = &crate::as_the_program_writes(inlined);
        push(name, CompletionItemKind::STRUCT, Some(struct_detail(name, s)), &mut items);
    }
    for (name, ty) in &a.ctx.vars {
        push(
            &crate::as_the_program_writes(name),
            CompletionItemKind::VARIABLE,
            Some(type_name(ty)),
            &mut items,
        );
    }
    for b in crate::lower_ir::BUILTINS.iter() {
        // the rows behind `x in xs` and `key in m` are written as the operator
        if matches!(*b, "contains" | "has") {
            continue;
        }
        push(b, CompletionItemKind::FUNCTION, Some("builtin".into()), &mut items);
    }
    for k in KEYWORDS {
        push(k, CompletionItemKind::KEYWORD, None, &mut items);
    }
    items
}

pub fn hover(a: &Analysis, pos: Position) -> Option<String> {
    let word = ident_at(a, pos)?;
    if let Some(sig) = a.ctx.functions.get(&word) {
        let kind = if a.ctx.views.contains(&word) { "view" } else { "fn" };
        return Some(format!(
            "{} — {}",
            fn_signature(&word, sig).replacen("fn ", &format!("{} ", kind), 1),
            "defined in this file"
        ));
    }
    if let Some(s) = a.ctx.structs.get(&word) {
        return Some(struct_detail(&word, s));
    }
    if let Some(ty) = a.ctx.vars.get(&word) {
        return Some(format!("{}: {}", word, type_name(ty)));
    }
    if crate::lower_ir::BUILTINS.contains(&word.as_str()) {
        return Some(format!("{} — builtin", word));
    }
    None
}

/// What the cursor is on: a name, a part's name qualified by the part
/// (`calc.total`), or the part's name itself (`calc` in `calc.total`).
#[derive(Debug, PartialEq)]
enum Named {
    Plain(String),
    Qualified(String, String),
    Module(String),
}

/// The document's tokens with those of the code its texts hold, each where
/// it stands: `'all `total`'` reads `total`, and `df.lag_`k`` reads `k`. A
/// piece's tokens come between two of the token that holds them, so none is
/// taken with what stands beside it.
fn spelled(text: &str, tokens: &[SpannedToken]) -> Vec<SpannedToken> {
    let mut lines: Vec<Vec<char>> = Vec::new();
    let mut out = Vec::with_capacity(tokens.len());
    for t in tokens {
        out.push(t.clone());
        let pieces = match &t.token {
            Token::Str(s) if s.contains('`') => {
                if lines.is_empty() {
                    lines = text.split('\n').map(|l| l.chars().collect()).collect();
                }
                super::semantic::pieces_at(&lines, t.line, t.col)
            }
            Token::Ident(n) if n.contains('`') => {
                let mut col = t.col;
                let mut pieces = Vec::new();
                for (k, part) in n.split('`').enumerate() {
                    if k % 2 == 1 {
                        pieces.push((t.line, col, part.to_string()));
                    }
                    col += part.chars().count() + 1;
                }
                pieces
            }
            _ => continue,
        };
        for (line, col, code) in pieces {
            for mut p in crate::lexer::Lexer::new(&code).tokenize().unwrap_or_default() {
                if !matches!(p.token, Token::Newline | Token::Indent | Token::Dedent | Token::Eof) {
                    (p.line, p.col) = if p.line == 1 { (line, col + p.col - 1) } else { (line + p.line - 1, p.col) };
                    out.push(p);
                }
            }
            out.push(t.clone());
        }
    }
    out
}

/// The index of the identifier at the cursor.
fn token_at(toks: &[SpannedToken], pos: Position) -> Option<usize> {
    let line = pos.line as usize + 1;
    let ch = pos.character as usize + 1;
    toks.iter().position(|t| {
        t.line == line && matches!(&t.token, Token::Ident(name) if !name.contains('`') && ch >= t.col && ch <= t.col + name.chars().count())
    })
}

fn named_at(a: &Analysis, toks: &[SpannedToken], pos: Position) -> Option<Named> {
    let i = token_at(toks, pos)?;
    let Token::Ident(name) = &toks[i].token else { return None };
    let ident = |j: usize| match toks.get(j).map(|t| &t.token) {
        Some(Token::Ident(n)) => Some(n.clone()),
        _ => None,
    };
    let dot = |j: usize| matches!(toks.get(j).map(|t| &t.token), Some(Token::Dot));
    if i >= 2 && dot(i - 1) {
        if let Some(m) = ident(i - 2) {
            if a.parts.contains_key(&m) {
                return Some(Named::Qualified(m, name.clone()));
            }
        }
    }
    if dot(i + 1) && a.parts.contains_key(name) {
        return Some(Named::Module(name.clone()));
    }
    Some(Named::Plain(name.clone()))
}

/// What a name is where a document writes it.
#[derive(Debug, PartialEq)]
enum Role<'a> {
    /// a name declared, given a value (`sets`) or read
    Plain { sets: bool },
    /// a field, a struct's or a value's, or a part's name: after a dot,
    /// with the name before the dot
    Member(Option<&'a str>),
    /// a named argument's key: the function called, and the part's name it
    /// is called by (`calc.scaled[rate = 4]`)
    Key { part: Option<&'a str>, of: &'a str },
}

struct Written<'a> {
    name: &'a str,
    at: &'a SpannedToken,
    role: Role<'a>,
}

fn written(toks: &[SpannedToken]) -> Vec<Written<'_>> {
    let tok = |i: usize, back: usize| i.checked_sub(back).map(|k| &toks[k].token);
    let ident = |t: Option<&'_ Token>| -> bool { matches!(t, Some(Token::Ident(_))) };
    let name = |i: usize, back: usize| match i.checked_sub(back).map(|k| &toks[k].token) {
        Some(Token::Ident(n)) => Some(n.as_str()),
        _ => None,
    };
    let mut out = Vec::new();
    // each bracket open: the function it calls, by its part's name and its own
    let mut open: Vec<Option<(Option<&str>, &str)>> = Vec::new();
    // on a `struct`'s or a `use`'s line
    let (mut fields, mut path) = (false, false);
    for (i, t) in toks.iter().enumerate() {
        match &t.token {
            Token::Struct => fields = true,
            Token::Use => path = true,
            Token::Newline if open.is_empty() => (fields, path) = (false, false),
            Token::LBracket => {
                let dotted = matches!(tok(i, 2), Some(Token::Dot));
                open.push(name(i, 1).filter(|_| !dotted || ident(tok(i, 3))).map(|of| (if dotted { name(i, 3) } else { None }, of)));
            }
            Token::LParen => open.push(None),
            Token::RBracket | Token::RParen => {
                open.pop();
            }
            Token::Ident(n) => {
                let (prev, next) = (tok(i, 1), toks.get(i + 1).map(|t| &t.token));
                let role = if matches!(prev, Some(Token::Dot)) {
                    Role::Member(name(i, 2))
                } else if path || (fields && !open.is_empty()) {
                    Role::Member(None)
                } else if !open.is_empty() && matches!(next, Some(Token::Assign)) && matches!(prev, Some(Token::LBracket | Token::Comma)) {
                    let (part, of) = open.last().copied().flatten().unwrap_or((None, ""));
                    Role::Key { part, of }
                } else {
                    let listed = matches!(next, Some(Token::Assign | Token::Comma)) || matches!(prev, Some(Token::Comma));
                    Role::Plain { sets: matches!(prev, Some(Token::For)) || (open.is_empty() && listed) }
                };
                out.push(Written { name: n, at: t, role });
            }
            _ => {}
        }
    }
    out
}

/// A top-level declaration with lines of its own: its name, its parameters,
/// and its lines, from 1, to the one past its last.
#[derive(Clone, Debug)]
struct Decl {
    name: String,
    params: Vec<String>,
    from: usize,
    to: usize,
}

/// The document's declarations, and the names its top level declares, each
/// with the line that first does: its functions, views, structs,
/// derivations, variables and facts. A declaration runs to the next
/// statement at column 1: a comment at the margin, or a text's own line
/// there, is no statement.
fn top_level(tokens: &[SpannedToken]) -> (Vec<Decl>, BTreeMap<String, usize>) {
    let (mut decls, mut names) = (Vec::<Decl>::new(), BTreeMap::new());
    let (mut depth, mut running) = (0usize, false);
    let ident = |k: usize| match tokens.get(k).map(|t| &t.token) {
        Some(Token::Ident(n)) => Some(n.clone()),
        _ => None,
    };
    for (i, t) in tokens.iter().enumerate() {
        if matches!(t.token, Token::Newline | Token::Indent | Token::Dedent | Token::Eof) {
            continue;
        }
        let opens = super::semantic::opens_decl(tokens, i);
        if t.col == 1 && (depth == 0 || opens) {
            depth = 0;
            if running && let Some(d) = decls.last_mut() {
                d.to = t.line;
            }
            running = opens && !matches!(t.token, Token::Use);
            if running {
                let name = ident(i + 1);
                let bracket = i + 1 + usize::from(name.is_some());
                let mut params = Vec::new();
                if !matches!(t.token, Token::Struct | Token::Derive) && matches!(tokens.get(bracket).map(|t| &t.token), Some(Token::LBracket)) {
                    for k in bracket + 1..tokens.len() {
                        match &tokens[k].token {
                            Token::RBracket => break,
                            Token::Ident(p) if matches!(tokens[k - 1].token, Token::LBracket | Token::Comma) => params.push(p.clone()),
                            _ => {}
                        }
                    }
                }
                if let Some(n) = &name && !matches!(t.token, Token::Ident(_)) {
                    names.entry(n.clone()).or_insert(t.line);
                }
                decls.push(Decl { name: name.unwrap_or_default(), params, from: t.line, to: usize::MAX });
            } else {
                // `x = …`, `x, y = …`
                let mut listed = Vec::new();
                let mut k = i;
                while let Some(n) = ident(k) {
                    listed.push(n);
                    k += 2;
                    if !matches!(tokens.get(k - 1).map(|t| &t.token), Some(Token::Comma)) {
                        break;
                    }
                }
                if !listed.is_empty() && matches!(tokens.get(k - 1).map(|t| &t.token), Some(Token::Assign)) {
                    for n in listed {
                        names.entry(n).or_insert(t.line);
                    }
                }
            }
        }
        match t.token {
            Token::LBracket | Token::LParen => depth += 1,
            Token::RBracket | Token::RParen => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    (decls, names)
}

fn at_line(uri: Uri, line_1based: usize) -> Location {
    let line0 = line_1based.saturating_sub(1) as u32;
    Location {
        uri,
        range: Range {
            start: Position { line: line0, character: 0 },
            end: Position { line: line0, character: 0 },
        },
    }
}

/// Where a name is declared: in this file — in the declaration that holds
/// it, for a parameter or a local of its own, then at the top level — or,
/// qualified by a part (`calc.total`), in the part's file; the part's name
/// opens the part.
pub fn definition(a: &Analysis, pos: Position, uri: &Uri) -> Option<Location> {
    let file_uri = |file: &Path| wire::uri_of(&canonical(file));
    let toks = spelled(&a.source, &a.tokens);
    match named_at(a, &toks, pos)? {
        Named::Plain(word) => {
            let (decls, top) = top_level(&a.tokens);
            let line = pos.line as usize + 1;
            let inside = decls.iter().find(|d| (d.from..d.to).contains(&line));
            if let Some(d) = inside.filter(|d| d.params.contains(&word)) {
                return Some(at_line(uri.clone(), d.from));
            }
            if let Some(line) = top.get(&word) {
                return Some(at_line(uri.clone(), *line));
            }
            // (given its value by the same declaration, or by the top
            // level's own blocks)
            let same = |w: &Written| match inside {
                Some(d) => (d.from..d.to).contains(&w.at.line),
                None => !decls.iter().any(|d| (d.from..d.to).contains(&w.at.line)),
            };
            let first = written(&toks).into_iter().find(|w| w.name == word && w.role == Role::Plain { sets: true } && same(w))?;
            Some(at_line(uri.clone(), first.at.line))
        }
        Named::Module(m) => {
            let file = a.parts.get(&m)?;
            Some(at_line(file_uri(file)?, 1))
        }
        Named::Qualified(m, word) => {
            let file = a.parts.get(&m)?;
            let text = std::fs::read_to_string(file).ok()?;
            let tokens = crate::lexer::Lexer::new(&text).tokenize().ok()?;
            Some(at_line(file_uri(file)?, *top_level(&tokens).1.get(&word)?))
        }
    }
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Every place the name at the cursor is read or written in this file,
/// its declaration included: a part's name qualified by the part only
/// where it is so qualified, a field (`x.name`) never for a plain name.
pub fn references(a: &Analysis, pos: Position, uri: &Uri) -> Vec<Location> {
    let toks = spelled(&a.source, &a.tokens);
    let Some(named) = named_at(a, &toks, pos) else { return Vec::new() };
    let ident = |j: usize| match toks.get(j).map(|t| &t.token) {
        Some(Token::Ident(n)) => Some(n.as_str()),
        _ => None,
    };
    let dot = |j: usize| matches!(toks.get(j).map(|t| &t.token), Some(Token::Dot));
    let mut out = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let Token::Ident(name) = &t.token else { continue };
        let hit = match &named {
            Named::Plain(w) => name == w && !(i >= 1 && dot(i - 1)),
            Named::Qualified(m, w) => name == w && i >= 2 && dot(i - 1) && ident(i - 2) == Some(m.as_str()),
            Named::Module(m) => name == m && dot(i + 1),
        };
        if hit {
            out.push(Location { uri: uri.clone(), range: token_range(&a.source, t, name) });
        }
    }
    out
}

pub fn document_symbols(a: &Analysis) -> Vec<DocumentSymbol> {
    let mut out = Vec::new();
    let mut line = 0usize;
    for stmt in &a.stmts {
        match stmt {
            Stmt::Line(n) => line = *n,
            // (a standard module's functions, inlined, are not the document's,
            // nor a part's declarations, inlined as `calc·total`: their lines
            // are the part's file's)
            Stmt::FnDecl { name, .. } if crate::modules::is_crow_fn(name) => {}
            Stmt::FnDecl { name, .. } | Stmt::StructDecl { name, .. } | Stmt::Assign { name, .. }
                if name.contains(crate::PART_JOIN) => {}
            Stmt::FnDecl { name, is_view, .. } => {
                out.push(symbol(
                    name,
                    if *is_view { SymbolKind::INTERFACE } else { SymbolKind::FUNCTION },
                    line,
                ));
            }
            Stmt::StructDecl { name, .. } => out.push(symbol(name, SymbolKind::STRUCT, line)),
            Stmt::Assign { name, .. } => out.push(symbol(name, SymbolKind::VARIABLE, line)),
            _ => {}
        }
    }
    out
}

fn symbol(name: &str, kind: SymbolKind, line_1based: usize) -> DocumentSymbol {
    let line0 = line_1based.saturating_sub(1) as u32;
    let range = Range {
        start: Position { line: line0, character: 0 },
        end: Position { line: line0, character: 0 },
    };
    #[allow(deprecated)]
    DocumentSymbol {
        name: name.to_string(),
        detail: None,
        kind,
        tags: None,
        deprecated: None,
        range,
        selection_range: range,
        children: None,
    }
}

/// The identifier token containing the cursor. LSP positions are 0-based;
/// token spans are 1-based (start column).
fn ident_at(a: &Analysis, pos: Position) -> Option<String> {
    let line = pos.line as usize + 1;
    let ch = pos.character as usize + 1;
    for t in &a.tokens {
        if t.line != line {
            continue;
        }
        if let Token::Ident(name) = &t.token {
            if ch >= t.col && ch <= t.col + name.chars().count() {
                return Some(name.clone());
            }
        }
    }
    None
}

fn fn_signature(name: &str, sig: &crate::type_infer::FnSig) -> String {
    let params: Vec<String> = sig
        .params
        .iter()
        .map(|(p, t)| format!("{}: {}", crate::as_the_program_writes(p), type_name(t)))
        .collect();
    format!(
        "fn {}[{}] -> {}",
        name,
        params.join(", "),
        type_name(&sig.return_type)
    )
}

fn struct_detail(name: &str, s: &crate::type_infer::StructSig) -> String {
    let fields: Vec<String> = s
        .fields
        .iter()
        .map(|(f, t)| format!("{}: {}", f, type_name(t)))
        .collect();
    format!("struct {} [{}]", name, fields.join(", "))
}

/// User-facing type names, matching the language's vocabulary.
pub fn type_name(ty: &Ty) -> String {
    match ty {
        Ty::Int => "int".into(),
        Ty::Float => "float".into(),
        Ty::Bool => "bool".into(),
        Ty::Str => "str".into(),
        Ty::List(inner) => format!("array of {}", type_name(inner)),
        Ty::Map(_, inner) => format!("map of {}", type_name(inner)),
        Ty::Record(name) | Ty::OptRecord(name) => name.clone(),
        Ty::Fn(params, ret) => format!(
            "fn[{}] -> {}",
            params.iter().map(type_name).collect::<Vec<_>>().join(", "),
            type_name(ret)
        ),
        Ty::Result(inner) => format!("result of {}", type_name(inner)),
        Ty::Json => "json".into(),
        Ty::Tensor(inner, _) => format!("tensor of {}", type_name(inner)),
        other => format!("{:?}", other).to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::analysis::analyze;

    const SRC: &str = "\
fn add[a, b]
    return a + b

total = add[2, 3]
name = 'crow'
";

    #[test]
    fn completions_include_user_fn_builtin_and_keyword() {
        let a = analyze(SRC, None, None, "t.co");
        let items = completions(&a);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"add"));
        assert!(labels.contains(&"log"));
        assert!(labels.contains(&"fn"));
    }

    #[test]
    fn hover_shows_inferred_fn_signature() {
        let a = analyze(SRC, None, None, "t.co");
        // cursor on "add" at line 4 (0-based 3), col 8 → inside `add[2, 3]`
        let h = hover(&a, Position { line: 3, character: 9 }).expect("hover");
        assert!(h.contains("fn add[a: int, b: int] -> int"), "got: {}", h);
    }

    #[test]
    fn hover_shows_var_type() {
        let a = analyze(SRC, None, None, "t.co");
        let h = hover(&a, Position { line: 4, character: 1 }).expect("hover");
        assert_eq!(h, "name: str");
    }

    #[test]
    fn definition_finds_fn_decl_line() {
        let a = analyze(SRC, None, None, "t.co");
        let uri: Uri = "file:///t.co".parse().unwrap();
        let loc = definition(&a, Position { line: 3, character: 9 }, &uri).expect("definition");
        assert_eq!(loc.range.start.line, 0);
    }

    #[test]
    fn symbols_outline_fns_and_vars() {
        let a = analyze(SRC, None, None, "t.co");
        let syms = document_symbols(&a);
        let names: Vec<&str> = syms.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"add"));
        assert!(names.contains(&"total"));
    }
}

/// Signature help: find the innermost unclosed call at the cursor and
/// report its signature with the active parameter (comma count since the
/// opening bracket). Answered from the last good analysis, like hover.
pub fn signature_help(a: &Analysis, line: u32, character: u32) -> Option<lsp_types::SignatureHelp> {
    let text = a.source.lines().nth(line as usize)?;
    let upto: String = text.chars().take(character as usize).collect();

    // Forward scan for the innermost unclosed '[', string-aware: brackets
    // inside 'string literals' are text, not structure.
    let mut opens: Vec<usize> = Vec::new();
    let mut in_str = false;
    for (i, c) in upto.char_indices() {
        match c {
            '\'' => in_str = !in_str,
            '[' if !in_str => opens.push(i),
            ']' if !in_str => {
                opens.pop();
            }
            _ => {}
        }
    }
    let open_idx = *opens.last()?;

    // The callee name directly before the bracket.
    let head = &upto[..open_idx];
    let name: String = head
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if name.is_empty() {
        return None;
    }
    let sig = a.ctx.functions.get(&name)?;

    // Active parameter: top-level commas between the bracket and the cursor.
    let inside = &upto[open_idx + 1..];
    let mut inner_depth = 0i32;
    let mut active = 0u32;
    let mut in_str = false;
    for c in inside.chars() {
        match c {
            '\'' => in_str = !in_str,
            '[' | '(' if !in_str => inner_depth += 1,
            ']' | ')' if !in_str => inner_depth -= 1,
            ',' if !in_str && inner_depth == 0 => active += 1,
            _ => {}
        }
    }

    let params: Vec<lsp_types::ParameterInformation> = sig
        .params
        .iter()
        .map(|(p, ty)| lsp_types::ParameterInformation {
            label: lsp_types::ParameterLabel::Simple(format!("{}: {}", crate::as_the_program_writes(p), type_name(ty))),
            documentation: None,
        })
        .collect();
    Some(lsp_types::SignatureHelp {
        signatures: vec![lsp_types::SignatureInformation {
            label: fn_signature(&name, sig),
            documentation: None,
            parameters: Some(params),
            active_parameter: Some(active),
        }],
        active_signature: Some(0),
        active_parameter: Some(active),
    })
}

#[cfg(test)]
mod param_fill_tests {
    use super::*;

    fn analyzed(src: &str) -> crate::lsp::analysis::Analysis {
        crate::lsp::analysis::analyze(src, None, None, "t.co")
    }

    #[test]
    fn definition_follows_a_part_qualified_name_into_its_file() {
        let dir = std::env::temp_dir().join(format!("crow_lsp_parts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("crowfile"), "name = 'parts'\n").unwrap();
        std::fs::write(dir.join("lib/calc.co"), "--- sums\n\nfn total[x]\n    return x * 2.0\n").unwrap();
        let src = "use lib.calc\nx = calc.total[2.0]\n";
        let a = crate::lsp::analysis::analyze(src, Some(&dir), None, "main.co");
        let here: Uri = "file:///tmp/main.co".parse().unwrap();
        // on `total` in `calc.total`: its declaration, line 3 of the part
        let loc = definition(&a, Position { line: 1, character: 11 }, &here).expect("found");
        assert!(loc.uri.as_str().ends_with("lib/calc.co"), "{:?}", loc.uri);
        assert_eq!(loc.range.start.line, 2);
        // on `calc`: the part's file itself
        let loc = definition(&a, Position { line: 1, character: 5 }, &here).expect("found");
        assert!(loc.uri.as_str().ends_with("lib/calc.co") && loc.range.start.line == 0, "{:?}", loc);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A part's function is offered as the program calls it, never as it
    /// is inlined (`calc·total`, which no program can write).
    #[test]
    fn a_parts_function_is_completed_as_the_program_calls_it() {
        let dir = std::env::temp_dir().join(format!("crow_lsp_part_completion_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("crowfile"), "name = 'parts'\n").unwrap();
        std::fs::write(dir.join("lib/calc.co"), "fn total[x]\n    return x * 2.0\n").unwrap();
        let a = crate::lsp::analysis::analyze("use lib.calc\nx = calc.total[2.0]\n", Some(&dir), None, "main.co");
        let items = completions(&a);
        let item = items.iter().find(|i| i.label == "calc.total").expect("offered");
        assert_eq!(item.insert_text.as_deref(), Some("calc.total[${1:x}]"));
        let detail = item.detail.as_deref().unwrap_or_default();
        assert!(detail.starts_with("fn calc.total[x: "), "{}", detail);
        assert!(!items.iter().any(|i| i.label.contains(crate::PART_JOIN)), "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The outline is the document's own declarations: a part's, inlined
    /// into the analysed program, are its file's.
    #[test]
    fn a_parts_declarations_are_not_in_the_documents_outline() {
        let dir = std::env::temp_dir().join(format!("crow_lsp_part_outline_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("crowfile"), "name = 'parts'\n").unwrap();
        std::fs::write(dir.join("lib/calc.co"), "struct Pair [a, b]\n\nrate = 2.0\n\nfn total[x]\n    return x * rate\n").unwrap();
        let a = crate::lsp::analysis::analyze("use lib.calc\n\nfn mine[y]\n    return y\n\nx = calc.total[mine[2.0]]\n", Some(&dir), None, "main.co");
        let names: Vec<String> = document_symbols(&a).into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["mine".to_string(), "x".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn references_are_the_names_occurrences_not_fields_of_that_name() {
        let a = analyzed("struct P [f]\nfn f[x]\n    return x\ny = f[1]\nz = f[2]\np = P[1]\nw = p.f\n");
        let here: Uri = "file:///tmp/t.co".parse().unwrap();
        let refs = references(&a, Position { line: 1, character: 3 }, &here);
        let lines: Vec<u32> = refs.iter().map(|l| l.range.start.line).collect();
        assert_eq!(lines, vec![0, 1, 3, 4], "{:?}", refs);
    }

    #[test]
    fn function_completion_is_a_tabbed_snippet() {
        let a = analyzed("fn clock_at[base, anchor, speed, live, w_end]\n    return base\nx = clock_at[1.0, 2.0, 3.0, true, 4.0]\n");
        let items = completions(&a);
        let item = items.iter().find(|i| i.label == "clock_at").unwrap();
        assert_eq!(
            item.insert_text.as_deref(),
            Some("clock_at[${1:base}, ${2:anchor}, ${3:speed}, ${4:live}, ${5:w_end}]")
        );
        assert_eq!(item.insert_text_format, Some(lsp_types::InsertTextFormat::SNIPPET));
    }

    #[test]
    fn signature_help_tracks_the_active_parameter() {
        let src = "fn clock_at[base, anchor, speed]\n    return base\nx = clock_at[1.0, 2.0, \n";
        let a = analyzed(src);
        // Cursor after the second comma on line 3 (0-based line 2)
        let h = signature_help(&a, 2, 23).unwrap();
        assert_eq!(h.active_parameter, Some(2));
        let sig = &h.signatures[0];
        assert!(sig.label.starts_with("fn clock_at["), "{}", sig.label);
        // Inside a string, brackets and commas must not confuse it
        let src2 = "fn f[a, b]\n    return a\nx = f['a,[b', \n";
        let a2 = analyzed(src2);
        let h2 = signature_help(&a2, 2, 16).unwrap();
        assert_eq!(h2.active_parameter, Some(1));
    }
}

/// Quick fixes for the diagnostics the client names: a slip's nearest name
/// put in its place (`undefined function 'lenn' — did you mean 'len'?`),
/// where the diagnostic points at the name written; and an import a
/// function needs (`mean[] is math's: add `use math``), added below the
/// document's last import.
pub fn code_actions(a: &Analysis, uri: &Uri, diagnostics: &[lsp_types::Diagnostic]) -> Vec<lsp_types::CodeActionOrCommand> {
    use lsp_types::{CodeAction, CodeActionKind, CodeActionOrCommand, TextEdit, WorkspaceEdit};
    let fix = |title: String, d: &lsp_types::Diagnostic, edits: Vec<TextEdit>| {
        CodeActionOrCommand::CodeAction(CodeAction {
            title,
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![d.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(std::collections::HashMap::from([(uri.clone(), edits)])), ..Default::default() }),
            is_preferred: Some(true),
            ..Default::default()
        })
    };
    // each diagnostic's fixes, read as `crow fix` reads them
    // (crate::diagnostic::fixes): one action per fix, its edits together
    let mut out = Vec::new();
    for d in diagnostics {
        let at = wire::read(&a.source, d.range.start);
        let entry = format!("line {}, col {}: {}", at.line + 1, at.character + 1, d.message);
        let mut by_what: Vec<(String, Vec<TextEdit>)> = Vec::new();
        for f in crate::diagnostic::fixes(&a.source, &entry) {
            let start = Position { line: (f.line - 1) as u32, character: f.start as u32 };
            let end = Position { line: (f.line - 1) as u32, character: f.end as u32 };
            let edit = TextEdit { range: wire::told_range(&a.source, Range { start, end }), new_text: f.with };
            match by_what.iter_mut().find(|(w, _)| *w == f.what) {
                Some((_, edits)) => edits.push(edit),
                None => by_what.push((f.what, vec![edit])),
            }
        }
        for (what, edits) in by_what {
            // (a slip's fix says the name it puts in place; the others what
            // they do, from a capital)
            let title = match what.split_once(" → ") {
                Some((_, to)) if !what.contains('(') => format!("Change to '{}'", to),
                _ => {
                    let mut c = what.chars();
                    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                }
            };
            out.push(fix(title, d, edits));
        }
    }
    out
}

// ── rename ──────────────────────────────────────────────────────────

/// Whether text is a name a program may bind: a letter or `_`, then
/// letters, digits and `_`, and no keyword or builtin.
fn bindable(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && cs.all(|c| c.is_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&s)
        && !crate::lower_ir::BUILTINS.contains(&s)
}

/// A rename's reach: the declaration a local or a parameter belongs to, or
/// the whole project for a name declared at the top level.
enum Reach {
    Local { decl: Decl, param: bool },
    File,
}

/// The name at the cursor, where it can be renamed, and how far.
fn renameable(a: &Analysis, toks: &[SpannedToken], pos: Position) -> Result<(SpannedToken, String, Reach), String> {
    let i = token_at(toks, pos).ok_or("no name here")?;
    let Token::Ident(old) = &toks[i].token else { return Err("no name here".into()) };
    let names = written(toks);
    let role = names.iter().find(|w| (w.at.line, w.at.col) == (toks[i].line, toks[i].col)).map(|w| &w.role);
    match role {
        Some(Role::Member(_)) => return Err(format!("'{}' is a field or a part's name: rename it where it is declared", old)),
        Some(Role::Key { of, .. }) if !of.is_empty() => return Err(format!("'{}' names a parameter or a field of '{}': rename it where it is declared", old, of)),
        Some(Role::Key { .. }) => return Err(format!("'{}' is a key here, no name of the program's", old)),
        _ => {}
    }
    let (decls, top) = top_level(&a.tokens);
    if !top.contains_key(old) && (crate::lower_ir::BUILTINS.contains(&old.as_str()) || a.parts.contains_key(old)) {
        return Err(format!("'{}' is a builtin or a part, and keeps its name", old));
    }
    let named = (toks[i].clone(), old.clone());
    if let Some(decl) = decls.into_iter().find(|d| (d.from..d.to).contains(&toks[i].line)) {
        let param = decl.params.contains(old);
        let bound = names.iter().any(|w| w.name == old && w.role == Role::Plain { sets: true } && (decl.from..decl.to).contains(&w.at.line));
        if param || (!top.contains_key(old) && bound) {
            return Ok((named.0, named.1, Reach::Local { decl, param }));
        }
    }
    if top.contains_key(old) {
        return Ok((named.0, named.1, Reach::File));
    }
    Err(format!("'{}' is not declared in this file", old))
}

/// Where a rename can start: the range of the name at the cursor, or why
/// it cannot be renamed; none when no name is there.
pub fn prepare_rename(a: &Analysis, pos: Position) -> Option<Result<Range, String>> {
    let toks = spelled(&a.source, &a.tokens);
    token_at(&toks, pos)?;
    Some(renameable(a, &toks, pos).map(|(t, old, _)| token_range(&a.source, &t, &old)))
}

/// Where a name is in its document, as the client reads it.
fn token_range(text: &str, t: &SpannedToken, name: &str) -> Range {
    let start = Position { line: t.line.saturating_sub(1) as u32, character: t.col.saturating_sub(1) as u32 };
    wire::told_range(text, Range { start, end: Position { line: start.line, character: start.character + name.chars().count() as u32 } })
}

/// The edits a rename makes: every place the name means the same thing,
/// the code a text holds with them — within its declaration for a local or
/// a parameter (a parameter's name in a named argument of a call to its
/// function too), across the file for a top-level name, but for a
/// declaration with a parameter of that name — and the same in the
/// project's files that import this one, by the name each calls it.
/// `open`: the documents the client holds, whose text their files may not
/// have yet.
///
/// Refused where the new name is one already read or declared there: every
/// `rate` made `pace` in a function with a local `pace` had left it running
/// on, computing something else.
#[allow(clippy::mutable_key_type, reason = "lsp_types' own WorkspaceEdit keys its changes by Uri")]
pub fn rename(a: &Analysis, pos: Position, new: &str, uri: &Uri, open: &HashMap<PathBuf, &str>) -> Result<lsp_types::WorkspaceEdit, String> {
    use lsp_types::TextEdit;
    let toks = spelled(&a.source, &a.tokens);
    let (_, old, reach) = renameable(a, &toks, pos)?;
    if !bindable(new) {
        return Err(format!("'{}' is not a name a program can bind (a keyword or a builtin, or not a name)", new));
    }
    let (decls, top) = top_level(&a.tokens);
    let names = written(&toks);
    let reaches = |line: usize| match &reach {
        Reach::Local { decl, .. } => (decl.from..decl.to).contains(&line),
        Reach::File => !decls.iter().any(|d| d.params.contains(&old) && (d.from..d.to).contains(&line)),
    };
    let taken = top.contains_key(new) || names.iter().any(|w| w.name == new && matches!(w.role, Role::Plain { .. }) && reaches(w.at.line));
    if taken {
        return Err(format!("'{}' is already a name here", new));
    }
    let hit = |w: &Written| match (&w.role, &reach) {
        _ if w.name != old => false,
        (Role::Plain { .. }, _) => reaches(w.at.line),
        (Role::Key { part: None, of }, Reach::Local { decl, param: true }) => *of == decl.name,
        _ => false,
    };
    let edits: Vec<TextEdit> = names.iter().filter(|w| hit(w)).map(|w| TextEdit { range: token_range(&a.source, w.at, &old), new_text: new.to_string() }).collect();
    let mut changes = HashMap::from([(uri.clone(), edits)]);
    if !matches!(reach, Reach::Local { param: false, .. }) {
        changes.extend(uses_elsewhere(uri, &old, new, &reach, open));
    }
    Ok(lsp_types::WorkspaceEdit { changes: Some(changes), ..Default::default() })
}

/// The edits to the project's other files, where they import the document
/// (`use sim.clock`, or `use sim.clock as c`): `clock.name` for a top-level
/// name, the key in `clock.function[name = …]` for a parameter.
fn uses_elsewhere(uri: &Uri, old: &str, new: &str, reach: &Reach, open: &HashMap<PathBuf, &str>) -> Vec<(Uri, Vec<lsp_types::TextEdit>)> {
    let path = wire::path_of(uri);
    let here = canonical(&path);
    let Some(dir) = here.parent() else { return Vec::new() };
    let Ok(rel) = here.strip_prefix(canonical(&crate::project_root(dir))).map(Path::to_path_buf) else { return Vec::new() };
    // (the project as the client spells it, by a link's name where it
    // opened one, so that the edits are to the documents it has)
    let mut top = path.clone();
    for _ in rel.components() {
        top.pop();
    }
    let open: HashMap<PathBuf, &str> = open.iter().map(|(p, text)| (canonical(p), *text)).collect();
    let mut out = Vec::new();
    let mut todo = vec![top];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let (file, name) = (e.path(), e.file_name().to_string_lossy().to_string());
            // (a linked folder is not walked: a link to one above it had
            // no end)
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if !name.starts_with('.') && name != "target" && name != "crow_modules" {
                    todo.push(file);
                }
                continue;
            }
            let held = canonical(&file);
            if !name.ends_with(".co") || held == here {
                continue;
            }
            let Some(text) = open.get(&held).map(|t| t.to_string()).or_else(|| std::fs::read_to_string(&file).ok()) else { continue };
            let Ok(tokens) = crate::lexer::Lexer::new(&text).tokenize() else { continue };
            // the names the file calls this one by
            let called: Vec<String> = super::analysis::parts_of(&crate::parser::Parser::new(tokens.clone()).parse_lenient().0, held.parent().unwrap_or(&d))
                .into_iter()
                .filter(|(_, part)| canonical(part) == here)
                .map(|(name, _)| name)
                .collect();
            if called.is_empty() {
                continue;
            }
            let mine = |part: &Option<&str>| part.is_some_and(|p| called.iter().any(|c| c == p));
            let toks = spelled(&text, &tokens);
            let edits: Vec<lsp_types::TextEdit> = written(&toks)
                .iter()
                .filter(|w| {
                    w.name == old
                        && match (&w.role, reach) {
                            (Role::Member(part), Reach::File) => mine(part),
                            (Role::Key { part, of }, Reach::Local { decl, .. }) => mine(part) && *of == decl.name,
                            _ => false,
                        }
                })
                .map(|w| lsp_types::TextEdit { range: token_range(&text, w.at, old), new_text: new.to_string() })
                .collect();
            if let (false, Some(u)) = (edits.is_empty(), wire::uri_of(&file)) {
                out.push((u, edits));
            }
        }
    }
    out
}

#[cfg(test)]
mod fix_and_rename_tests {
    use super::*;

    fn analyzed(src: &str) -> crate::lsp::analysis::Analysis {
        crate::lsp::analysis::analyze(src, None, None, "t.co")
    }

    fn edits(e: &lsp_types::WorkspaceEdit, uri: &Uri) -> Vec<(u32, u32, u32, String)> {
        let mut out: Vec<(u32, u32, u32, String)> = e.changes.as_ref().and_then(|c| c.get(uri)).map(|es| es.iter().map(|x| (x.range.start.line, x.range.start.character, x.range.end.character, x.new_text.clone())).collect()).unwrap_or_default();
        out.sort();
        out
    }

    /// A slip's nearest name, and an import a function needs, are quick
    /// fixes for their diagnostics
    #[test]
    fn a_slip_and_a_missing_import_are_quick_fixes() {
        let a = analyzed("x = [1, 2]\ny = lenn[x]\nm = mean[x]\n");
        let here: Uri = "file:///tmp/t.co".parse().unwrap();
        let actions = code_actions(&a, &here, &a.diagnostics);
        let titles: Vec<String> = actions.iter().filter_map(|x| match x { lsp_types::CodeActionOrCommand::CodeAction(c) => Some(c.title.clone()), _ => None }).collect();
        assert!(titles.contains(&"Change to 'len'".to_string()), "{:?}", titles);
        assert!(titles.contains(&"Add `use math`".to_string()), "{:?}", titles);
        let lsp_types::CodeActionOrCommand::CodeAction(slip) = &actions[0] else { panic!() };
        assert_eq!(edits(slip.edit.as_ref().unwrap(), &here), vec![(1, 4, 8, "len".to_string())]);
    }

    /// A local is renamed within its function, never a same-named one of
    /// another function; a parameter with it the named arguments of calls to
    /// its function; a top-level name across the file, never a field or a
    /// named argument's key of that name; a builtin or a field is refused,
    /// and so is a name already in use
    #[test]
    fn a_rename_reaches_what_the_name_means() {
        let src = "fn go[speed]\n    t = speed * 2\n    return t\n\nfn other[t]\n    return t\n\nlog[go[speed = 3]]\nspeed = 4\nlog[fmt[speed, width = 2]]\n";
        let a = analyzed(src);
        let here: Uri = "file:///tmp/t.co".parse().unwrap();
        // the local `t` of go (line 2): its two lines, not other's `t`
        let e = rename(&a, Position { line: 1, character: 4 }, "twice", &here, &HashMap::new()).unwrap();
        assert_eq!(edits(&e, &here), vec![(1, 4, 5, "twice".to_string()), (2, 11, 12, "twice".to_string())]);
        // go's parameter: its body and the key of the call to go, not the
        // top-level variable of the same name
        let e = rename(&a, Position { line: 0, character: 7 }, "pace", &here, &HashMap::new()).unwrap();
        assert_eq!(edits(&e, &here), vec![(0, 6, 11, "pace".to_string()), (1, 8, 13, "pace".to_string()), (7, 7, 12, "pace".to_string())]);
        // the top-level function go, across the file
        let e = rename(&a, Position { line: 7, character: 5 }, "run", &here, &HashMap::new()).unwrap();
        assert_eq!(edits(&e, &here), vec![(0, 3, 5, "run".to_string()), (7, 4, 6, "run".to_string())]);
        assert!(rename(&a, Position { line: 7, character: 5 }, "other", &here, &HashMap::new()).unwrap_err().contains("already a name"));
        assert!(rename(&a, Position { line: 7, character: 5 }, "len", &here, &HashMap::new()).is_err());
        assert!(prepare_rename(&a, Position { line: 9, character: 5 }).unwrap().is_err(), "fmt is a builtin");
    }

    /// A top-level name of a part is renamed where the project's files call
    /// it by the part's name (`calc.total`, `c.total` under an alias)
    #[test]
    fn a_parts_name_is_renamed_where_it_is_called() {
        let dir = std::env::temp_dir().join(format!("crow_lsp_rename_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("crowfile"), "name = 'r'\n").unwrap();
        let part = "fn total[x]\n    return x * 2\n";
        std::fs::write(dir.join("lib/calc.co"), part).unwrap();
        std::fs::write(dir.join("main.co"), "use lib.calc\nlog[calc.total[2]]\n").unwrap();
        std::fs::write(dir.join("other.co"), "use lib.calc as c\nlog[c.total[3] + c.total[4]]\n").unwrap();
        let a = crate::lsp::analysis::analyze(part, Some(&dir.join("lib")), None, "calc.co");
        let here = wire::uri_of(&dir.join("lib/calc.co")).unwrap();
        let e = rename(&a, Position { line: 0, character: 4 }, "sum", &here, &HashMap::new()).unwrap();
        let changes = e.changes.unwrap();
        assert_eq!(changes.len(), 3, "{:?}", changes.keys().collect::<Vec<_>>());
        let main = changes.iter().find(|(u, _)| u.as_str().ends_with("/main.co")).map(|(_, es)| es.len());
        let other = changes.iter().find(|(u, _)| u.as_str().ends_with("/other.co")).map(|(_, es)| es.len());
        assert_eq!((main, other), (Some(1), Some(2)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The document after the edits of a rename at the first `at` in it, or
    /// why it is refused.
    fn renamed(src: &str, at: &str, new: &str) -> Result<String, String> {
        let here: Uri = "file:///tmp/t.co".parse().unwrap();
        let found = src.find(at).expect("in the source");
        let (line, col) = (src[..found].matches('\n').count(), src[..found].chars().rev().take_while(|c| *c != '\n').count());
        let e = rename(&analyzed(src), Position { line: line as u32, character: col as u32 }, new, &here, &HashMap::new())?;
        Ok(applied(src, &e.changes.unwrap()[&here]))
    }

    /// A text after its edits, each column read as the protocol counts it.
    fn applied(text: &str, edits: &[lsp_types::TextEdit]) -> String {
        let mut lines: Vec<Vec<u16>> = text.split('\n').map(|l| l.encode_utf16().collect()).collect();
        let mut edits = edits.to_vec();
        edits.sort_by_key(|e| std::cmp::Reverse((e.range.start.line, e.range.start.character)));
        for e in edits {
            let to = e.range.start.character as usize..e.range.end.character as usize;
            lines[e.range.start.line as usize].splice(to, e.new_text.encode_utf16());
        }
        lines.iter().map(|l| String::from_utf16_lossy(l)).collect::<Vec<_>>().join("\n")
    }

    /// The program means after a rename what it meant before: the code a
    /// text holds reads the new name (a function's lines go on past a
    /// comment at the margin), a parameter of the name keeps its own, with
    /// its callers' keys, and a struct its field.
    #[test]
    fn a_rename_leaves_the_program_meaning_what_it_did() {
        for (src, at, new, want) in [
            ("total = 3\nlog['all `total` of `total + 1`', total]\n", "total", "whole", "whole = 3\nlog['all `whole` of `whole + 1`', whole]\n"),
            ("fn f[x]\n    return 'x `x`'\n\nlog[f[x = 1]]\n", "x]", "y", "fn f[y]\n    return 'x `y`'\n\nlog[f[y = 1]]\n"),
            ("fn f[]\n    total = 1\n--- a note\n    return total\nlog[f[]]\n", "total", "whole", "fn f[]\n    whole = 1\n--- a note\n    return whole\nlog[f[]]\n"),
            ("rate = 3\n\nfn scaled[rate]\n    return rate * 2\n\nlog[scaled[rate = 4], rate]\n", "rate", "pace", "pace = 3\n\nfn scaled[rate]\n    return rate * 2\n\nlog[scaled[rate = 4], pace]\n"),
            ("struct Point [x, y]\nx = 3\np = Point[1, 2]\nlog[p.x + x, map[x = x]]\n", "x = 3", "z", "struct Point [x, y]\nz = 3\np = Point[1, 2]\nlog[p.x + z, map[x = z]]\n"),
            ("log['🙂🙂', 1]\nfn cost[price]\n    log['🙂🙂', price]\n    return price\n", "price", "paid", "log['🙂🙂', 1]\nfn cost[paid]\n    log['🙂🙂', paid]\n    return paid\n"),
            ("a, b = 1, 2\nlog[a + b]\n", "a,", "c", "c, b = 1, 2\nlog[c + b]\n"),
        ] {
            assert_eq!(renamed(src, at, new).as_deref(), Ok(want), "{:?}", src);
        }
    }

    /// A new name something else has there already is refused, wherever it
    /// would be read: `rate` made `pace` in a function with a local `pace`
    /// had left `return pace * pace`, a program that runs and answers
    /// otherwise.
    #[test]
    fn a_rename_that_would_change_what_a_name_reads_is_refused() {
        for (src, at, new) in [
            ("rate = 3\n\nfn f[x]\n    pace = x * 2\n    return pace * rate\n\nlog[f[1]]\n", "rate", "pace"),
            ("rate = 3\n\nfn f[pace]\n    return pace * rate\n\nlog[f[1]]\n", "rate", "pace"),
            ("fn f[x]\n    return 'y `y`'\ny = 1\n", "x]", "y"),
        ] {
            assert!(renamed(src, at, new).unwrap_err().contains("already a name"), "{:?}", src);
        }
        // a key names the parameter of what is called, not the value named so
        let why = renamed("rate = 3\nfn scaled[rate]\n    return rate\nlog[scaled[rate = 4]]\n", "rate = 4", "pace").unwrap_err();
        assert!(why.contains("a parameter or a field of 'scaled'"), "{}", why);
    }

    /// Across the project's files: a parameter where a call names it, a
    /// file that imports the part after another module on its line or from
    /// its own folder, a document open with lines its file does not have
    /// yet, in a folder with a space reached by a link's name.
    #[test]
    #[cfg(unix)]
    fn a_rename_reaches_the_projects_other_files() {
        let dir = std::env::temp_dir().join(format!("crow_lsp_rename_across_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let real = dir.join("My Projects/über");
        std::fs::create_dir_all(real.join("lib")).unwrap();
        std::os::unix::fs::symlink(&real, dir.join("linked")).unwrap();
        // (a link to a folder above it: a walk that followed it had no end)
        std::os::unix::fs::symlink(&dir, real.join("up")).unwrap();
        let part = "fn total[x, rate]\n    return x * rate\n";
        let files = [
            ("crowfile", "name = 'r'\n"),
            ("lib/calc.co", part),
            ("main.co", "use math, lib.calc\nlog['`calc.total[2, rate = 3]`']\n"),
            ("lib/near.co", "use calc as c\nlog[c.total[2, rate = 3]]\n"),
            ("open.co", "use lib.calc\nlog[calc.total[1, 2]]\n"),
        ];
        for (name, text) in files {
            std::fs::write(real.join(name), text).unwrap();
        }
        let typed = "use lib.calc\n\n--- not saved yet\nlog['🙂', calc.total[1, rate = 2]]\n";
        for root in [real.clone(), dir.join("linked")] {
            let a = crate::lsp::analysis::analyze(part, Some(&root.join("lib")), None, "calc.co");
            let here = wire::uri_of(&root.join("lib/calc.co")).unwrap();
            let open = HashMap::from([(root.join("open.co"), typed)]);
            let after = |line: u32, character: u32, new: &str| -> Vec<(String, String)> {
                let changes = rename(&a, Position { line, character }, new, &here, &open).unwrap().changes.unwrap();
                let mut out: Vec<(String, String)> = changes
                    .iter()
                    .map(|(u, edits)| {
                        let path = wire::path_of(u);
                        let name = path.strip_prefix(&root).expect("spelled as the client spells the project").to_string_lossy().to_string();
                        let text = if name == "open.co" { typed.to_string() } else { std::fs::read_to_string(&path).unwrap() };
                        (name, applied(&text, edits))
                    })
                    .collect();
                out.sort();
                out
            };
            let own = |xs: [(&str, &str); 4]| xs.map(|(a, b)| (a.to_string(), b.to_string())).to_vec();
            assert_eq!(after(0, 4, "whole"), own([
                ("lib/calc.co", "fn whole[x, rate]\n    return x * rate\n"),
                ("lib/near.co", "use calc as c\nlog[c.whole[2, rate = 3]]\n"),
                ("main.co", "use math, lib.calc\nlog['`calc.whole[2, rate = 3]`']\n"),
                ("open.co", "use lib.calc\n\n--- not saved yet\nlog['🙂', calc.whole[1, rate = 2]]\n"),
            ]));
            assert_eq!(after(0, 13, "pace"), own([
                ("lib/calc.co", "fn total[x, pace]\n    return x * pace\n"),
                ("lib/near.co", "use calc as c\nlog[c.total[2, pace = 3]]\n"),
                ("main.co", "use math, lib.calc\nlog['`calc.total[2, pace = 3]`']\n"),
                ("open.co", "use lib.calc\n\n--- not saved yet\nlog['🙂', calc.total[1, pace = 2]]\n"),
            ]));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A local's definition is its own function's, not the first in the
    /// file that has one of the name.
    #[test]
    fn a_locals_definition_is_in_its_own_declaration() {
        let a = analyzed("fn first[n]\n    total = n\n    return total\n\nfn second[total]\n    return total\n\nfn third[]\n    for total in [1, 2]\n        log['`total`']\n\nderive more\n    return 1\nlog[more]\n");
        let here: Uri = "file:///tmp/t.co".parse().unwrap();
        let line = |line, character| definition(&a, Position { line, character }, &here).map(|l| l.range.start.line);
        assert_eq!([line(2, 12), line(5, 12), line(9, 15), line(13, 5)], [Some(1), Some(4), Some(8), Some(11)]);
    }
}

