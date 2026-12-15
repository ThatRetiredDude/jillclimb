//! Browser REPL contracts independent of the transport to the page.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_web::{MAX_SOURCE, Repl};

/// Rewind restores the suspended function, its original console callback and
/// its charges, without repeating setup or sharing state with the first branch.
#[test]
fn branch_while_awaiting() {
    let original = Repl::new().unwrap();
    let start = r#"
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        async function work() { return 40 + await gate; }
        console.log("setup");
        work().then(console.log);
        delete console.log;
    "#;
    assert_eq!(original.run(start).unwrap(), "setup\ntrue");
    let before = original.stats().unwrap();
    let saved = original.save().unwrap();
    assert_eq!(original.stats().unwrap(), before);
    assert_eq!(original.run("release(2)").unwrap(), "42");
    let branch = Repl::restore(&saved).unwrap();
    assert_eq!(branch.stats().unwrap(), before);
    assert_eq!(branch.run("release(60)").unwrap(), "100");
    assert_eq!(original.run("release(60)").unwrap(), "");
}

/// Syntax errors and uncaught values leave the same realm usable. Output
/// includes ready jobs, followed by the script's own completion value.
#[test]
fn guest_errors_and_jobs() {
    let repl = Repl::new().unwrap();
    repl.run("let n = 40").unwrap();
    let diagnostic = repl.run("let =").unwrap();
    assert!(diagnostic.contains("syntax error"), "{diagnostic}");
    assert_eq!(repl.run("throw 'oops'").unwrap(), "Uncaught oops");
    let result = repl
        .run("console.log(n, 1n); Promise.resolve('done').then(console.log); n += 2")
        .unwrap();
    assert_eq!(result, "40 1n\ndone\n42");
}

/// Bound source and console text independently, preserving whole UTF-8
/// characters and keeping overflow out of the following turn.
#[test]
fn bounded_turn() {
    let repl = Repl::new().unwrap();
    repl.run(&" ".repeat(MAX_SOURCE + 1)).unwrap_err();
    let result = repl.run("console.log('猫'.repeat(10000))").unwrap();
    assert!(result.ends_with("[output truncated]"));
    assert_eq!(repl.run("6 * 7").unwrap(), "42");
}

/// A request for more guest credit ends the turn instead of hanging. The
/// previous checkpoint is still usable and excludes the interrupted writes.
#[test]
fn recover_after_quota() {
    let repl = Repl::new().unwrap();
    repl.run("let n = 42").unwrap();
    let saved = repl.save().unwrap();
    let fault = repl.run("n = 0; new ArrayBuffer(100000000)").unwrap_err();
    assert!(fault.contains("limit"), "{fault}");
    let recovered = Repl::restore(&saved).unwrap();
    assert_eq!(recovered.run("n").unwrap(), "42");
}

/// A stale envelope, a partial header or a truncated stream must not replace
/// the current state. Only a whole checkpoint can become a new realm.
#[test]
fn incomplete_checkpoint() {
    let repl = Repl::new().unwrap();
    let mut saved = repl.save().unwrap();
    for size in [0, 8, saved.len() - 1] {
        Repl::restore(&saved[..size])
            .err()
            .expect("restored an incomplete checkpoint");
    }
    saved[0] ^= 1;
    Repl::restore(&saved)
        .err()
        .expect("accepted the wrong version");
    assert_eq!(repl.run("1").unwrap(), "1");
}

