//! `crow guide`: the skill that teaches a coding agent to write Crow, printed
//! by the binary it describes (skills/crow; docs/usage.md).
//!
//! The skill is a directory of Markdown in the repository: `SKILL.md`, its
//! main page, and `reference/`, a page per topic read when it is needed.
//! The binary carries every page, so the guide a program's author reads is
//! the one of the crow they run. Three things keep it true:
//!
//! - its `crow` blocks are run by `crow test --book`, as the book's are;
//! - the table of habits Crow refuses is held row by row by `crow test
//!   --docs` ([`check_habits`]): what the left column says is refused must
//!   be, and what the right column says to write must run;
//! - the pages under `reference/builtins/` are generated from the
//!   compiler's tables and the specification ([`builtins_page`]), as the
//!   book's standard library is, and a stale one fails `crow test --docs`.

use crate::table::{Fails, IN_FORM, Kind, Preset, Prop, Row};

/// Where the skill lies in the repository.
pub const DIR: &str = "skills/crow";
/// The one-file form of it, for a prompt: every page written by hand.
pub const ONE_FILE: &str = "docs/crow-for-llms.md";

pub struct Page {
    /// What `crow guide <topic>` names it by.
    pub topic: &'static str,
    /// Its path within the skill.
    pub file: &'static str,
    pub text: &'static str,
}

macro_rules! page {
    ($topic:literal, $file:literal) => {
        Page { topic: $topic, file: $file, text: include_str!(concat!("../skills/crow/", $file)) }
    };
}

/// Every page of the skill, the main one first (a test holds the list to
/// the directory).
pub static PAGES: &[Page] = &[
    page!("crow", "SKILL.md"),
    page!("refusals", "reference/refusals.md"),
    page!("tests", "reference/tests.md"),
    page!("data", "reference/data.md"),
    page!("pages", "reference/pages.md"),
    page!("packages", "reference/packages.md"),
    page!("core", "reference/builtins/core.md"),
    page!("math", "reference/builtins/math.md"),
    page!("io", "reference/builtins/io.md"),
    page!("frame", "reference/builtins/frame.md"),
    page!("db", "reference/builtins/db.md"),
    page!("web", "reference/builtins/web.md"),
    page!("ui", "reference/builtins/ui.md"),
    page!("chart", "reference/builtins/chart.md"),
    page!("doc", "reference/builtins/doc.md"),
    page!("bits", "reference/builtins/bits.md"),
    page!("memory", "reference/builtins/memory.md"),
    page!("sys", "reference/builtins/sys.md"),
];

/// What `crow new` writes beside the project for the agents that work in
/// it: where the guide is, and the loop, for one that reads no further.
pub const AGENTS: &str = "\
# For coding agents

This project is written in Crow, a language of its own: a call takes square
brackets (`f[x]`) and an operator is a word (`eq`, `lt`, `and`). Run
`crow guide` before you write any; it prints how, for the crow installed here,
and `crow guide <topic>` prints a further page.

- After every edit: `crow test file.co`. When it is refused, read the message,
  then `crow fix file.co`.
- When you are done: `crow fmt file.co`, then `crow check --strict file.co`.
- Tests never reach a real service: use a file, `sqlite://:memory:` or a server
  on this machine.
";

/// The files of the pages written by hand.
pub fn written() -> impl Iterator<Item = &'static str> {
    PAGES.iter().filter(|p| !generated(p)).map(|p| p.file)
}

/// The files of the pages generated, a module's signatures each.
pub fn signatures() -> impl Iterator<Item = &'static str> {
    PAGES.iter().filter(|p| generated(p)).map(|p| p.file)
}

/// Whether the page is written from the tables, not by hand.
fn generated(page: &Page) -> bool {
    page.file.starts_with("reference/builtins/")
}

/// A page without the header a skill's main page opens with (`---`, its
/// name and description, `---`), which is for the agent's own index.
fn body(text: &str) -> &str {
    text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).map_or(text, |(_, body)| body.trim_start_matches('\n'))
}

/// What a page is about: its first heading.
fn title(text: &str) -> &str {
    body(text).lines().find_map(|l| l.strip_prefix("# ")).unwrap_or("").trim()
}

