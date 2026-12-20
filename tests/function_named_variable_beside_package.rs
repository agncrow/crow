//! A top-level variable named like one of the program's functions is refused (spec,
//! Names Are Never Ambiguous), whatever the program's packages import. A
//! package that imported `sys` had switched the check off for every
//! program using it: raven's flow example handed its function `triage` to
//! the package and then named an agent `triage`, and the compiled program
//! was an internal error ("the lowered program disagrees with itself").
//! Inside functions the check reads as before: where the program holds
//! `sys`, a package's local `tail` (and a parameter `tail`) beside its function `tail` stands
//! (Magpie's).

use std::process::Command;

#[test]
fn a_variable_named_like_a_function_is_refused_beside_a_package_using_sys() {
    let dir = std::env::temp_dir().join(format!("crow_fn_named_variable_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pk")).unwrap();
    std::fs::write(dir.join("pk/crowfile"), "name = 'pk'\n").unwrap();
    std::fs::write(
        dir.join("pk/main.co"),
        "use sys\n\nstruct Node [name, f]\n\nfn tail[xs]\n    return xs[len[xs] - 1]\n\nfn node[name, f]\n    return Node[name = name, f = f]\n\nfn name_of[n]\n    said = n.f['', '{}']\n    tail = str[describe[n.f].name]\n    return '`tail` `said`'\n\nfn last_of[tail]\n    return tail\n",
    )
    .unwrap();
    std::fs::write(dir.join("crowfile"), "name = 'app'\ndeps = map[pk = './pk']\n").unwrap();
    let crow = |args: &[&str], file: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_crow")).args(args).arg(file).current_dir(&dir).output().unwrap();
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    let installed = Command::new(env!("CARGO_BIN_EXE_crow")).arg("install").current_dir(&dir).output().unwrap();
    assert!(installed.status.success(), "install: {}", String::from_utf8_lossy(&installed.stderr));
    // the package's own names are its own: a program that names nothing twice runs
    std::fs::write(dir.join("fine.co"), "use pk\n\nfn triage[ctx = '', state = '{}']\n    return state\n\nn = pk.node['a', triage]\nlog[pk.name_of[n]]\n").unwrap();
    // the program's variable named like its function is refused in both modes
    std::fs::write(
        dir.join("twice.co"),
        "use pk\n\nfn triage[ctx = '', state = '{}']\n    return state\n\nn = pk.node['a', triage]\ntriage = pk.node['b', triage]\nlog[pk.name_of[n]]\n",
    )
    .unwrap();
    for mode in [&["run", "-i"][..], &["run"][..]] {
        let (ok, said) = crow(mode, "fine.co");
        assert!(ok, "{:?} fine.co: {}", mode, said);
        assert!(said.contains("triage"), "{:?} fine.co: {}", mode, said);
        let (ok, said) = crow(mode, "twice.co");
        assert!(!ok, "{:?} twice.co ran: {}", mode, said);
        assert!(said.contains("'triage' is a function of this program"), "{:?} twice.co: {}", mode, said);
        assert!(!said.contains("internal error"), "{:?} twice.co: {}", mode, said);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
