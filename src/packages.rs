//! `crow install`: a package is a git repository, a version is a tag (or a
//! branch, or a commit), and `crow.lock` pins the commit each dependency
//! checked out and the hash of what was installed, so every install of a
//! project is the same code, and a package changed under the lock is
//! refused before a program reads it (spec, Package Manager). No registry
//! server stands between a program and its dependencies: a dependency
//! names its repository. A project holds one version of a package: two
//! requirements at tags of one major take the higher. A requirer may
//! attest the hash it verified after the version, and the install holds
//! the bytes to it.
//!
//! ```text
//! deps = map[models = 'github.com/agncrow/crow-models@v0.1.0', mine = '../mine']
//! deps = map[models = 'github.com/agncrow/crow-models@v0.1.2#sha256:3f9a…']
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Where a dependency comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// A git repository: its url, the directory inside it that is the
    /// package (empty for its root), and the tag, branch or commit.
    Git { url: String, subdir: String, reference: String },
    /// A directory on this machine, linked as it is (for working on a
    /// package beside the program).
    Local(PathBuf),
}

/// The hosts whose repositories are the first two segments of a path
/// (`github.com/org/repo/sub/dir`): the rest is a directory inside it.
const FORGES: &[&str] = &["github.com", "gitlab.com", "codeberg.org", "bitbucket.org"];

/// A dependency's source, as the crowfile writes it: a local path (`../x`,
/// `/x`, `~/x`), or a repository and a reference after its last `@` —
/// `github.com/org/repo@v1.0.0`, `github.com/org/repo/sub/dir@v1.0.0`,
/// `https://host/repo.git@main`, `file:///path/repo.git@v2`.
pub fn parse(spec: &str) -> Result<Source, String> {
    let (spec, _) = split_attested(spec);
    let spec = spec.as_str();
    if spec.starts_with('.') || spec.starts_with('/') || spec.starts_with('~') {
        let path = match spec.strip_prefix("~/") {
            Some(rest) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest),
            None => PathBuf::from(spec),
        };
        return Ok(Source::Local(path));
    }
    // (no tag, branch or commit begins with a dash, and git reads one that
    // does as an option: `…@-f` had installed the default branch)
    let Some((place, reference)) = spec.rsplit_once('@').filter(|(p, r)| !p.is_empty() && !r.is_empty() && !r.starts_with('-')) else {
        return Err(format!("'{}' names no version: a git dependency ends with @ and a tag, a branch or a commit — 'github.com/org/repo@v1.0.0'", spec));
    };
    if let Some((scheme, rest)) = place.split_once("://") {
        // a url: a directory inside the repository follows a `//`
        let (repo, subdir) = rest.split_once("//").unwrap_or((rest, ""));
        return Ok(Source::Git { url: format!("{}://{}", scheme, repo), subdir: subdir.trim_matches('/').to_string(), reference: reference.to_string() });
    }
    let segments: Vec<&str> = place.split('/').filter(|s| !s.is_empty()).collect();
    let Some(host) = segments.first() else { return Err(format!("'{}' names no repository", spec)) };
    let take = if FORGES.contains(host) { 3 } else { segments.len() };
    if segments.len() < take || segments.len() < 2 {
        return Err(format!("'{}' names no repository: 'github.com/org/repo@v1.0.0'", spec));
    }
    let repo = segments[..take].join("/");
    let repo = repo.strip_suffix(".git").unwrap_or(&repo).to_string();
    Ok(Source::Git { url: format!("https://{}.git", repo), subdir: segments[take..].join("/"), reference: reference.to_string() })
}

/// A dependency's source after its version, as the crowfile wrote it, and
/// the hash a requirer attested after a `#` (`…@v0.1.2#sha256:3f9a…`).
pub fn split_attested(spec: &str) -> (String, Option<String>) {
    match spec.split_once('#') {
        Some((bare, hash)) if hash.starts_with("sha256:") => (bare.to_string(), Some(hash.to_string())),
        _ => (spec.to_string(), None),
    }
}

/// One line of `crow.lock`: a dependency's source as the crowfile wrote
/// it, the commit it checked out, and the hash of what was installed
/// (`tree_hash`; empty in a lock written before hashes were).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Entry {
    pub spec: String,
    pub commit: String,
    pub hash: String,
}

/// `crow.lock`: each dependency's name and its entry.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Lock {
    pub entries: BTreeMap<String, Entry>,
}

impl Lock {
    pub fn read(path: &Path) -> Lock {
        let mut entries = BTreeMap::new();
        for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // name = 'spec' commit sha256:…
            let Some((name, rest)) = line.split_once('=') else { continue };
            let rest = rest.trim();
            let Some(rest) = rest.strip_prefix('\'') else { continue };
            let Some((spec, rest)) = rest.split_once('\'') else { continue };
            let mut words = rest.split_whitespace();
            let commit = words.next().unwrap_or("").to_string();
            let hash = words.next().unwrap_or("").to_string();
            entries.insert(name.trim().to_string(), Entry { spec: spec.to_string(), commit, hash });
        }
        Lock { entries }
    }

    pub fn text(&self) -> String {
        let mut out = String::from("# crow.lock — the commit each dependency checked out, and the hash of what was installed; commit this file\n");
        for (name, e) in &self.entries {
            out.push_str(&format!("{} = '{}' {} {}\n", name, e.spec, e.commit, e.hash));
        }
        out
    }
}

/// The hash of a package as installed: every file under the directory but
/// git's own and the install's marker, by its path and its bytes, in path
/// order (`sha256:` and the hex).
pub fn tree_hash(dir: &Path) -> Result<String, String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| format!("{}: {}", dir.display(), e))?.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if name == ".git" || name == MARKER {
                continue;
            }
            if p.is_dir() {
                walk(&p, base, out)?;
            } else if p.is_file() {
                out.push((p.strip_prefix(base).unwrap_or(&p).to_string_lossy().to_string(), p.clone()));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    let mut manifest = String::new();
    for (rel, path) in files {
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
        let digest = crow_runtime::sys::hash(&crow_runtime::sys::Bytes(bytes), "sha256")?;
        manifest.push_str(&format!("{} {}\n", rel, digest));
    }
    Ok(format!("sha256:{}", crow_runtime::hash::hash(&manifest, "sha256")?))
}

/// The installed packages held to the lock: one whose files no longer
/// hash as the lock recorded is refused, before a program reads any of
/// it. A linked package (a local path) is not held; a lock written
/// before hashes were holds nothing.
pub fn verify(root: &Path) -> Result<(), String> {
    let lock = Lock::read(&root.join("crow.lock"));
    for (name, e) in &lock.entries {
        if e.hash.is_empty() {
            continue;
        }
        let dest = root.join("crow_modules").join(name);
        if dest.is_symlink() || !dest.is_dir() {
            continue;
        }
        let now = tree_hash(&dest)?;
        if now != e.hash {
            return Err(format!(
                "crow_modules/{} differs from what crow.lock installed ({} at {}): run `crow install` to restore it, or change the package where it lives",
                name,
                e.spec,
                &e.commit[..e.commit.len().min(12)]
            ));
        }
    }
    Ok(())
}

thread_local! {
    /// The project roots this thread has verified: once each.
    static VERIFIED: std::cell::RefCell<std::collections::HashSet<PathBuf>> = std::cell::RefCell::new(std::collections::HashSet::new());
}

/// `verify`, once per project root in a thread (every command that reads
/// a program calls it where a `use` is expanded).
pub fn verified(root: &Path) -> Result<(), String> {
    let seen = VERIFIED.with(|v| v.borrow().contains(root));
    if seen {
        return Ok(());
    }
    verify(root)?;
    VERIFIED.with(|v| v.borrow_mut().insert(root.to_path_buf()));
    Ok(())
}

/// A dependency's name is the folder it is installed in under
/// `crow_modules/`, and what `use` names: one folder's name and no path. A
/// package's crowfile is read by the install too, and may compute its
/// names: `../../notes` had deleted that folder of the reader's and
/// installed over it, and `..` the project itself.
fn folder_name(name: &str, by: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err(format!("{} names a dependency '{}': a dependency's name is the folder it is installed in under crow_modules/, one folder's name and no path", by, name.escape_debug()));
    }
    Ok(())
}