/// `crow guide [topic ...]` and `crow guide --write <dir>`: what to print,
/// or why not.
pub fn run(args: &[String]) -> Result<String, String> {
    if let Some(at) = args.iter().position(|a| a == "--write") {
        let (Some(dir), 2) = (args.get(at + 1).filter(|d| !d.is_empty() && !d.starts_with('-')), args.len()) else {
            return Err("crow guide --write takes the folder an agent reads its skills from, e.g. crow guide --write .claude/skills".to_string());
        };
        return write(std::path::Path::new(dir));
    }
    if args.is_empty() {
        return Ok(body(PAGES[0].text).to_string());
    }
    let mut out: Vec<&str> = Vec::new();
    for asked in args {
        if asked.starts_with('-') {
            return Err(format!("crow guide takes topics, or --write <dir>, not {}", asked));
        }
        // (a module by its path: web's modules are on web's page)
        let topic = asked.split('.').next().unwrap_or(asked);
        match PAGES.iter().find(|p| p.topic == topic) {
            Some(p) => out.push(body(p.text)),
            None => return Err(format!("the guide has no topic '{}'\n\n{}", asked, topics())),
        }
    }
    Ok(out.join("\n"))
}

/// The topics, one line each.
fn topics() -> String {
    let mut out = String::from("topics (crow guide <topic>):\n");
    for p in PAGES {
        out.push_str(&format!("  {:<10} {}\n", p.topic, title(p.text)));
    }
    out
}

/// The skill's files under `<dir>/crow`, where an agent finds them by
/// itself; written over an older crow's, and never over another skill of
/// the name.
fn write(dir: &std::path::Path) -> Result<String, String> {
    let root = dir.join("crow");
    let main = root.join(PAGES[0].file);
    if std::fs::read_to_string(&main).is_ok_and(|held| title(&held) != title(PAGES[0].text)) {
        return Err(format!("{} is another skill's, not one crow wrote: move it, or name another folder", main.display()));
    }
    for p in PAGES {
        let at = root.join(p.file);
        let parent = at.parent().unwrap_or(&root);
        std::fs::create_dir_all(parent).map_err(|e| format!("could not make {}: {}", parent.display(), e))?;
        std::fs::write(&at, p.text).map_err(|e| format!("could not write {}: {}", at.display(), e))?;
    }
    Ok(format!("wrote the crow skill, {} pages, to {}\n", PAGES.len(), root.display()))
}

/// The one-file form, from the pages as they lie in the repository.
pub fn one_file(read: &dyn Fn(&str) -> String) -> String {
    let mut out = String::from("<!-- Generated by `crow test --docs --write` from skills/crow. Edit the pages there, not this file. -->\n\n");
    for (i, p) in PAGES.iter().filter(|p| !generated(p)).enumerate() {
        if i > 0 {
            out.push_str("\n---\n\n");
        }
        out.push_str(body(&read(p.file)));
    }
    out
}

// ── the builtins' pages ────────────────────────────────────────────────────

/// A kind as a signature says it: its words without their article.
fn kind_words(k: Kind) -> &'static str {
    match k {
        // (nothing answered, where a parameter's words would say so too)
        Kind::Sizes => "sizes…",
        Kind::Lists => "lists of text…",
        Kind::Shows => "values…",
        Kind::Operands => "tensors or numbers…",
        Kind::Scalars => "values…",
        Kind::Tensor => "tensor",
        Kind::Float => "number",
        Kind::Cell | Kind::Scalar => "number|text|bool",
        k => {
            let w = k.words();
            w.strip_prefix("a ").or_else(|| w.strip_prefix("an ")).unwrap_or(w)
        }
    }
}

/// Whether the row's kinds are its contract: a runtime row's are; a form's
/// where it takes a function or says what it answers (`table::FORMS`).
fn has_kinds(r: &Row) -> bool {
    r.path != IN_FORM || r.props.contains(&Prop::Answers) || r.params.iter().any(|k| matches!(k, Kind::FnOf(_)))
}

/// The positional parameters of a row: all but its options, its last.
fn positional(r: &Row) -> &'static [Kind] {
    &r.params[..r.params.len() - r.options.len().min(r.params.len())]
}

