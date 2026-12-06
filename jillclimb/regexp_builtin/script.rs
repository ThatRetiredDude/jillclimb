//! `RegExp` symbol methods reached through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

/// Intrinsic hooks select and collect matches, preserve search state and
/// apply substitutions and captured separators through real guest calls.
#[test]
fn symbol_methods() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let script = r#"
            const re = new RegExp("(a)", "ig");
            re.lastIndex = 3;
            const index = re[Symbol.search]("XaAb");
            const restored = re.lastIndex === 3;
            const list = re[Symbol.match]("XaAb");
            const result = re[Symbol.replace]("XaAb", "$1!");
            const parts = re[Symbol.split]("XaAb");
            index === 1 && restored && re.lastIndex === 0 &&
                list[0] === "a" && list[1] === "A" &&
                result === "Xa!A!b" && parts.length === 5 &&
                parts[0] === "X" && parts[1] === "a" &&
                parts[2] === "" && parts[3] === "A" && parts[4] === "b"
        "#;
        let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A global iterator copies `lastIndex` once, advances by whole Unicode
/// characters after empty matches and remains done on subsequent calls.
#[test]
fn lazy_matches() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let script = r#"
            const re = new RegExp("", "ug");
            re.lastIndex = 1;
            const it = re[Symbol.matchAll]("x🐛");
            re.lastIndex = 7;
            const first = it.next();
            const second = it.next();
            first.done === false && first.value.index === 1 &&
                second.value.index === 3 && it.next().done &&
                it.next().done && re.lastIndex === 7
        "#;
        let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}
