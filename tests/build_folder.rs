//! Two `crow run`s in one directory build in one folder, `.crow_build`,
//! which holds one program's source at a time. The second had written its
//! program over the first's while the first was compiling, and the first
//! then reported the second's errors, or was the second's program, exiting
//! 0. A build has the folder until its program has started; the next one
//! waits, and a build that died is waited for by no one.
//!
//! `crow build` moves the program it built into its place, so one still
//! running from that name keeps the file it started from.
//!
//! cargo here is a stand-in, so the tests build nothing: it takes the name
//! to build from the manifest, says it is compiling, waits a moment for
//! another program's source to land where this one's is, and makes a
//! "binary" that says which program it was built from.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const CARGO: &str = r#"#!/bin/sh
name=$(sed -n 's/^name = "\(.*\)"$/\1/p' Cargo.toml | head -1)
mine=$(grep -o 'I am [a-z]*' src/main.rs | head -1)
echo $$ > "compiling_$name"
for turn in 1 2 3 4 5 6 7 8 9 10; do
    [ "$(grep -o 'I am [a-z]*' src/main.rs | head -1)" = "$mine" ] || break
    sleep 0.2
done
out=target/debug
[ "$2" = --release ] && out=target/release
mkdir -p $out
printf '#!/bin/sh\necho "%s"\n' "$(grep -o 'I am [a-z]*' src/main.rs | head -1)" > "$out/$name"
chmod +x "$out/$name"
"#;

fn folder(tag: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("crow_build_folder_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/cargo"), CARGO).unwrap();
    std::fs::set_permissions(dir.join("bin/cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("first.co"), "log['I am first']\n").unwrap();
    std::fs::write(dir.join("second.co"), "log['I am second']\n").unwrap();
    dir
}

fn crow(dir: &Path, command: &str, file: &str) -> Child {
    let path = format!("{}:{}", dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
    Command::new(env!("CARGO_BIN_EXE_crow"))
        .args([command, file])
        .current_dir(dir)
        .env("PATH", path)
        .env("CROW_HOME", dir.join("home"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn run(dir: &Path, file: &str) -> Child {
    crow(dir, "run", file)
}

/// Until the stand-in for cargo is compiling the program of this name.
fn compiling(dir: &Path, name: &str) {
    let by = Instant::now() + Duration::from_secs(60);
    while !dir.join(".crow_build").join(format!("compiling_{}", name)).exists() {
        assert!(Instant::now() < by, "{} was never compiled", name);
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn said(child: Child) -> (bool, String, String) {
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string(), String::from_utf8_lossy(&out.stderr).trim().to_string())
}

#[test]
fn two_programs_run_at_once_in_one_folder_are_each_their_own() {
    let dir = folder("two");
    let first = run(&dir, "first.co");
    compiling(&dir, "first");
    let second = run(&dir, "second.co");
    let (first, second) = (said(first), said(second));
    assert_eq!(first, (true, "I am first".to_string(), String::new()));
    assert_eq!((second.0, second.1.as_str()), (true, "I am second"), "{}", second.2);
    assert_eq!(second.2, "(o.o) another program is building in .crow_build: this one is next");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_build_that_died_is_not_waited_for() {
    let dir = folder("died");
    let mut first = run(&dir, "first.co");
    compiling(&dir, "first");
    first.kill().unwrap();
    first.wait().unwrap();
    let second = said(run(&dir, "second.co"));
    assert_eq!(second, (true, "I am second".to_string(), String::new()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_built_again_leaves_the_running_one_its_file() {
    use std::io::Read;
    let dir = folder("again");
    assert_eq!(said(crow(&dir, "build", "first.co")), (true, "build ok -> ./first".to_string(), String::new()));
    // what a running program has of its file, held as it holds it: open
    let mut running = std::fs::File::open(dir.join("first")).unwrap();
    std::fs::write(dir.join("first.co"), "log['I am newer']\n").unwrap();
    assert_eq!(said(crow(&dir, "build", "first.co")), (true, "build ok -> ./first".to_string(), String::new()));
    let new = Command::new(dir.join("first")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&new.stdout), "I am newer\n");
    let mut old = String::new();
    running.read_to_string(&mut old).unwrap();
    assert!(old.contains("I am first"), "the running program's file was written over: {}", old);
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).filter(|n| n.to_string_lossy().ends_with(".part")).collect();
    assert!(left.is_empty(), "{:?}", left);
    let _ = std::fs::remove_dir_all(&dir);
}