/// A tag read as a version: `v1.2.3` or `1.2.3`, its three numbers; none
/// for a branch, a commit or any other tag.
fn version(reference: &str) -> Option<(u64, u64, u64)> {
    let digits = reference.strip_prefix('v').unwrap_or(reference);
    let mut parts = digits.split('.');
    let (a, b, c) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?, c.parse().ok()?))
}

/// Which of two sources of one package the project takes: the higher of
/// two tags of one repository and one major (`Some(true)` when the second
/// is), neither where they are of different majors, of different
/// repositories, or branches or commits — then the project cannot hold
/// both, and the install is refused naming who wanted each.
fn higher(have: &str, want: &str) -> Option<bool> {
    let (Ok(Source::Git { url: u1, subdir: d1, reference: r1 }), Ok(Source::Git { url: u2, subdir: d2, reference: r2 })) = (parse(have), parse(want)) else { return None };
    if u1 != u2 || d1 != d2 {
        return None;
    }
    let (v1, v2) = (version(&r1)?, version(&r2)?);
    if v1.0 != v2.0 {
        return None;
    }
    Some(v2 > v1)
}

/// The folder a local source names, as the install links it: the path
/// read from the project's root (a package's own relative path is made
/// absolute from the package's folder before it is queued), its links
/// followed; none for a repository, or for a path where no folder is.
fn folder_of(root: &Path, spec: &str) -> Option<PathBuf> {
    match parse(spec).ok()? {
        Source::Local(path) => std::fs::canonicalize(root.join(path)).ok(),
        Source::Git { .. } => None,
    }
}

/// Whether two sources of one package are one: the same text, or two
/// local paths naming one folder — the project's `../../packages/lory`
/// and its package game's own `../lory`, read from game's folder. Compared
/// as text, one folder spelled two ways had been refused as two sources.
fn one_source(root: &Path, have: &str, want: &str) -> bool {
    have == want || folder_of(root, have).is_some_and(|f| folder_of(root, want).as_ref() == Some(&f))
}

/// A source's version, as a message names it: the reference after its `@`.
fn version_of(spec: &str) -> String {
    spec.rsplit_once('@').map_or(spec.to_string(), |(_, r)| r.to_string())
}

/// Git, run on the repository its arguments and its directory name, and no
/// other: a git that runs crow — a hook, `git rebase --exec` — tells its
/// children which repository and index are its own, and `crow install` from
/// one had checked a dependency's tag out in the reader's repository.
fn git(args: &[&str], dir: Option<&Path>) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args);
    for own in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_COMMON_DIR", "GIT_NAMESPACE", "GIT_PREFIX"] {
        cmd.env_remove(own);
    }
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let out = cmd.output().map_err(|e| format!("git: {}", e))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// A package's files copied into its place under crow_modules: all but its
/// `.git` and every `crow_modules/` in it — the links its repository keeps
/// to the packages it is written over, and its examples to it, while they
/// are worked on — since `crow install` puts its dependencies beside it,
/// flat. Copied with them, kg's link to magpie had become a second magpie
/// inside kg, whose files took the prefixes of the magpie beside it:
/// "declared twice", for every name; and an example's link back to its
/// package had been followed round until the path was too long.
///
/// Any other link is the file or the folder it names, where that lies in
/// the checkout (`within`). One that leaves it is refused, naming it:
/// followed, the install had copied the reader's own files into the
/// package (`data -> /Users/me/notes`).
fn copy_package(from: &Path, to: &Path, within: &Path) -> Result<(), String> {
    let within = std::fs::canonicalize(within).map_err(|e| format!("{}: {}", within.display(), e))?;
    copy_folder(from, to, from, &within, &mut Vec::new())
}

/// One folder of `copy_package`'s; `open` holds the folders being copied,
/// as they lie, the outermost first.
fn copy_folder(from: &Path, to: &Path, package: &Path, within: &Path, open: &mut Vec<PathBuf>) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {}", to.display(), e))?;
    open.push(std::fs::canonicalize(from).map_err(|e| format!("{}: {}", from.display(), e))?);
    for entry in std::fs::read_dir(from).map_err(|e| format!("{}: {}", from.display(), e))?.flatten() {
        let name = entry.file_name();
        if name == ".git" || name == "crow_modules" {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        if src.is_symlink() {
            let shown = src.strip_prefix(package).unwrap_or(&src).display().to_string();
            let names = std::fs::read_link(&src).map(|p| p.display().to_string()).unwrap_or_default();
            let wrong = match std::fs::canonicalize(&src) {
                Ok(real) if !real.starts_with(within) => Some("which is outside its repository"),
                Ok(real) if open.contains(&real) => Some("a folder it lies in"),
                Ok(_) => None,
                Err(_) => Some("and nothing is there"),
            };
            if let Some(wrong) = wrong {
                return Err(format!("its '{}' is a link to '{}', {}: a package is the files of its own repository", shown, names, wrong));
            }
        }
        if src.is_dir() {
            copy_folder(&src, &dst, package, within, open)?;
        } else {
            std::fs::copy(&src, &dst).map_err(|e| format!("{}: {}", src.display(), e))?;
        }
    }
    open.pop();
    Ok(())
}

/// The file inside an installed package that says what it is: its source
/// and its commit, so an install that has them already fetches nothing.
const MARKER: &str = ".crow-package";

