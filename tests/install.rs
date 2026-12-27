//! `crow install` from the outside, run by git itself: a hook, or `git
//! rebase --exec`, hands its children the repository it works on
//! (`GIT_DIR`, `GIT_INDEX_FILE`). The install's own git had taken them for
//! its own, and checked a dependency's tag out in the reader's repository:
//! its branch left for a tag of the same name, and the reader's files
//! installed as the package's.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn an_install_run_by_git_leaves_the_readers_repository_alone() {
    let base = std::env::temp_dir().join(format!("crow_install_hook_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (package, project) = (base.join("greet"), base.join("app"));
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    git(&package, &["init", "--quiet"]);
    std::fs::write(package.join("main.co"), "fn hi[]\n    return 'hi'\n").unwrap();
    git(&package, &["add", "."]);
    git(&package, &["commit", "--quiet", "-m", "one"]);
    git(&package, &["tag", "v1.0.0"]);
    // the reader's repository, past a tag of the same name
    git(&project, &["init", "--quiet"]);
    git(&project, &["checkout", "--quiet", "-b", "work"]);
    std::fs::write(project.join("crowfile"), format!("name = 'app'\nentry = 'main.co'\ndeps = map[greet = 'file://{}@v1.0.0']\n", package.display())).unwrap();
    std::fs::write(project.join("main.co"), "use greet\nlog[greet.hi[]]\n").unwrap();
    std::fs::write(project.join(".gitignore"), "crow_modules/\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "--quiet", "-m", "one"]);
    git(&project, &["tag", "v1.0.0"]);
    git(&project, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
    let head = git(&project, &["rev-parse", "HEAD"]);
    // the environment a hook of it runs in
    let own = project.join(".git");
    let out = Command::new(env!("CARGO_BIN_EXE_crow"))
        .arg("install")
        .current_dir(&project)
        .env("GIT_DIR", &own)
        .env("GIT_INDEX_FILE", own.join("index"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(git(&project, &["symbolic-ref", "--short", "HEAD"]), "work", "the reader's branch");
    assert_eq!(git(&project, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&project, &["status", "--porcelain"]), "?? crow.lock", "its index and its files");
    assert_eq!(std::fs::read_to_string(project.join("crow_modules/greet/main.co")).unwrap(), "fn hi[]\n    return 'hi'\n");
    let commit = git(&package, &["rev-parse", "HEAD"]);
    assert!(std::fs::read_to_string(project.join("crow.lock")).unwrap().contains(&commit));
    let _ = std::fs::remove_dir_all(&base);
}

/// On a disk with no room for another byte, `crow install` and `crow fmt`
/// say so and leave the file as it was: `crow.lock` had lost every pin, by
/// an install with nothing to do, and the program being formatted all of
/// its text.
#[cfg(unix)]
#[test]
fn a_full_disk_empties_no_file() {
    let base = std::env::temp_dir().join(format!("crow_no_room_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (package, project) = (base.join("greet"), base.join("app"));
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    git(&package, &["init", "--quiet"]);
    std::fs::write(package.join("main.co"), "fn hi[]\n    return 'hi'\n").unwrap();
    git(&package, &["add", "."]);
    git(&package, &["commit", "--quiet", "-m", "one"]);
    git(&package, &["tag", "v1.0.0"]);
    let crowfile = |tag: &str| format!("name = 'app'\ndeps = map[greet = 'file://{}@{}']\n", package.display(), tag);
    std::fs::write(project.join("crowfile"), crowfile("v1.0.0")).unwrap();
    let program = "x = 1\nif x eq 1\n\tlog[x]\n";
    std::fs::write(project.join("main.co"), program).unwrap();
    // (a file may grow to `blocks` of 512 bytes, and what would pass it is
    // an error, as on a full disk)
    let crow = |blocks: &str, args: &str| {
        let line = format!("trap '' XFSZ; ulimit -f {}; exec \"$0\" {}", blocks, args);
        let out = Command::new("sh").arg("-c").arg(line).arg(env!("CARGO_BIN_EXE_crow")).current_dir(&project).output().unwrap();
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    let (ok, said) = crow("unlimited", "install");
    assert!(ok, "{}", said);
    let lock = std::fs::read_to_string(project.join("crow.lock")).unwrap();
    assert!(lock.contains("greet = "), "{}", lock);
    // an install with nothing to do writes nothing, and needs no room
    let (ok, said) = crow("0", "install");
    assert!(ok, "{}", said);
    assert_eq!(std::fs::read_to_string(project.join("crow.lock")).unwrap(), lock);
    let (ok, said) = crow("0", "fmt main.co");
    assert!(!ok && said.contains("error writing main.co"), "{}", said);
    assert_eq!(std::fs::read_to_string(project.join("main.co")).unwrap(), program);
    let left: Vec<String> = std::fs::read_dir(&project).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".part")).collect();
    assert!(left.is_empty(), "{:?}", left);
    let (ok, said) = crow("unlimited", "fmt main.co");
    assert!(ok, "{}", said);
    assert_eq!(std::fs::read_to_string(project.join("main.co")).unwrap(), "x = 1\nif x eq 1\n    log[x]\n");
    let _ = std::fs::remove_dir_all(&base);
}
