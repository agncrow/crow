//! A package's example, run from the package's own directory, imports the
//! package by its name, so the package's main file is a part of it and not
//! a dependency. The tests of that file had their calls type the example's
//! program: a test handing a helper of its own in a group had the helper
//! named in the program, which no longer held it ("undefined function",
//! raven's context, actions and evals examples).

use std::process::Command;

#[test]
fn a_packages_tests_do_not_reach_its_example() {
    let dir = std::env::temp_dir().join(format!("crow_package_own_example_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("crowfile"), "name = 'pk'\n").unwrap();
    std::fs::write(
        dir.join("main.co"),
        "use sys\n\nfn _called[f, arg]\n    named = str[describe[f].params[0].name]\n    return str[json[apply[f, json['{`encode[named]`: `encode[arg]`}']]]]\n\nfn check[x, rules = []]\n    for i in range[len[rules]]\n        said = _called[rules[i], x]\n        if said ne ''\n            return said\n    return 'fine'\n\nfn _t_never[x]\n    if trim[x] eq 'never'\n        return 'refused'\n    return ''\n\ntest a_rule_refuses[]\n    assert[check['never', rules = [_t_never]] eq 'refused']\n",
    )
    .unwrap();
    std::fs::write(dir.join("example.co"), "use pk\n\nfn _short[x]\n    if len[trim[x]] lt 3\n        return 'short'\n    return ''\n\nlog[pk.check['ab', rules = [_short]]]\nlog[pk.check['abcd']]\n").unwrap();
    for args in [vec!["run", "-i", "example.co"], vec!["test", "main.co"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_crow")).args(&args).current_dir(&dir).output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{:?}: {}", args, said);
        if args[0] == "run" {
            assert_eq!(String::from_utf8_lossy(&out.stdout), "short\nfine\n", "{}", said);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