/// Install `deps` (name → source, as the crowfile writes them) into
/// `root/crow_modules/`, pinned by `root/crow.lock`: a dependency the lock
/// holds checks out the locked commit, and one it does not — or one named
/// in `update`, or every one with `update_all` — takes what its reference
/// names now, and the lock records it. Each package's own dependencies —
/// its crowfile's, which `deps_of` reads — are installed beside it, flat,
/// and locked the same way; one package wanted at two sources is refused,
/// naming who wanted each: a project holds one version of a package. What
/// each did, one line each.
pub fn install(
    root: &Path,
    deps: &[(String, String)],
    update: &[String],
    update_all: bool,
    deps_of: &dyn Fn(&Path) -> Result<Vec<(String, String)>, String>,
) -> Result<Vec<String>, String> {
    let modules = root.join("crow_modules");
    let lock_path = root.join("crow.lock");
    let old = Lock::read(&lock_path);
    // (a name that is none of theirs had been passed over: `--update
    // modles` said "done", and `models` stayed where it was)
    if let Some(name) = update.iter().find(|u| !deps.iter().any(|(n, _)| n == *u) && !old.entries.contains_key(*u)) {
        let mut held: Vec<&str> = deps.iter().map(|(n, _)| n.as_str()).chain(old.entries.keys().map(|n| n.as_str())).collect();
        held.sort();
        held.dedup();
        return Err(format!("no dependency is named '{}': the project's are {}", name, held.join(", ")));
    }
    std::fs::create_dir_all(&modules).map_err(|e| format!("crow_modules/: {}", e))?;
    let mut lock = Lock::default();
    let mut said: Vec<String> = Vec::new();
    let who = |by: &Option<String>| by.as_ref().map(|p| format!("the package {}", p)).unwrap_or_else(|| "the project".to_string());
    // what a requirer attested a version hashes to, held to the bytes once
    // the package is installed (and to every other attestation of it)
    let attested = |name: &str, hash: &Option<String>, by: &Option<String>, lock: &Lock, modules: &Path| -> Result<(), String> {
        let (Some(expected), Some(e)) = (hash, lock.entries.get(name)) else { return Ok(()) };
        if *expected != e.hash {
            let _ = std::fs::remove_dir_all(modules.join(name));
            return Err(format!(
                "{} at {} does not hash as {} attested — {} attested, {} installed: the version's content is not what was verified, so check the repository before changing the attestation",
                name,
                version_of(&e.spec),
                who(by),
                expected,
                e.hash
            ));
        }
        Ok(())
    };
    // two versions of one package: the higher of one major is taken for
    // both, and the install says so, once
    let joined = |said: &mut Vec<String>, name: &str, have: &str, first: &Option<String>, want: &str, by: &Option<String>, taken: &str| {
        let line = format!("{}: {} wanted by {}, {} by {} — {} taken for both", name, version_of(have), who(first), version_of(want), who(by), version_of(taken));
        if !said.contains(&line) {
            said.push(line);
        }
    };
    // the packages wanted at a version higher than the one met first, each
    // with its higher source and who asked for it: the project's
    // dependencies are read again from the start with the higher in its
    // place, so what the lower version asked for is nobody's. (Carried on
    // with, the lower version's own dependencies had stayed installed and
    // locked, and one the two versions want at different majors had been
    // refused as "wanted at two sources … by the package a … by the
    // package a".)
    let mut raised: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
    // those of them let go again, once each, so that two packages that undo
    // each other's version end
    let mut let_go: BTreeSet<String> = BTreeSet::new();
    // what this install has put in place: each package's source, and what
    // its crowfile asks for
    let mut placed: BTreeMap<String, (String, Vec<(String, String)>)> = BTreeMap::new();
    let wanted = 'read: loop {
        // the project's dependencies, then each package's own as they are
        // met: name, source, and the package that asked (none: the project)
        let mut queue: std::collections::VecDeque<(String, String, Option<String>)> = deps.iter().map(|(n, s)| (n.clone(), s.clone(), None)).collect();
        let mut wanted: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
        // (said once the reading ends: a version raised later may ask for
        // the one the others do)
        let mut refused: Option<String> = None;
        while let Some((name, spec, by)) = queue.pop_front() {
            folder_name(&name, &who(&by))?;
            let (spec, hash) = split_attested(&spec);
            if let Some((have, first)) = wanted.get(&name).cloned() {
                // (one source however it is spelled: a local path by the
                // folder it names)
                if one_source(root, &have, &spec) {
                    attested(&name, &hash, &by, &lock, &modules)?;
                    continue;
                }
                match higher(&have, &spec) {
                    Some(true) => {
                        joined(&mut said, &name, &have, &first, &spec, &by, &spec);
                        raised.insert(name, (spec, by));
                        continue 'read;
                    }
                    // (a hash attested after the lower version is of its
                    // bytes, not of the ones taken: held to these, a right
                    // one had been refused where the higher was met first)
                    Some(false) => {
                        joined(&mut said, &name, &have, &first, &spec, &by, &have);
                        continue;
                    }
                    None => {
                        refused.get_or_insert_with(|| {
                            format!(
                                "{} is wanted at two sources — '{}' by {} and '{}' by {}: a project holds one version of a package, and only tags of one major can be joined (the higher is taken), so name the one they can share",
                                name,
                                have,
                                who(&first),
                                spec,
                                who(&by)
                            )
                        });
                        continue;
                    }
                }
            }
            // (one folder on a Mac's disk, which tells no capitals apart: the
            // second had been installed over the first, and every command
            // after said to run the install that had done it)
            if let Some((other, (_, first))) = wanted.iter().find(|(n, _)| **n != name && n.to_lowercase() == name.to_lowercase()) {
                refused.get_or_insert_with(|| {
                    format!(
                        "'{}' by {} and '{}' by {} differ in capitals alone, and are one folder in crow_modules/ on a disk that tells no capitals apart: give one of them another name",
                        other,
                        who(first),
                        name,
                        who(&by)
                    )
                });
                continue;
            }
            let (spec, hash, by) = match raised.get(&name) {
                Some((higher_spec, asker)) if higher(&spec, higher_spec) == Some(true) => (higher_spec.clone(), None, asker.clone()),
                _ => (spec, hash, by),
            };
            wanted.insert(name.clone(), (spec.clone(), by.clone()));
            let here = placed.get(&name).filter(|(s, _)| *s == spec).map(|(_, asks)| asks.clone());
            let asks = match here {
                Some(asks) => asks,
                None => {
                    let refresh = update_all || update.contains(&name);
                    lock.entries.remove(&name);
                    let (dest, line) = install_one(&root.to_path_buf(), &modules, &name, &spec, &old, refresh, &mut lock, &mut said)?;
                    if let Some(line) = line {
                        said.push(match &by {
                            Some(p) => format!("{} (for {})", line, p),
                            None => line,
                        });
                    }
                    // its own dependencies, a path it names read from where it is
                    let real = std::fs::canonicalize(&dest).unwrap_or(dest.clone());
                    let mut asks = Vec::new();
                    for (n, s) in deps_of(&real)? {
                        let s = match parse(&s)? {
                            Source::Local(p) if p.is_relative() => real.join(p).display().to_string(),
                            _ => s,
                        };
                        asks.push((n, s));
                    }
                    placed.insert(name.clone(), (spec.clone(), asks.clone()));
                    asks
                }
            };
            attested(&name, &hash, &by, &lock, &modules)?;
            queue.extend(asks.into_iter().map(|(n, s)| (n, s, Some(name.clone()))));
        }
        // a version raised for a package whose own version was raised after,
        // and which asks for it no more, is nobody's: read again without it
        let stale: Vec<String> = raised
            .iter()
            .filter(|(n, (spec, by))| {
                let asks = |p: &String| wanted.contains_key(p) && placed.get(p).is_some_and(|(_, asks)| asks.iter().any(|(a, s)| a == *n && split_attested(s).0 == *spec));
                !let_go.contains(*n) && by.as_ref().is_some_and(|p| !asks(p))
            })
            .map(|(n, _)| n.clone())
            .collect();
        if !stale.is_empty() {
            for name in stale {
                raised.remove(&name);
                said.retain(|l| !(l.starts_with(&format!("{}: ", name)) && l.ends_with("taken for both")));
                let_go.insert(name);
            }
            continue 'read;
        }
        if let Some(e) = refused {
            return Err(e);
        }
        break wanted;
    };
    // what a version not taken asked for, and nothing else does, is put
    // back out
    for name in placed.keys().filter(|n| !wanted.contains_key(*n)) {
        lock.entries.remove(name);
        make_room(&modules.join(name), name)?;
        said.push(format!("{}: taken out again — only a version that was not taken asked for it", name));
    }
    // (written whole, and only where it says something else: an install
    // with nothing to do had emptied it on a full disk, every pin with it)
    let text = lock.text();
    if std::fs::read_to_string(&lock_path).ok().as_deref() != Some(text.as_str()) {
        crate::write_whole(&lock_path, &text).map_err(|e| format!("crow.lock: {}", e))?;
    }
    Ok(said)
}

/// What stands in a dependency's place under crow_modules/ taken out for
/// what is to stand there: a link, an empty folder, or a package an install
/// copied there (it holds `MARKER`). Anything else is the reader's own and
/// is refused, by its name: it had been deleted without a word.
fn make_room(dest: &Path, name: &str) -> Result<(), String> {
    let Ok(found) = std::fs::symlink_metadata(dest) else { return Ok(()) };
    let gone = if found.is_symlink() {
        std::fs::remove_file(dest).or_else(|_| std::fs::remove_dir(dest))
    } else if dest.join(MARKER).is_file() {
        std::fs::remove_dir_all(dest)
    } else if std::fs::remove_dir(dest).is_ok() {
        Ok(())
    } else {
        return Err(format!("{}: `crow install` did not put what is at crow_modules/{} there, and would take its place: move it away, and install again", name, name));
    };
    gone.map_err(|e| format!("{}: {}", dest.display(), e))
}

/// A package copied beside its place put there: with the marker that says
/// what it is, once what stands there is out of the way.
fn put_in_place(part: &Path, dest: &Path, name: &str, marker: &str) -> Result<(), String> {
    std::fs::write(part.join(MARKER), marker).map_err(|e| format!("{}: {}", name, e))?;
    make_room(dest, name)?;
    std::fs::rename(part, dest).map_err(|e| format!("{}: {}", name, e))
}