/// A checkpoint preserves the actual promise state and lexical values, not
/// just their declaration text. Inspection neither spends fuel nor changes it.
#[test]
fn inspect_across_branches() {
    let repl = Repl::new().unwrap();
    repl.run(
        "let release; const gate = new Promise(r => release = r);
         async function work() { return 40 + await gate; }
         var answer; void work().then(n => answer = n)",
    )
    .unwrap();
    let saved = repl.save().unwrap();
    let usage = repl.stats().unwrap();
    let waiting = repl.variables().unwrap();
    let vars = waiting["items"].as_array().unwrap();
    assert_eq!(vars.len(), 4, "{waiting}");
    assert!(
        vars.iter()
            .any(|v| v["name"] == "gate" && v["state"] == "pending")
    );
    assert!(
        vars.iter()
            .any(|v| v["name"] == "release" && v["value"] == "resolve()")
    );
    assert!(
        vars.iter()
            .any(|v| v["name"] == "work" && v["value"] == "async work()")
    );
    assert_eq!(usage, repl.stats().unwrap());
    assert_eq!(saved, repl.save().unwrap());

    for (source, input, output) in [("release(2)", "2", "42"), ("release(60)", "60", "100")] {
        let branch = Repl::restore(&saved).unwrap();
        assert_eq!(waiting, branch.variables().unwrap());
        branch.run(source).unwrap();
        let inspected = branch.variables().unwrap();
        let vars = inspected["items"].as_array().unwrap();
        assert!(
            vars.iter()
                .any(|v| v["state"] == "fulfilled" && v["result"]["value"] == input)
        );
        assert!(
            vars.iter()
                .any(|v| v["name"] == "answer" && v["value"] == output)
        );
    }
}

/// Inspection stops at one level, skips holes and never calls getter,
/// proxy or coercion hooks, even for cyclic objects and shadowed globals.
#[test]
fn inspect_without_guest_code() {
    let repl = Repl::new().unwrap();
    repl.run(
        "let hits = 0; const obj = { n: 1, get trap() { hits++; } };
         obj.self = obj; const arr = [1, , 3];
         const p = new Proxy({}, { ownKeys() { hits++; return []; } });
         Object.defineProperty(globalThis, 'trap', { enumerable: true, get() { hits++; } });
         globalThis.hits = 10; { let hidden = 3; }
         throw 1; const later = 2;",
    )
    .unwrap();
    let data = repl.variables().unwrap();
    let vars = data["items"].as_array().unwrap();
    assert_eq!(vars.len(), 7, "{data}");
    let obj = vars.iter().find(|v| v["name"] == "obj").unwrap();
    assert_eq!(obj["fields"][0]["value"], "1");
    assert_eq!(obj["fields"][1]["kind"], "accessor");
    assert_eq!(obj["fields"][2]["kind"], "opaque");
    let arr = vars.iter().find(|v| v["name"] == "arr").unwrap();
    assert_eq!(arr["length"], 3);
    assert_eq!(arr["fields"][0]["name"], "0");
    assert_eq!(arr["fields"][1]["name"], "2");
    assert!(
        vars.iter()
            .any(|v| v["name"] == "trap" && v["kind"] == "accessor")
    );
    assert!(
        vars.iter()
            .any(|v| v["name"] == "p" && v["kind"] == "proxy")
    );
    assert!(
        vars.iter()
            .any(|v| v["name"] == "later" && v["kind"] == "uninitialized")
    );
    assert!(
        vars.iter()
            .any(|v| v["name"] == "hits" && v["binding"] == "global" && v["value"] == "10")
    );
    assert_eq!(repl.run("hits").unwrap(), "0");
}

/// The inspector bounds long values, property lists and the number of
/// bindings without truncating the underlying session.
#[test]
fn inspect_limits() {
    let repl = Repl::new().unwrap();
    repl.run("const text = 'x'.repeat(250); let arr = Array.from({ length: 20 }, (_, i) => i)")
        .unwrap();
    let data = repl.variables().unwrap();
    let vars = data["items"].as_array().unwrap();
    let arr = vars.iter().find(|v| v["name"] == "arr").unwrap();
    assert_eq!(arr["truncated"], true);
    let string = vars.iter().find(|v| v["name"] == "text").unwrap();
    assert!(string["value"].as_str().unwrap().ends_with('…'));
    repl.run("for (let i=0; i<100; i++) globalThis['k'+i] = i")
        .unwrap();
    assert_eq!(repl.variables().unwrap()["truncated"], true);
    assert_eq!(repl.run("text.length + arr.length + k99").unwrap(), "369");
}