/// An option as a call writes it, with what it is where the call leaves it
/// out; one without a default picks the row, and is written with its kind.
fn option_words(name: &str, preset: &Preset, kind: Kind) -> String {
    match preset {
        Preset::Int(n) => format!("{} = {}", name, n),
        Preset::Float(x) => format!("{} = {:?}", name, x),
        Preset::Str(s) => format!("{} = '{}'", name, s),
        Preset::Bool(b) => format!("{} = {}", name, b),
        Preset::List => format!("{} = []", name),
        Preset::Map => format!("{} = map[]", name),
        Preset::Asked => format!("{} = {}", name, kind_words(kind)),
        Preset::Event(_) => format!("{} = handler", name),
    }
}

/// A call as the specification writes it: `slice[arr, start, end]`.
#[derive(Debug, PartialEq)]
struct Call {
    name: String,
    /// What it gives by position, its named options left out.
    given: Vec<String>,
    /// Whether it says there may be more (`...`).
    goes_on: bool,
}

/// The call a code span writes; None where it is no call of one name.
fn written_call(code: &str) -> Option<Call> {
    let (name, rest) = code.split_once('[')?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        return None;
    }
    let inside = rest.strip_suffix(']')?;
    let (mut depth, mut quoted, mut parts, mut part) = (0i32, false, Vec::new(), String::new());
    for c in inside.chars() {
        match c {
            '\'' => quoted = !quoted,
            '[' if !quoted => depth += 1,
            ']' if !quoted => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
        if c == ',' && depth == 0 && !quoted {
            parts.push(std::mem::take(&mut part));
        } else {
            part.push(c);
        }
    }
    parts.push(part);
    let parts: Vec<&str> = parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
    let goes_on = parts.iter().any(|p| p.contains("...") || p.contains('…'));
    let given = parts.iter().filter(|p| !p.contains(" = ") && !p.starts_with("...") && !p.starts_with('…')).map(|p| p.to_string()).collect();
    Some(Call { name: name.to_string(), given, goes_on })
}

/// The code spans of a line of Markdown, each with the text it holds: a
/// span is closed by as many backticks as opened it, and one space inside
/// each end is the span's own (`` `a` ``).
fn code_spans(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('`') {
        let ticks = rest[at..].chars().take_while(|c| *c == '`').count();
        let inside = &rest[at + ticks..];
        let mut close = None;
        let mut from = 0;
        while let Some(i) = inside[from..].find('`') {
            let run = inside[from + i..].chars().take_while(|c| *c == '`').count();
            if run == ticks {
                close = Some(from + i);
                break;
            }
            from += i + run;
        }
        let Some(close) = close else { break };
        let span = &inside[..close];
        let trimmed = span.strip_prefix(' ').and_then(|s| s.strip_suffix(' ')).filter(|s| !s.trim().is_empty()).unwrap_or(span);
        out.push(trimmed.to_string());
        rest = &inside[close + ticks..];
    }
    out
}

/// The cells of a table's row, `\|` a bar within one.
fn cells(line: &str) -> Vec<String> {
    let line = line.trim().trim_start_matches('|');
    let mut out = vec![String::new()];
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                out.last_mut().expect("a cell is open").push('|');
            }
            '|' => out.push(String::new()),
            c => out.last_mut().expect("a cell is open").push(c),
        }
    }
    if out.last().is_some_and(|c| c.trim().is_empty()) {
        out.pop();
    }
    out.into_iter().map(|c| c.trim().to_string()).collect()
}

/// The first sentence of a description: to its first full stop, or to the
/// semicolon, dash or colon after its first few words, outside code and
/// parentheses.
fn first_sentence(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (mut code, mut depth) = (false, 0i32);
    for (i, c) in chars.iter().enumerate() {
        match c {
            '`' => code = !code,
            '(' if !code => depth += 1,
            ')' if !code => depth -= 1,
            _ => {}
        }
        if code || depth > 0 {
            continue;
        }
        let next = chars.get(i + 1).copied().unwrap_or(' ');
        let ends = match c {
            '.' => next == ' ' && !chars[..i].ends_with(&['e', '.', 'g']) && !chars[..i].ends_with(&['i', '.', 'e']),
            ';' | ':' => next == ' ' && i >= 24,
            '—' => i >= 24,
            _ => false,
        };
        if ends {
            return format!("{}.", chars[..i].iter().collect::<String>().trim_end());
        }
    }
    let whole = text.trim_end().trim_end_matches('.');
    if whole.is_empty() { String::new() } else { format!("{}.", whole) }
}