/// One dependency installed (or found installed): where it is, and the
/// line that says what was done (a warning about a moved tag goes straight
/// to `said`).
#[allow(clippy::too_many_arguments)]
fn install_one(
    root: &PathBuf,
    modules: &Path,
    name: &str,
    spec: &str,
    old: &Lock,
    refresh: bool,
    lock: &mut Lock,
    said: &mut Vec<String>,
) -> Result<(PathBuf, Option<String>), String> {
    let dest = modules.join(name);
    match parse(spec)? {
        Source::Local(path) => {
            let abs = std::fs::canonicalize(root.join(&path)).map_err(|_| format!("{}: no directory at '{}'", name, spec))?;
            // (the link in place of the folder it names had named itself,
            // and the folder was gone)
            if !dest.is_symlink() && std::fs::canonicalize(&dest).is_ok_and(|d| abs.starts_with(&d)) {
                return Err(format!("{}: '{}' lies where its link would stand, crow_modules/{}: keep it outside crow_modules/", name, spec, name));
            }
            #[cfg(unix)]
            {
                make_room(&dest, name)?;
                std::os::unix::fs::symlink(&abs, &dest).map_err(|e| format!("{}: {}", name, e))?;
            }
            #[cfg(not(unix))]
            {
                let part = crate::home::Transient(modules.join(format!(".part-{}", name)));
                let _ = std::fs::remove_dir_all(&part.0);
                copy_package(&abs, &part.0, &abs).map_err(|e| format!("{}: {}", name, e))?;
                put_in_place(&part.0, &dest, name, &format!("{}\n", spec))?;
            }
            Ok((dest, Some(format!("{}: linked to {}", name, abs.display()))))
        }
        Source::Git { url, subdir, reference } => {
            let locked = old.entries.get(name).filter(|e| e.spec == spec && !refresh).map(|e| e.commit.clone());
            let have = std::fs::read_to_string(dest.join(MARKER)).unwrap_or_default();
            // installed as the lock says, and hashing as it recorded (a
            // package changed under the lock is fetched again, restored)
            if let Some(commit) = &locked
                && have.lines().take(2).collect::<Vec<_>>() == vec![spec, commit.as_str()]
            {
                let recorded = old.entries.get(name).map(|e| e.hash.clone()).unwrap_or_default();
                let now = tree_hash(&dest)?;
                if recorded.is_empty() || recorded == now {
                    lock.entries.insert(name.to_string(), Entry { spec: spec.to_string(), commit: commit.clone(), hash: now });
                    return Ok((dest, Some(format!("{}: {} at {} (installed)", name, spec, &commit[..commit.len().min(12)]))));
                }
                said.push(format!("{}: changed since it was installed — restored", name));
            }
            // the clone, and the package copied out of it: neither is kept,
            // however this ends (one whose tag was not there had stayed)
            let (cloned, copied) = (crate::home::Transient(modules.join(format!(".fetch-{}", name))), crate::home::Transient(modules.join(format!(".part-{}", name))));
            let (fetch, part) = (&cloned.0, &copied.0);
            for left in [fetch, part] {
                let _ = std::fs::remove_dir_all(left);
            }
            let fetch_s = fetch.to_string_lossy().to_string();
            let commit = match &locked {
                // (`--` ends what git reads as an option before the url, and
                // as a tag, a branch or a commit after the reference: a
                // reference no tag had but a file did, `…@docs`, had checked
                // out the file and installed the default branch)
                Some(commit) => {
                    git(&["clone", "--quiet", "--no-checkout", "--", &url, &fetch_s], None).map_err(|e| format!("{}: cannot fetch {}: {}", name, url, e))?;
                    git(&["checkout", "--quiet", commit, "--"], Some(fetch)).map_err(|e| format!("{}: the locked commit {} is not in {}: {}", name, commit, url, e))?;
                    commit.clone()
                }
                None => {
                    git(&["clone", "--quiet", "--", &url, &fetch_s], None).map_err(|e| format!("{}: cannot fetch {}: {}", name, url, e))?;
                    git(&["checkout", "--quiet", &reference, "--"], Some(fetch)).map_err(|_| format!("{}: {} has no tag, branch or commit '{}'", name, url, reference))?;
                    git(&["rev-parse", "HEAD"], Some(fetch))?
                }
            };
            // a tag moved since the lock was written: the lock wins, and
            // the install says so
            if locked.is_some()
                && let Ok(now) = git(&["rev-parse", &format!("{}^{{commit}}", reference)], Some(fetch))
                && now != commit
            {
                said.push(format!("{}: '{}' now names {}, the lock keeps {} — `crow install --update {}` takes it", name, reference, &now[..now.len().min(12)], &commit[..commit.len().min(12)], name));
            }
            let package = if subdir.is_empty() { fetch.clone() } else { fetch.join(&subdir) };
            if !package.is_dir() {
                return Err(format!("{}: {} has no directory '{}' at {}", name, url, subdir, reference));
            }
            // (a link, or a path of `..`, may lead out of the repository: the
            // reader's own files had been installed as the package's)
            if !matches!((std::fs::canonicalize(&package), std::fs::canonicalize(fetch)), (Ok(p), Ok(f)) if p.starts_with(&f)) {
                return Err(format!("{}: its directory '{}' is outside its repository: a package is the files of its own repository", name, subdir));
            }
            copy_package(&package, part, fetch).map_err(|e| format!("{}: {}", name, e))?;
            let hash = tree_hash(part)?;
            // the lock's hash for this commit, when it has one, is what the
            // bytes must be: a commit's content cannot change, so a
            // difference is the fetch, not the package
            if let Some(e) = old.entries.get(name).filter(|e| e.spec == spec && e.commit == commit && !e.hash.is_empty() && e.hash != hash) {
                return Err(format!("{}: {} at {} does not hash as crow.lock recorded — {} recorded, {} fetched: the content of a commit cannot change, so the fetch is not the package the lock pinned", name, spec, &commit[..commit.len().min(12)], e.hash, hash));
            }
            put_in_place(part, &dest, name, &format!("{}\n{}\n{}\n", spec, commit, hash))?;
            let line = format!("{}: {} at {}", name, spec, &commit[..commit.len().min(12)]);
            lock.entries.insert(name.to_string(), Entry { spec: spec.to_string(), commit, hash });
            Ok((dest, Some(line)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dependency_names_its_repository_and_version() {
        assert_eq!(
            parse("github.com/agncrow/crow-models@v0.1.0").unwrap(),
            Source::Git { url: "https://github.com/agncrow/crow-models.git".into(), subdir: String::new(), reference: "v0.1.0".into() }
        );
        assert_eq!(
            parse("github.com/agncrow/crow/packages/models@v0.6.0").unwrap(),
            Source::Git { url: "https://github.com/agncrow/crow.git".into(), subdir: "packages/models".into(), reference: "v0.6.0".into() }
        );
        assert_eq!(
            parse("file:///tmp/repo.git//pkg@main").unwrap(),
            Source::Git { url: "file:///tmp/repo.git".into(), subdir: "pkg".into(), reference: "main".into() }
        );
        assert_eq!(parse("../mine").unwrap(), Source::Local(PathBuf::from("../mine")));
        assert!(parse("github.com/agncrow/crow-models").unwrap_err().contains("names no version"));
        assert!(parse("github.com/agncrow/crow-models@-f").unwrap_err().contains("names no version"), "an option of git's is no version");
    }

    /// A reference is a tag, a branch (one only the remote has too) or a
    /// commit: one that is none of them and names a file of the repository
    /// is refused, where git had checked the file out and the default
    /// branch had been installed.
    #[test]
    fn a_reference_is_a_tag_a_branch_or_a_commit_and_never_a_file() {
        let base = std::env::temp_dir().join(format!("crow_pkg_reference_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bare = tagged_repo(&base);
        let project = base.join("app");
        std::fs::create_dir_all(&project).unwrap();
        git(&["branch", "steady", "v0.1.0"], Some(&bare)).unwrap();
        let commit = git(&["rev-parse", "v0.1.1^{commit}"], Some(&bare)).unwrap();
        let at = |reference: &str| vec![("models".to_string(), format!("file://{}//models@{}", bare.display(), reference))];
        let line = || std::fs::read_to_string(project.join("crow_modules/models/line.co")).unwrap();
        for (reference, holds) in [("v0.1.1", "* 1.0"), ("steady", "return b - a"), (commit.as_str(), "* 1.0"), (&commit[..9], "* 1.0"), ("v1.0.0", "* 2.0")] {
            install(&project, &at(reference), &[], false, &none).unwrap();
            assert!(line().contains(holds), "{}: {}", reference, line());
        }
        let err = install(&project, &at("models"), &[], false, &none).unwrap_err();
        assert!(err.contains("has no tag, branch or commit 'models'"), "{}", err);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_lock_reads_back_what_it_wrote() {
        let mut lock = Lock::default();
        lock.entries.insert("models".into(), Entry { spec: "github.com/a/b@v1".into(), commit: "abc123".into(), hash: "sha256:00".into() });
        let dir = std::env::temp_dir().join(format!("crow_lock_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("crow.lock"), lock.text()).unwrap();
        assert_eq!(Lock::read(&dir.join("crow.lock")), lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No package's crowfile: no dependencies of its own.
    fn none(_: &Path) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    /// A package's own dependencies install beside it and are locked, and a
    /// package of the project reaches them; one package wanted at two
    /// sources is refused, naming who wanted each
    #[test]
    fn a_packages_own_dependencies_install_beside_it() {
        let base = std::env::temp_dir().join(format!("crow_pkg_deps_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (models, market, project) = (base.join("models"), base.join("market"), base.join("app"));
        for d in [&models, &market, &project] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(market.join("bars.co"), "fn close[x]\n    return x\n").unwrap();
        std::fs::write(models.join("crowfile"), "deps = map[market = '../market']\n").unwrap();
        std::fs::write(models.join("fit.co"), "use market.bars\nfn fit[x]\n    return bars.close[x] * 2\n").unwrap();
        let deps = vec![("models".to_string(), models.display().to_string())];
        let said = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap();
        assert!(said.iter().any(|l| l.starts_with("market: linked to") && l.ends_with("(for models)")), "{:?}", said);
        assert!(project.join("crow_modules/market/bars.co").exists());
        // the program uses models, whose fit uses market beside it
        std::fs::write(project.join("main.co"), "use models.fit\nlog[fit.fit[21]]\n").unwrap();
        let stmts = crate::build(&std::fs::read_to_string(project.join("main.co")).unwrap()).unwrap();
        let expanded = crate::expand_module_imports(&stmts, &project, &mut std::collections::HashSet::new());
        let it = crate::ir_interp::run_script(&expanded, "main").unwrap();
        let _ = it;
        // two sources for one package: refused, naming both
        let other = base.join("market2");
        std::fs::create_dir_all(&other).unwrap();
        let deps = vec![("market".to_string(), other.display().to_string()), ("models".to_string(), models.display().to_string())];
        let err = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap_err();
        assert!(err.contains("market is wanted at two sources") && err.contains("by the project") && err.contains("by the package models"), "{}", err);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A name that is a path is refused before anything of the install is
    /// touched: a package whose crowfile computed `../../notes` had that
    /// folder deleted and its dependency installed there, and `..` deleted
    /// the project.
    #[test]
    fn a_name_that_is_a_path_is_refused_and_touches_nothing() {
        let base = std::env::temp_dir().join(format!("crow_pkg_names_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (wide, other, project, notes) = (base.join("wide"), base.join("other"), base.join("app"), base.join("notes"));
        for d in [&wide, &other, &project, &notes] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(notes.join("mine.txt"), "the reader's own").unwrap();
        std::fs::write(project.join("main.co"), "log[1]\n").unwrap();
        let deps = vec![("wide".to_string(), "../wide".to_string())];
        for name in ["../../notes", "..", ".", "", "a/b", "a\\\\b", ".fetch-wide"] {
            std::fs::write(wide.join("crowfile"), format!("deps = map[['{}'], ['../other']]\n", name)).unwrap();
            let err = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap_err();
            assert!(err.starts_with("the package wide names a dependency '") && err.contains("one folder's name and no path"), "{:?}: {}", name, err);
            assert_eq!(std::fs::read_to_string(notes.join("mine.txt")).unwrap(), "the reader's own", "{:?}", name);
            assert!(project.join("main.co").is_file(), "{:?}", name);
        }
        // the project's own names are held to it too
        let err = install(&project, &[("../notes".to_string(), "../other".to_string())], &[], false, &none).unwrap_err();
        assert!(err.starts_with("the project names a dependency '../notes'"), "{}", err);
        assert!(notes.join("mine.txt").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// One folder spelled two ways is one source: the project's
    /// `../../packages/lory` and its package game's own `../lory`, read
    /// from game's folder, name one folder, linked once into the project's
    /// crow_modules/ and nothing written into game's. Compared as text,
    /// they had been refused as two sources (Lory's examples beside its
    /// packages, Myna's drawn). Two folders are still two.
    #[cfg(unix)]
    #[test]
    fn one_folder_spelled_two_ways_is_one_source() {
        let base = std::env::temp_dir().join(format!("crow_pkg_one_folder_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (lory, game, project) = (base.join("packages/lory"), base.join("packages/game"), base.join("examples/drift"));
        for d in [&lory, &game, &project] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(lory.join("main.co"), "fn one[]\n    return 1\n").unwrap();
        std::fs::write(game.join("crowfile"), "name = 'game'\ndeps = map[lory = '../lory']\n").unwrap();
        std::fs::write(game.join("main.co"), "use lory\nfn two[]\n    return lory.one[] + 1\n").unwrap();
        let deps = vec![("lory".to_string(), "../../packages/lory".to_string()), ("game".to_string(), "../../packages/game".to_string())];
        let said = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap();
        assert_eq!(said.iter().filter(|l| l.starts_with("lory: linked to")).count(), 1, "{:?}", said);
        assert_eq!(std::fs::canonicalize(project.join("crow_modules/lory")).unwrap(), std::fs::canonicalize(&lory).unwrap());
        assert!(!game.join("crow_modules").exists(), "nothing is written into the package's own folder");
        // two packages' spellings of it, from two folders, and none the
        // project's: one source too
        let kite = base.join("packages/kite");
        std::fs::create_dir_all(&kite).unwrap();
        std::fs::write(kite.join("crowfile"), "name = 'kite'\ndeps = map[lory = '../lory']\n").unwrap();
        let packages_only = vec![("game".to_string(), "../../packages/game".to_string()), ("kite".to_string(), "../../packages/kite".to_string())];
        let said = install(&project, &packages_only, &[], false, &crate::crowfile_deps).unwrap();
        assert_eq!(said.iter().filter(|l| l.starts_with("lory: linked to")).count(), 1, "{:?}", said);
        // two folders are two sources, refused naming who wanted each
        std::fs::create_dir_all(base.join("packages/lory2")).unwrap();
        std::fs::write(game.join("crowfile"), "name = 'game'\ndeps = map[lory = '../lory2']\n").unwrap();
        let err = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap_err();
        assert!(err.contains("lory is wanted at two sources") && err.contains("by the project") && err.contains("by the package game"), "{}", err);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A repository with two tags of one major and one of another, bare,
    /// for the tests of versions and attestations.
    fn tagged_repo(base: &Path) -> PathBuf {
        let (work, bare) = (base.join("work"), base.join("remote.git"));
        std::fs::create_dir_all(work.join("models")).unwrap();
        let g = |args: &[&str], dir: &Path| git(&[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(), Some(dir)).unwrap();
        g(&["init", "--quiet"], &work);
        for (tag, body) in [("v0.1.0", "fn slope[a, b]\n    return b - a\n"), ("v0.1.1", "fn slope[a, b]\n    return (b - a) * 1.0\n"), ("v1.0.0", "fn slope[a, b]\n    return (b - a) * 2.0\n")] {
            std::fs::write(work.join("models/line.co"), body).unwrap();
            g(&["add", "."], &work);
            g(&["commit", "--quiet", "-m", tag], &work);
            g(&["tag", tag], &work);
        }
        git(&["clone", "--quiet", "--bare", &work.to_string_lossy(), &bare.to_string_lossy()], None).unwrap();
        bare
    }

    /// Two requirements of one package at tags of one major take the
    /// higher, saying so; tags of two majors are refused naming both.
    #[test]
    fn the_higher_of_two_tags_of_one_major_is_taken() {
        let base = std::env::temp_dir().join(format!("crow_pkg_versions_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bare = tagged_repo(&base);
        let (project, vectors) = (base.join("app"), base.join("vectors"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&vectors).unwrap();
        let at = |tag: &str| format!("file://{}//models@{}", bare.display(), tag);
        // the project wants v0.1.0, a package beside it wants v0.1.1
        std::fs::write(vectors.join("crowfile"), format!("deps = map[models = '{}']\n", at("v0.1.1"))).unwrap();
        std::fs::write(vectors.join("flat.co"), "use models.line\nfn twice[a, b]\n    return line.slope[a, b] * 2\n").unwrap();
        let deps = vec![("models".to_string(), at("v0.1.0")), ("vectors".to_string(), vectors.display().to_string())];
        let said = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap();
        assert!(said.iter().any(|l| l.contains("models: v0.1.0 wanted by the project, v0.1.1 by the package vectors — v0.1.1 taken for both")), "{:?}", said);
        assert_eq!(Lock::read(&project.join("crow.lock")).entries["models"].spec, at("v0.1.1"));
        assert!(std::fs::read_to_string(project.join("crow_modules/models/line.co")).unwrap().contains("1.0"));
        // the other way round: the project's higher version wins, said once
        let deps = vec![("models".to_string(), at("v0.1.1")), ("vectors".to_string(), vectors.display().to_string())];
        std::fs::write(vectors.join("crowfile"), format!("deps = map[models = '{}']\n", at("v0.1.0"))).unwrap();
        let said = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap();
        assert!(said.iter().any(|l| l.contains("v0.1.1 taken for both")), "{:?}", said);
        // two majors: refused, naming both
        std::fs::write(vectors.join("crowfile"), format!("deps = map[models = '{}']\n", at("v1.0.0"))).unwrap();
        let err = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap_err();
        assert!(err.contains("models is wanted at two sources") && err.contains("v1.0.0") && err.contains("by the package vectors"), "{}", err);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A version not taken asks for nothing: once the higher of two is,
    /// what only the lower one's crowfile named is neither installed nor
    /// locked, and what both name is wanted as the higher names it. They
    /// had stayed queued: `c`, wanted by a's v1.0.0 and v1.1.0 at two
    /// majors, had been refused as "wanted at two sources … by the package
    /// a … by the package a", and `d` stayed installed and locked.
    #[test]
    fn a_version_not_taken_asks_for_nothing() {
        let base = std::env::temp_dir().join(format!("crow_pkg_raised_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let g = |args: &[&str], dir: &Path| git(&[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(), Some(dir)).unwrap();
        let at = |name: &str, tag: &str| format!("file://{}@{}", base.join(name).display(), tag);
        let release = |name: &str, tag: &str, asks: &[(&str, String)]| {
            let dir = base.join(name);
            if !dir.exists() {
                std::fs::create_dir_all(&dir).unwrap();
                g(&["init", "--quiet"], &dir);
            }
            let asks: Vec<String> = asks.iter().map(|(n, s)| format!("{} = '{}'", n, s)).collect();
            std::fs::write(dir.join("crowfile"), format!("version = '{}'\ndeps = map[{}]\n", tag, asks.join(", "))).unwrap();
            std::fs::write(dir.join("main.co"), format!("fn which[]\n    return '{} {}'\n", name, tag)).unwrap();
            g(&["add", "."], &dir);
            g(&["commit", "--quiet", "-m", tag], &dir);
            g(&["tag", tag], &dir);
        };
        release("c", "v1.0.0", &[]);
        release("c", "v2.0.0", &[]);
        release("d", "v1.0.0", &[]);
        release("a", "v1.0.0", &[("c", at("c", "v1.0.0")), ("d", at("d", "v1.0.0"))]);
        release("a", "v1.1.0", &[("c", at("c", "v2.0.0"))]);
        release("b", "v1.0.0", &[("a", at("a", "v1.1.0"))]);
        // (it asks for the c a's higher version does, and is met before b)
        release("e", "v1.0.0", &[("c", at("c", "v2.0.0"))]);
        // f's v1.0.0 wants a higher g than the project's, and its v1.1.0,
        // which h asks for, a lower one of the two
        for tag in ["v1.0.0", "v1.2.0", "v1.5.0"] {
            release("g", tag, &[]);
        }
        release("f", "v1.0.0", &[("g", at("g", "v1.5.0"))]);
        release("f", "v1.1.0", &[("g", at("g", "v1.2.0"))]);
        release("h", "v1.0.0", &[("f", at("f", "v1.1.0"))]);
        let raised = base.join("raised");
        std::fs::create_dir_all(&raised).unwrap();
        let deps = vec![("f".to_string(), at("f", "v1.0.0")), ("g".to_string(), at("g", "v1.0.0")), ("h".to_string(), at("h", "v1.0.0"))];
        let said = install(&raised, &deps, &[], false, &crate::crowfile_deps).unwrap();
        assert_eq!(Lock::read(&raised.join("crow.lock")).entries["g"].spec, at("g", "v1.2.0"), "nobody's v1.5.0 had been locked: {:?}", said);
        assert_eq!(said.iter().filter(|l| l.starts_with("g: ") && l.ends_with("taken for both")).count(), 1, "{:?}", said);
        assert!(said.contains(&"g: v1.0.0 wanted by the project, v1.2.0 by the package f — v1.2.0 taken for both".to_string()), "{:?}", said);
        assert!(std::fs::read_to_string(raised.join("crow_modules/g/main.co")).unwrap().contains("g v1.2.0") && verify(&raised).is_ok());
        let project = base.join("app");
        std::fs::create_dir_all(&project).unwrap();
        let deps = vec![("a".to_string(), at("a", "v1.0.0")), ("e".to_string(), at("e", "v1.0.0")), ("b".to_string(), at("b", "v1.0.0"))];
        for again in [false, true] {
            let said = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap();
            assert_eq!(said.iter().filter(|l| l.contains("a: v1.0.0 wanted by the project, v1.1.0 by the package b — v1.1.0 taken for both")).count(), 1, "{}: {:?}", again, said);
            let lock = Lock::read(&project.join("crow.lock"));
            let held: Vec<(&str, &str)> = lock.entries.iter().map(|(n, e)| (n.as_str(), e.spec.rsplit('@').next().unwrap())).collect();
            assert_eq!(held, [("a", "v1.1.0"), ("b", "v1.0.0"), ("c", "v2.0.0"), ("e", "v1.0.0")], "{}: {:?}", again, said);
            assert!(std::fs::read_to_string(project.join("crow_modules/c/main.co")).unwrap().contains("c v2.0.0"));
            assert!(!project.join("crow_modules/d").exists(), "only a's v1.0.0 asked for d");
            assert!(verify(&project).is_ok());
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A hash attested after a version is that version's: where the higher
    /// of two is taken, the lower one's attestation is not held to the
    /// higher one's bytes, whichever is met first. Met second it had been,
    /// and refused a right one.
    #[test]
    fn a_hash_attested_after_a_version_not_taken_is_not_held() {
        let base = std::env::temp_dir().join(format!("crow_pkg_attest_lower_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bare = tagged_repo(&base);
        let (project, vectors) = (base.join("app"), base.join("vectors"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&vectors).unwrap();
        let at = |tag: &str| format!("file://{}//models@{}", bare.display(), tag);
        let hash_of = |tag: &str| {
            install(&project, &[("models".to_string(), at(tag))], &[], false, &none).unwrap();
            Lock::read(&project.join("crow.lock")).entries["models"].hash.clone()
        };
        let (low, high) = (hash_of("v0.1.0"), hash_of("v0.1.1"));
        assert_ne!(low, high);
        for (project_wants, vectors_wants) in [
            (at("v0.1.1"), format!("{}#{}", at("v0.1.0"), low)),
            (format!("{}#{}", at("v0.1.0"), low), at("v0.1.1")),
            (at("v0.1.0"), format!("{}#{}", at("v0.1.1"), high)),
        ] {
            std::fs::write(vectors.join("crowfile"), format!("deps = map[models = '{}']\n", vectors_wants)).unwrap();
            let deps = vec![("models".to_string(), project_wants), ("vectors".to_string(), vectors.display().to_string())];
            install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap();
            assert_eq!(Lock::read(&project.join("crow.lock")).entries["models"].spec, at("v0.1.1"));
        }
        // the version taken is held to its own, whoever attested it
        std::fs::write(vectors.join("crowfile"), format!("deps = map[models = '{}#{}']\n", at("v0.1.1"), low)).unwrap();
        let deps = vec![("models".to_string(), at("v0.1.0")), ("vectors".to_string(), vectors.display().to_string())];
        let err = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap_err();
        assert!(err.contains("models at v0.1.1 does not hash as the package vectors attested"), "{}", err);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A package installed from a repository comes without its own
    /// crow_modules — the links its repository keeps to the packages beside
    /// it there, which `crow install` puts beside it here: kg's link to
    /// magpie had been copied as a second magpie inside kg, its names
    /// "declared twice" beside the magpie installed for it.
    #[cfg(unix)]
    #[test]
    fn a_packages_own_links_to_its_dependencies_are_not_installed() {
        let base = std::env::temp_dir().join(format!("crow_pkg_links_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (work, bare) = (base.join("work"), base.join("remote.git"));
        std::fs::create_dir_all(work.join("dep")).unwrap();
        std::fs::create_dir_all(work.join("pk/crow_modules")).unwrap();
        let g = |args: &[&str], dir: &Path| git(&[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(), Some(dir)).unwrap();
        g(&["init", "--quiet"], &work);
        let at = |dir: &str| format!("file://{}//{}@v0.1.0", bare.display(), dir);
        std::fs::write(work.join("dep/main.co"), "fn one[]\n    return 1\n").unwrap();
        std::fs::write(work.join("pk/crowfile"), format!("deps = map[dep = '{}']\n", at("dep"))).unwrap();
        std::fs::write(work.join("pk/main.co"), "use dep\nfn two[]\n    return dep.one[] + 1\n").unwrap();
        std::os::unix::fs::symlink("../../dep", work.join("pk/crow_modules/dep")).unwrap();
        g(&["add", "."], &work);
        g(&["commit", "--quiet", "-m", "v0.1.0"], &work);
        g(&["tag", "v0.1.0"], &work);
        git(&["clone", "--quiet", "--bare", &work.to_string_lossy(), &bare.to_string_lossy()], None).unwrap();
        let project = base.join("app");
        std::fs::create_dir_all(&project).unwrap();
        install(&project, &[("pk".to_string(), at("pk"))], &[], false, &crate::crowfile_deps).unwrap();
        assert!(project.join("crow_modules/pk/main.co").is_file());
        assert!(project.join("crow_modules/dep/main.co").is_file(), "the dependency, beside it");
        assert!(!project.join("crow_modules/pk/crow_modules").exists(), "no copy of it inside");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A link in a package is the file it names, inside its repository
    /// alone. An example's own `crow_modules/pk -> ../../..` had been
    /// followed round and round until the path was too long; a link out of
    /// the repository had copied the reader's files into the package.
    #[cfg(unix)]
    #[test]
    fn a_packages_links_are_followed_inside_its_repository_alone() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!("crow_pkg_follow_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (work, project, notes) = (base.join("work"), base.join("app"), base.join("notes"));
        for d in [&work.join("pk/examples/x/crow_modules"), &work.join("shared/css"), &project, &notes] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(notes.join("mine.txt"), "the reader's own").unwrap();
        let g = |args: &[&str], dir: &Path| git(&[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(), Some(dir)).unwrap();
        g(&["init", "--quiet"], &work);
        std::fs::write(work.join("pk/main.co"), "fn one[]\n    return 1\n").unwrap();
        std::fs::write(work.join("pk/examples/x/main.co"), "use pk\nlog[pk.one[]]\n").unwrap();
        std::fs::write(work.join("shared/css/a.css"), "p {}\n").unwrap();
        symlink("../../..", work.join("pk/examples/x/crow_modules/pk")).unwrap();
        symlink("../shared/css", work.join("pk/css")).unwrap();
        let tagged = |tag: &str| {
            g(&["add", "."], &work);
            g(&["commit", "--quiet", "-m", tag], &work);
            g(&["tag", tag], &work);
            vec![("pk".to_string(), format!("file://{}//pk@{}", work.display(), tag))]
        };
        install(&project, &tagged("v0.1.0"), &[], false, &none).unwrap();
        let pk = project.join("crow_modules/pk");
        assert!(pk.join("examples/x/main.co").is_file());
        assert!(!pk.join("examples/x/crow_modules").exists(), "an example's link back to its package");
        assert_eq!(std::fs::read_to_string(pk.join("css/a.css")).unwrap(), "p {}\n", "a link inside the repository is what it names");
        assert!(verify(&project).is_ok());
        for (tag, to, why) in [
            ("v0.2.0", notes.display().to_string(), "which is outside its repository"),
            ("v0.3.0", "..".to_string(), "a folder it lies in"),
            ("v0.4.0", "nowhere".to_string(), "and nothing is there"),
        ] {
            let link = work.join("pk/examples/data");
            let _ = std::fs::remove_file(&link);
            symlink(&to, &link).unwrap();
            let err = install(&project, &tagged(tag), &[], false, &none).unwrap_err();
            assert_eq!(err, format!("pk: its 'examples/data' is a link to '{}', {}: a package is the files of its own repository", to, why));
            assert_eq!(standing(&project), ["pk"], "nothing half-copied is left");
            assert!(pk.join("css/a.css").is_file() && verify(&project).is_ok(), "the version installed stays");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// What stands in a project's crow_modules/, by name.
    fn standing(project: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(project.join("crow_modules")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        names.sort();
        names
    }

    /// The directory a dependency names is its repository's own: a link out
    /// of the repository, and a path of `..`, had installed the reader's
    /// files as the package's. A fetch that ends so, or names a version
    /// that is not there, leaves nothing of the clone.
    #[cfg(unix)]
    #[test]
    fn a_packages_directory_lies_in_its_repository() {
        let base = std::env::temp_dir().join(format!("crow_pkg_directory_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (work, project, notes) = (base.join("work"), base.join("app"), base.join("notes"));
        for d in [&work.join("real"), &project, &notes] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(notes.join("mine.txt"), "the reader's own").unwrap();
        std::fs::write(work.join("real/main.co"), "fn one[]\n    return 1\n").unwrap();
        std::os::unix::fs::symlink(&notes, work.join("away")).unwrap();
        std::os::unix::fs::symlink("real", work.join("named")).unwrap();
        let g = |args: &[&str]| git(&[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(), Some(&work)).unwrap();
        g(&["init", "--quiet"]);
        g(&["add", "."]);
        g(&["commit", "--quiet", "-m", "one"]);
        g(&["tag", "v0.1.0"]);
        let at = |place: &str| vec![("pk".to_string(), format!("file://{}//{}", work.display(), place))];
        for place in ["away", "../../../notes", "real/../.."] {
            let err = install(&project, &at(&format!("{}@v0.1.0", place)), &[], false, &none).unwrap_err();
            assert_eq!(err, format!("pk: its directory '{}' is outside its repository: a package is the files of its own repository", place));
            assert!(standing(&project).is_empty(), "{}: {:?}", place, standing(&project));
        }
        for (place, why) in [("real@v9.9.9", "has no tag, branch or commit 'v9.9.9'"), ("nowhere@v0.1.0", "has no directory 'nowhere' at v0.1.0")] {
            let err = install(&project, &at(place), &[], false, &none).unwrap_err();
            assert!(err.contains(why), "{}", err);
            assert!(standing(&project).is_empty(), "{}: {:?}", place, standing(&project));
        }
        // a link to a directory of the repository is that directory
        install(&project, &at("named@v0.1.0"), &[], false, &none).unwrap();
        assert!(project.join("crow_modules/pk/main.co").is_file() && verify(&project).is_ok());
        assert_eq!(standing(&project), ["pk"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// An install takes the place of what an install put there, and of
    /// nothing else: a folder of the reader's own in crow_modules/ had been
    /// deleted without a word, for a dependency of its name from a
    /// repository or from a folder — that very folder among them, whose
    /// link then named itself.
    #[cfg(unix)]
    #[test]
    fn what_an_install_did_not_put_there_stays() {
        let base = std::env::temp_dir().join(format!("crow_pkg_place_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bare = tagged_repo(&base);
        let (project, beside) = (base.join("app"), base.join("beside"));
        std::fs::create_dir_all(project.join("crow_modules/models")).unwrap();
        std::fs::create_dir_all(&beside).unwrap();
        let mine = project.join("crow_modules/models/mine.co");
        std::fs::write(&mine, "the reader's own").unwrap();
        let of = |spec: String| vec![("models".to_string(), spec)];
        let (tagged, linked) = (of(format!("file://{}//models@v0.1.0", bare.display())), of("../beside".to_string()));
        for deps in [&tagged, &linked] {
            let err = install(&project, deps, &[], false, &none).unwrap_err();
            assert_eq!(err, "models: `crow install` did not put what is at crow_modules/models there, and would take its place: move it away, and install again");
            assert_eq!(std::fs::read_to_string(&mine).unwrap(), "the reader's own");
        }
        for path in ["./crow_modules/models", "crow_modules/../crow_modules/models"] {
            let path = if path.starts_with('.') { path.to_string() } else { project.join(path).display().to_string() };
            let err = install(&project, &of(path.clone()), &[], false, &none).unwrap_err();
            assert_eq!(err, format!("models: '{}' lies where its link would stand, crow_modules/models: keep it outside crow_modules/", path));
            assert_eq!(std::fs::read_to_string(&mine).unwrap(), "the reader's own");
        }
        assert_eq!(standing(&project), ["models"]);
        // a file of that name is the reader's too; an empty folder holds
        // nothing of anyone's
        std::fs::remove_dir_all(project.join("crow_modules/models")).unwrap();
        std::fs::write(project.join("crow_modules/models"), "notes").unwrap();
        assert!(install(&project, &tagged, &[], false, &none).is_err());
        assert_eq!(std::fs::read_to_string(project.join("crow_modules/models")).unwrap(), "notes");
        std::fs::remove_file(project.join("crow_modules/models")).unwrap();
        std::fs::create_dir(project.join("crow_modules/models")).unwrap();
        // and an install's own is replaced: a package by a link, a link by
        // a package, and the folder a link named is let be
        std::fs::write(beside.join("main.co"), "fn one[]\n    return 1\n").unwrap();
        for deps in [&tagged, &linked, &tagged] {
            install(&project, deps, &[], false, &none).unwrap();
            assert_eq!(standing(&project), ["models"]);
            assert_eq!(project.join("crow_modules/models").is_symlink(), deps[0].1 == "../beside");
        }
        assert!(beside.join("main.co").is_file() && verify(&project).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Two names that differ in capitals alone are one folder on a Mac: the
    /// second had been installed over the first, and every command after
    /// said to run the install that had done it.
    #[test]
    fn two_names_that_differ_in_capitals_alone_are_refused() {
        let base = std::env::temp_dir().join(format!("crow_pkg_capitals_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (one, other, project) = (base.join("one"), base.join("other"), base.join("app"));
        for d in [&one, &other, &project] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(other.join("crowfile"), "deps = map[Lines = '../one']\n").unwrap();
        let deps = vec![("lines".to_string(), "../one".to_string()), ("other".to_string(), "../other".to_string())];
        let err = install(&project, &deps, &[], false, &crate::crowfile_deps).unwrap_err();
        assert_eq!(err, "'lines' by the project and 'Lines' by the package other differ in capitals alone, and are one folder in crow_modules/ on a disk that tells no capitals apart: give one of them another name");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A hash attested after the version is held to the bytes: the right
    /// one installs, a wrong one is refused naming both hashes.
    #[test]
    fn an_attested_hash_is_held_to_the_bytes() {
        let base = std::env::temp_dir().join(format!("crow_pkg_attest_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bare = tagged_repo(&base);
        let project = base.join("app");
        std::fs::create_dir_all(&project).unwrap();
        let spec = format!("file://{}//models@v0.1.0", bare.display());
        install(&project, &[("models".to_string(), spec.clone())], &[], false, &none).unwrap();
        let hash = Lock::read(&project.join("crow.lock")).entries["models"].hash.clone();
        assert!(hash.starts_with("sha256:"));
        let right = vec![("models".to_string(), format!("{}#{}", spec, hash))];
        install(&project, &right, &[], false, &none).unwrap();
        assert_eq!(Lock::read(&project.join("crow.lock")).entries["models"].spec, spec, "the lock holds the source without the attestation");
        let wrong = vec![("models".to_string(), format!("{}#sha256:{}", spec, "0".repeat(64)))];
        let err = install(&project, &wrong, &[], false, &none).unwrap_err();
        assert!(err.contains("models at v0.1.0 does not hash as the project attested"), "{}", err);
        assert!(!project.join("crow_modules/models").exists(), "a package that does not hash as attested is not left installed");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A package from a repository: installed at its tag and locked; again,
    /// from what is installed, fetching nothing; a tag moved keeps the
    /// locked commit and says so; `--update` takes the new one
    #[test]
    fn a_package_is_pinned_by_its_lock() {
        let base = std::env::temp_dir().join(format!("crow_pkg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (work, bare, project) = (base.join("work"), base.join("remote.git"), base.join("app"));
        for d in [&work, &project] {
            std::fs::create_dir_all(d).unwrap();
        }
        let g = |args: &[&str], dir: &Path| git(&[&["-c", "user.name=t", "-c", "user.email=t@t"], args].concat(), Some(dir)).unwrap();
        g(&["init", "--quiet"], &work);
        std::fs::create_dir_all(work.join("models")).unwrap();
        std::fs::write(work.join("models/line.co"), "fn slope[a, b]\n    return b - a\n").unwrap();
        g(&["add", "."], &work);
        g(&["commit", "--quiet", "-m", "one"], &work);
        g(&["tag", "v0.1.0"], &work);
        git(&["clone", "--quiet", "--bare", &work.to_string_lossy(), &bare.to_string_lossy()], None).unwrap();
        let spec = format!("file://{}//models@v0.1.0", bare.display());
        let deps = vec![("models".to_string(), spec.clone())];
        let said = install(&project, &deps, &[], false, &none).unwrap();
        assert!(said[0].starts_with("models: "), "{:?}", said);
        assert!(project.join("crow_modules/models/line.co").exists());
        let locked = Lock::read(&project.join("crow.lock"));
        let first = locked.entries["models"].commit.clone();
        assert!(locked.entries["models"].hash.starts_with("sha256:"), "{:?}", locked);
        assert!(verify(&project).is_ok());
        // installed already: nothing fetched
        let said = install(&project, &deps, &[], false, &none).unwrap();
        assert!(said[0].ends_with("(installed)"), "{:?}", said);
        // the tag moves to a new commit: the lock keeps the old one
        std::fs::write(work.join("models/line.co"), "fn slope[a, b]\n    return (b - a) * 1.0\n").unwrap();
        g(&["commit", "--quiet", "-am", "two"], &work);
        g(&["tag", "-f", "v0.1.0"], &work);
        g(&["push", "--quiet", "--force", "--tags", &bare.to_string_lossy()], &work);
        let _ = std::fs::remove_dir_all(project.join("crow_modules/models"));
        let said = install(&project, &deps, &[], false, &none).unwrap();
        assert!(said.iter().any(|l| l.contains("now names")), "{:?}", said);
        assert_eq!(Lock::read(&project.join("crow.lock")).entries["models"].commit, first);
        assert!(!std::fs::read_to_string(project.join("crow_modules/models/line.co")).unwrap().contains("1.0"));
        // a package changed under the lock is refused, and restored by an install
        std::fs::write(project.join("crow_modules/models/line.co"), "fn slope[a, b]\n    return 0\n").unwrap();
        let err = verify(&project).unwrap_err();
        assert!(err.contains("crow_modules/models differs from what crow.lock installed"), "{}", err);
        let said = install(&project, &deps, &[], false, &none).unwrap();
        assert!(said.iter().any(|l| l.contains("restored")), "{:?}", said);
        assert!(verify(&project).is_ok());
        // a name to update that is no dependency's is said: it had been
        // passed over, and the install "done"
        let e = install(&project, &deps, &["modles".to_string()], false, &none).unwrap_err();
        assert_eq!(e, "no dependency is named 'modles': the project's are models");
        // --update takes what the tag names now
        install(&project, &deps, &["models".to_string()], false, &none).unwrap();
        assert_ne!(Lock::read(&project.join("crow.lock")).entries["models"].commit, first);
        assert!(std::fs::read_to_string(project.join("crow_modules/models/line.co")).unwrap().contains("1.0"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