/// What the table says of a written call: the kinds it takes and answers,
/// each form once, and the kind of error value it can be.
fn said_of(rows: &[&'static Row], call: &Call) -> String {
    let fitting: Vec<&'static Row> = rows.iter().filter(|r| fits(r, call)).copied().collect();
    // a parsed value's and a column's rows are the compiled program's
    // holding of what another row of the name takes
    let held = |r: &Row| r.params.iter().any(|k| matches!(k, Kind::Json | Kind::Column));
    let plain: Vec<&'static Row> = fitting.iter().filter(|r| !held(r)).copied().collect();
    let shown = if plain.is_empty() { fitting } else { plain };
    // the forms by what they answer, in the table's order: the kinds each
    // takes by position, and the option that picks it where one does
    let mut forms: Vec<(&str, Vec<Vec<String>>)> = Vec::new();
    for r in shown.iter().filter(|r| has_kinds(r)) {
        let mut takes: Vec<String> = positional(r).iter().map(|k| kind_words(*k).to_string()).collect();
        // (an option the call gives by position: `concat[a, b, axis]`)
        let first = takes.len();
        takes.extend(r.options.iter().enumerate().filter(|(_, (name, _))| call.given.iter().any(|g| g == name)).map(|(i, _)| kind_words(r.params[first + i]).to_string()));
        takes.extend(picking(r, &shown).into_iter().map(|(name, kind)| format!("{} = {}", name, kind_words(kind))));
        let answers = kind_words(r.ret);
        match forms.iter_mut().find(|(a, _)| *a == answers) {
            Some((_, all)) if all.contains(&takes) => {}
            Some((_, all)) => all.push(takes),
            None => forms.push((answers, vec![takes])),
        }
    }
    let takes = |all: &[Vec<String>]| match all.iter().all(|t| t.len() == 1) {
        true => {
            let mut kinds: Vec<&str> = Vec::new();
            for k in all.iter().flat_map(|t| t[0].split('|')) {
                if !kinds.contains(&k) {
                    kinds.push(k);
                }
            }
            format!("({})", kinds.join("|"))
        }
        false => all.iter().map(|t| format!("({})", t.join(", "))).collect::<Vec<_>>().join(" or "),
    };
    let mut out = forms.iter().map(|(answers, all)| format!("{} → {}", takes(all), answers)).collect::<Vec<_>>().join("; ");
    let mut fails: Vec<String> = Vec::new();
    for r in &shown {
        if let Fails::Value(kind) = r.fails {
            let kind = format!("'{}'", kind);
            if !fails.contains(&kind) {
                fails.push(kind);
            }
        }
    }
    if !fails.is_empty() {
        out.push_str(&format!("{}can fail with {}", if out.is_empty() { "" } else { ", " }, fails.join(" or ")));
    }
    out
}

/// Whether the row takes the positions the call gives: a position that is
/// written with an option's name (`concat[a, b, axis]`) is that option.
fn fits(r: &Row, call: &Call) -> bool {
    let given = call.given.iter().filter(|g| !r.options.iter().any(|(name, _)| name == g)).count();
    let fixed = positional(r).iter().filter(|k| !k.is_rest()).count();
    let rest = positional(r).iter().any(|k| k.is_rest());
    given == fixed || (rest && given >= fixed) || (call.goes_on && fixed >= given)
}

/// The options without a default that pick the row where the same
/// positions answer another kind without them (`sum[t]` a number, `sum[t,
/// axis = 0]` a tensor).
fn picking(r: &Row, among: &[&'static Row]) -> Vec<(&'static str, Kind)> {
    if !among.iter().any(|o| positional(o) == positional(r) && kind_words(o.ret) != kind_words(r.ret)) {
        return Vec::new();
    }
    let first = positional(r).len();
    r.options.iter().enumerate().filter(|(_, (_, preset))| matches!(preset, Preset::Asked)).map(|(i, (name, _))| (*name, r.params[first + i])).collect()
}

/// The options of a name that no call of its `written` out says, each as a
/// call writes it.
fn options_of(rows: &[&'static Row], written: &str) -> Vec<String> {
    let mut options: Vec<String> = Vec::new();
    for r in rows {
        let first = positional(r).len();
        let picks = picking(r, rows);
        for (i, (name, preset)) in r.options.iter().enumerate() {
            let begins = format!("{} = ", name);
            if !written.contains(&begins) && !picks.iter().any(|(p, _)| p == name) && !options.iter().any(|o| o.starts_with(&begins)) {
                options.push(option_words(name, preset, r.params[first + i]));
            }
        }
    }
    options
}

/// The rows a page's module answers a name with, hidden ones (and those
/// of a module documented on another's page) aside.
fn rows_of(module: &str, name: &str) -> Vec<&'static Row> {
    let path = if module == "core" { "" } else { module };
    crate::table::rows_named(name)
        .filter(|r| {
            let under = crate::modules::by_path(r.module).and_then(|m| m.under);
            (r.module == path || under == Some(path) && !path.is_empty()) && (r.name == name || r.written == name)
        })
        .collect()
}

/// Every call of the name the lines' tables write, one after another.
fn spec_calls(spec: &[&str], name: &str) -> String {
    let begins = format!("{}[", name);
    let calls = spec.iter().filter(|l| l.starts_with("| `")).filter_map(|l| cells(l).into_iter().next());
    calls.flat_map(|c| code_spans(&c)).filter(|c| c.starts_with(&begins)).collect::<Vec<_>>().join(" ")
}

/// A page of the skill for a module's builtins: each as the specification
/// writes its call, the kinds the compiler's table says it takes and
/// answers, how it can fail, and its description's first sentence. `spec`
/// is the module's lines of the specification, `names` what the compiler
/// answers for it.
pub fn builtins_page(module: &str, import: &str, intro: &str, spec: &[&str], names: &[&str]) -> String {
    let mut out = format!("# {}: every builtin's signature\n\n", module);
    if import == "(none)" {
        out.push_str("These need no `use`.\n");
    } else {
        out.push_str(&format!("After `{}`. {}\n", import, intro));
    }
    let mut heading: Option<String> = None;
    let mut told: Vec<String> = Vec::new();
    // the column a table says its defaults in, where it has one
    let mut default_at: Option<usize> = None;
    for line in spec {
        if let Some(h) = line.strip_prefix('#').map(|h| h.trim_start_matches('#').trim()) {
            heading = Some(h.to_string());
            continue;
        }
        if !line.starts_with("| `") {
            if line.starts_with("| ") {
                default_at = cells(line).iter().position(|c| c == "Default");
            }
            continue;
        }
        let row = cells(line);
        // (an options table says its default in a column of its own)
        let what_at = if default_at == Some(1) { 2 } else { 1 };
        let (Some(call), Some(what)) = (row.first(), row.get(what_at)) else { continue };
        let mut said: Vec<String> = Vec::new();
        let mut options: Vec<String> = Vec::new();
        for c in code_spans(call).iter().filter_map(|c| written_call(c)) {
            let rows = rows_of(module, &c.name);
            let s = said_of(&rows, &c);
            if !s.is_empty() && !said.contains(&s) {
                said.push(s);
            }
            // (a name's options are said once, where the page first writes it)
            if !told.contains(&c.name) {
                options.extend(options_of(&rows, &spec_calls(spec, &c.name)));
                told.push(c.name);
            }
        }
        if !options.is_empty() {
            said.push(format!("options `{}`", options.join("`, `")));
        }
        // the lowering's own rows, which a program writes as an operator
        if what.contains("the name is not written") {
            continue;
        }
        if let Some(h) = heading.take() {
            out.push_str(&format!("\n## {}\n\n", h));
        }
        let kinds = if said.is_empty() { String::new() } else { format!(" {}.", said.join("; ")) };
        let mut what = first_sentence(what);
        if let Some(default) = default_at.and_then(|at| row.get(at)) {
            what.push_str(&format!(" Default {}.", default));
        }
        out.push_str(&format!("- {}{} {}\n", call, kinds, what));
    }
    // what the specification tells in its text and no table: by the table
    let mut rest: Vec<String> = Vec::new();
    let mut plain: Vec<&str> = Vec::new();
    for name in names.iter().filter(|n| !told.iter().any(|t| t == *n) && !n.starts_with("__")) {
        let rows = rows_of(module, name);
        if !rows.iter().any(|r| has_kinds(r)) {
            plain.push(name);
            continue;
        }
        let every = Call { name: name.to_string(), given: Vec::new(), goes_on: true };
        rest.push(format!("- `{}[…]` {}.\n", name, said_of(&rows, &every)));
    }
    if !rest.is_empty() || !plain.is_empty() {
        out.push_str("\n## Also\n\n");
        out.push_str(&rest.concat());
        if !plain.is_empty() {
            out.push_str(&format!("- {}\n", plain.iter().map(|n| format!("`{}`", n)).collect::<Vec<_>>().join(", ")));
        }
    }
    out.push_str("\nGenerated by `crow test --docs --write` from the compiler's tables and the language specification. Edit those, not this page.\n");
    out
}

// ── the habits ─────────────────────────────────────────────────────────────

/// The heading of the main page's section whose table is held to Crow.
const HABITS: &str = "## Habits Crow refuses";

/// The section's first `crow` block, the lines each row stands under, and
/// its rows: what another language would write, and what Crow does, each
/// cell's code spans a line apiece.
pub fn habits(page: &str) -> Result<(String, Vec<(String, String)>), String> {
    let section = page.split_once(&format!("\n{}\n", HABITS)).ok_or_else(|| format!("{}/SKILL.md has no section '{}'", DIR, HABITS))?.1;
    let section = section.split("\n## ").next().unwrap_or(section);
    let above = section.split_once("```crow\n").and_then(|(_, rest)| rest.split_once("```")).ok_or_else(|| format!("'{}' opens with no `crow` block", HABITS))?.0;
    let mut rows: Vec<(String, String)> = Vec::new();
    // (below the table's own heading and its rule)
    for line in section.lines().filter(|l| l.starts_with("| ")).skip(1) {
        let row = cells(line);
        let code = |i: usize| row.get(i).map(|c| code_spans(c).join("\n")).filter(|c| !c.is_empty());
        match (code(0), code(1)) {
            (Some(habit), Some(crow)) => rows.push((habit, crow)),
            _ => return Err(format!("a row of '{}' has no code in one of its first two cells: {}", HABITS, line)),
        }
    }
    if rows.is_empty() {
        return Err(format!("'{}' has no table", HABITS));
    }
    Ok((above.to_string(), rows))
}

/// Every row of the habits held to this crow: the left refused by Crow,
/// before the program runs, the right run. Answers what does not hold.
pub fn check_habits(exe: &std::path::Path, dir: &std::path::Path, page: &str) -> Result<(usize, Vec<String>), String> {
    let (above, rows) = habits(page)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {}", dir.display(), e))?;
    let run = |args: &[&str], code: &str| -> Result<(bool, String), String> {
        let file = dir.join("habit.co");
        // (a line that imports stands above the lines every row has)
        let (uses, rest): (Vec<&str>, Vec<&str>) = code.lines().partition(|l| l.starts_with("use "));
        std::fs::write(&file, format!("{}\n{}\n{}\n", uses.join("\n"), above, rest.join("\n"))).map_err(|e| format!("could not write {}: {}", file.display(), e))?;
        let out = std::process::Command::new(exe).args(args).arg("habit.co").current_dir(dir).output().map_err(|e| format!("could not run crow: {}", e))?;
        Ok((out.status.success(), String::from_utf8_lossy(&out.stderr).trim().to_string()))
    };
    let mut wrong = Vec::new();
    for (habit, crow) in &rows {
        let (passed, said) = run(&["build", "--ir"], habit)?;
        if passed {
            wrong.push(format!("`{}` is told as refused, and is not", habit.replace('\n', "⏎")));
        } else if said.contains("a bug in Crow") {
            wrong.push(format!("`{}` is refused as a bug in Crow: {}", habit.replace('\n', "⏎"), said.lines().next().unwrap_or("")));
        }
        let (ran, said) = run(&["run", "-i"], crow)?;
        if !ran {
            wrong.push(format!("`{}` is told as Crow's, and does not run: {}", crow.replace('\n', "⏎"), said.lines().next().unwrap_or("")));
        }
    }
    Ok((rows.len(), wrong))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(code: &str) -> Call {
        written_call(code).unwrap_or_else(|| panic!("`{}` is a call", code))
    }

    /// The pages the binary carries are the skill's files, no more and no
    /// fewer: a page added to the directory and not to `PAGES` would be in
    /// the repository and never printed.
    #[test]
    fn every_file_of_the_skill_is_a_page() {
        fn files(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    files(&p, root, out);
                } else {
                    out.push(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(DIR);
        let mut on_disk = Vec::new();
        files(&root, &root, &mut on_disk);
        on_disk.sort();
        let mut carried: Vec<String> = PAGES.iter().map(|p| p.file.to_string()).collect();
        carried.sort();
        assert_eq!(on_disk, carried);
    }

    /// A page is asked for by a name of its own, has a heading for the list
    /// of topics, and is named on the main page.
    #[test]
    fn every_topic_is_found_from_the_main_page() {
        for (i, p) in PAGES.iter().enumerate() {
            assert!(!PAGES[..i].iter().any(|o| o.topic == p.topic), "two pages for '{}'", p.topic);
            assert!(!title(p.text).is_empty(), "{} has no heading", p.file);
            assert!(i == 0 || PAGES[0].text.contains(&format!("`{}`", p.topic)), "the main page does not name '{}'", p.topic);
        }
        for m in crate::modules::MODULES.iter().filter(|m| m.docs.is_some() && m.under.is_none()) {
            assert!(PAGES.iter().any(|p| p.topic == m.path), "no page for `use {}`", m.path);
        }
    }

    /// The main page opens with what an agent's index reads of it, in the
    /// form skills are written in: a name of its folder's, a description of
    /// at most 1024 characters.
    #[test]
    fn the_main_page_says_when_to_read_it() {
        let header = PAGES[0].text.strip_prefix("---\n").and_then(|t| t.split_once("\n---\n")).expect("a header").0;
        assert!(header.lines().any(|l| l == "name: crow"), "{}", header);
        let description = header.lines().find_map(|l| l.strip_prefix("description: ")).expect("a description");
        assert!((40..=1024).contains(&description.chars().count()), "{} characters", description.chars().count());
        // (YAML reads `: ` in a plain value as a key, and ` #` as a comment)
        assert!(!description.contains(": ") && !description.contains(" #"), "{}", description);
        assert!(!run(&[]).unwrap().starts_with("---"), "the header is the index's, not the reader's");
    }

    #[test]
    fn a_topic_is_printed_and_an_unknown_one_is_told_the_list() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert!(run(&args(&["math"])).unwrap().starts_with("# math"));
        assert!(run(&args(&["web.mail"])).unwrap().starts_with("# web"));
        let two = run(&args(&["tests", "io"])).unwrap();
        assert!(two.contains("# Testing Crow programs") && two.contains("# io"), "{}", two);
        let e = run(&args(&["maths"])).unwrap_err();
        assert!(e.contains("no topic 'maths'") && e.contains("math  "), "{}", e);
        assert!(run(&args(&["--write"])).unwrap_err().contains("takes the folder"));
        assert!(run(&args(&["math", "--write", "x"])).is_err());
        assert!(run(&args(&["--wrte", "x"])).unwrap_err().contains("--wrte"));
    }

    #[test]
    fn the_skill_is_written_where_it_is_asked_for() {
        let dir = std::env::temp_dir().join(format!("crow_guide_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let args = vec!["--write".to_string(), dir.join("skills").to_string_lossy().to_string()];
        for _ in 0..2 {
            run(&args).unwrap();
        }
        for p in PAGES {
            assert_eq!(std::fs::read_to_string(dir.join("skills/crow").join(p.file)).unwrap(), p.text, "{}", p.file);
        }
        // (a skill someone else wrote is theirs)
        let main = dir.join("skills/crow/SKILL.md");
        std::fs::write(&main, "---\nname: crow\n---\n\n# About birds\n").unwrap();
        assert!(run(&args).unwrap_err().contains("another skill's"));
        assert!(std::fs::read_to_string(&main).unwrap().contains("About birds"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_call_is_read_as_the_specification_writes_it() {
        let c = call("slice[arr, start, end]");
        assert_eq!((c.name.as_str(), c.given.len(), c.goes_on), ("slice", 3, false));
        let c = call("moment[year, month, day, hour = 0, tz = 'UTC']");
        assert_eq!((c.given.len(), c.goes_on), (3, false));
        let c = call("zeros[d1, d2, ...]");
        assert_eq!((c.given.len(), c.goes_on), (2, true));
        assert_eq!(call("group[df, 'dept', ['salary', 'mean']]").given.len(), 3);
        assert_eq!(call("now[]").given.len(), 0);
        for no in ["t.year", "a * b", "Upper[x]", "f[x", "f[x]]"] {
            assert!(written_call(no).is_none(), "{}", no);
        }
    }

    #[test]
    fn a_line_of_markdown_is_read_by_its_marks() {
        assert_eq!(code_spans("`a[1]` and ``b `c` d`` and `` `x` ``"), ["a[1]", "b `c` d", "`x`"]);
        assert_eq!(code_spans("`    log[1]` then `open"), ["    log[1]"]);
        assert_eq!(cells("| `a \\| b` | two |"), ["`a | b`", "two"]);
        assert_eq!(cells("| `f(x)` | `f[x]` | |"), ["`f(x)`", "`f[x]`", ""]);
        assert_eq!(first_sentence("The dot (a. b) of `a. b`. And more."), "The dot (a. b) of `a. b`.");
        assert_eq!(first_sentence("A text, e.g. this one"), "A text, e.g. this one.");
        assert_eq!(first_sentence(""), "");
    }

    /// A signature says the table's kinds: what a call takes and answers,
    /// the option that picks another answer, and how it fails.
    #[test]
    fn a_signature_is_the_tables() {
        let said = |module: &str, code: &str| {
            let c = call(code);
            said_of(&rows_of(module, &c.name), &c)
        };
        assert_eq!(said("core", "trim[s]"), "(text) → text");
        assert_eq!(said("core", "floor[n]"), "(int|number|decimal|fraction) → int");
        assert_eq!(said("core", "read[path]"), "(text) → text, can fail with 'io'");
        assert_eq!(said("math", "sum[t]"), "(tensor) → number; (tensor, axis = int) → tensor");
        assert_eq!(said("math", "stack[tensors, axis]"), "(list of tensors, int) or (tensor, int) → tensor");
        assert_eq!(options_of(&rows_of("math", "sum"), ""), Vec::<String>::new());
        assert!(options_of(&rows_of("core", "read"), "").contains(&"timeout = 0.0".to_string()));
        assert!(!options_of(&rows_of("core", "read"), "read[path, timeout = 5.0]").iter().any(|o| o.starts_with("timeout")));
    }

    #[test]
    fn the_habits_are_read_row_by_row() {
        let page = "# x\n\n## Habits Crow refuses\n\n```crow\ntotal = 0\n```\n\n| Else | Crow | |\n|---|---|---|\n| `if total:` `    log[1]` | `if total ne 0` `    log[1]` | a note `not code` |\n\n## Next\n\n| `no` | `row` |\n";
        let (above, rows) = habits(page).unwrap();
        assert_eq!(above, "total = 0\n");
        assert_eq!(rows, [("if total:\n    log[1]".to_string(), "if total ne 0\n    log[1]".to_string())]);
        assert!(habits("# x\n").unwrap_err().contains("no section"));
        // (a row whose code is not marked as code would be held to nothing)
        let bare = page.replace("| `if total:` `    log[1]` |", "| if total: |");
        assert!(habits(&bare).unwrap_err().contains("if total:"));
    }
}
