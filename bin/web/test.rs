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
    let setup = original.run(start).unwrap();
    assert_eq!(setup["log"], "setup\n");
    assert_eq!(setup["completion"], "true");
    let before = original.stats().unwrap();
    let saved = original.save().unwrap();
    assert_eq!(original.stats().unwrap(), before);
    assert_eq!(original.run("release(2)").unwrap()["log"], "42\n");
    let branch = Repl::restore(&saved).unwrap();
    assert_eq!(branch.stats().unwrap(), before);
    assert_eq!(branch.run("release(60)").unwrap()["log"], "100\n");
    assert_eq!(original.run("release(60)").unwrap()["log"], "");
}

/// Syntax errors and uncaught values leave the same realm usable. Output
/// includes ready jobs, followed by the script's own completion value.
#[test]
fn guest_errors_and_jobs() {
    let repl = Repl::new().unwrap();
    repl.run("let n = 40").unwrap();
    let diagnostic = repl.run("let =").unwrap();
    assert!(
        diagnostic["diagnostic"]
            .as_str()
            .unwrap()
            .contains("syntax error"),
        "{diagnostic}"
    );
    assert_eq!(
        repl.run("throw 'oops'").unwrap()["diagnostic"],
        "Uncaught oops"
    );
    let result = repl
        .run("console.log(n, 1n); Promise.resolve('done').then(console.log); n += 2")
        .unwrap();
    assert_eq!(result["log"], "40 1n\ndone\n");
    assert_eq!(result["completion"], "42");
}

/// Bound source and console text independently, preserving whole UTF-8
/// characters and keeping overflow out of the following turn.
#[test]
fn bounded_turn() {
    let repl = Repl::new().unwrap();
    repl.run(&" ".repeat(MAX_SOURCE + 1)).unwrap_err();
    let result = repl.run("console.log('猫'.repeat(10000))").unwrap();
    assert!(
        result["log"]
            .as_str()
            .unwrap()
            .ends_with("[output truncated]")
    );
    assert_eq!(repl.run("6 * 7").unwrap()["completion"], "42");
}

/// Guest text never determines severity, and a full log cannot hide an exception.
#[test]
fn separate_transcript_fields() {
    let repl = Repl::new().unwrap();
    let result = repl.run("console.log('Uncaught fake'); ''").unwrap();
    assert_eq!(result["log"], "Uncaught fake\n");
    assert_eq!(result["completion"], "\"\"");
    assert!(result["diagnostic"].is_null());
    let result = repl
        .run("console.log('a'.repeat(20000)); throw new TypeError('oops')")
        .unwrap();
    assert!(
        result["log"]
            .as_str()
            .unwrap()
            .ends_with("[output truncated]")
    );
    assert_eq!(result["diagnostic"], "Uncaught TypeError: oops");
    assert!(result["completion"].is_null());
}

/// Lone surrogates remain distinct from each other and from the replacement
/// character, while pairs and literal backslashes survive untouched.
#[test]
fn transcript_utf16() {
    let repl = Repl::new().unwrap();
    let result = repl
        .run(r"console.log('\ud800', '\ud801', '�', '\ud83d\ude00', '\\'); '\udfff'")
        .unwrap();
    assert_eq!(result["log"], "\\uD800 \\uD801 � 😀 \\\n");
    assert_eq!(result["completion"], r"\uDFFF");
    let error = repl.run(r"throw new Error('\ud800')").unwrap();
    assert_eq!(error["diagnostic"], r"Uncaught Error: \uD800");
}

/// Presenting a thrown error must not invoke its message getter.
#[test]
fn error_accessor() {
    let repl = Repl::new().unwrap();
    let result = repl
        .run(
            "let touched = false; const e = new Error();
        Object.defineProperty(e, 'message', {get() { touched = true; }}); throw e",
        )
        .unwrap();
    assert_eq!(result["diagnostic"], "Uncaught Error");
    assert_eq!(repl.run("touched").unwrap()["completion"], "false");
}

/// Restored errors keep their brand and safe message. Prototype lookalikes
/// stay opaque and diagnostic formatting never calls guest accessors.
#[test]
fn restored_error_diagnostics() {
    let repl = Repl::new().unwrap();
    let setup = repl
        .run(
            r#"
        let touched = false;
        class Custom extends Error {
            get name() { touched = true; }
        }
        const custom = new Custom("detail");
        const aggregate = new AggregateError([], "many");
        const suppressed = new SuppressedError(1, 2, "both");
        const guarded = new Custom();
        Object.defineProperty(guarded, "message", {get() { touched = true; }});
        const detached = Object.setPrototypeOf(new Error("alone"), null);
        const fake = Object.create(Error.prototype);
    "#,
        )
        .unwrap();
    assert!(setup["diagnostic"].is_null(), "{setup}");
    let branch = Repl::restore(&repl.save().unwrap()).unwrap();
    for (source, expected) in [
        ("throw custom", "Uncaught Error: detail"),
        ("throw aggregate", "Uncaught AggregateError: many"),
        ("throw suppressed", "Uncaught SuppressedError: both"),
        ("throw guarded", "Uncaught Error"),
        ("throw detached", "Uncaught Error: alone"),
        ("throw fake", "Uncaught [object]"),
        (
            "{ using x = { [Symbol.dispose]() { throw 1; } }; throw 2; }",
            "Uncaught SuppressedError",
        ),
    ] {
        assert_eq!(
            branch.run(source).unwrap()["diagnostic"],
            expected,
            "{source}"
        );
    }
    assert_eq!(branch.run("touched").unwrap()["completion"], "false");
}

/// Rejections stay with the checkpoint until handled, outside later transcripts.
#[test]
fn rejection_status() {
    let repl = Repl::new().unwrap();
    let rejected = repl.run("const p = Promise.reject('bad')").unwrap();
    assert_eq!(rejected["unhandled"], true);
    let branch = Repl::restore(&repl.save().unwrap()).unwrap();
    let later = branch.run("42").unwrap();
    assert_eq!(later["unhandled"], true);
    assert_eq!(later["completion"], "42");
    assert_eq!(later["log"], "");
    assert!(later["diagnostic"].is_null());
    assert_eq!(branch.run("p.catch(() => {})").unwrap()["unhandled"], false);
    assert_eq!(repl.run("let =").unwrap()["unhandled"], true);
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
    assert_eq!(recovered.run("n").unwrap()["completion"], "42");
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
    assert_eq!(repl.run("1").unwrap()["completion"], "1");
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
    assert_eq!(repl.run("hits").unwrap()["completion"], "0");
}

/// Clipping a label preserves its binding identity across restore. A name
/// beyond the key budget opts out of matching instead of aliasing a peer.
#[test]
fn inspect_long_keys() {
    let repl = Repl::new().unwrap();
    repl.run(
        "{ const p = 'x'.repeat(120);
           globalThis[p + 'a'] = { n: 1 };
           globalThis[p + 'b'] = { n: 2 };
           globalThis[p.repeat(5)] = {}; }",
    )
    .unwrap();
    let data = repl.variables().unwrap();
    let vars = data["items"].as_array().unwrap();
    assert_eq!(vars.len(), 3);
    assert!(vars.iter().all(|v| v["name"] == vars[0]["name"]));
    let mut keys = Vec::new();
    for item in vars {
        let key = item.get("key").unwrap();
        if !key.is_null() {
            keys.push(key[120].as_u64().unwrap());
        }
    }
    keys.sort_unstable();
    assert_eq!(keys, [97, 98]);
    let restored = Repl::restore(&repl.save().unwrap()).unwrap();
    assert_eq!(data, restored.variables().unwrap());
}

/// A clipped surrogate pair never becomes U+FFFD. Lone surrogates survive
/// the JSON boundary in both property names and string values.
#[test]
fn inspect_utf16() {
    let repl = Repl::new().unwrap();
    repl.run(r"const obj = { edge: 'x'.repeat(119) + '😀', '\ud800': '\ud801', '\udfff': '�' }")
        .unwrap();
    let data = repl.variables().unwrap();
    let fields = &data["items"][0]["fields"];
    assert_eq!(fields[0]["value"], format!("{}…", "x".repeat(119)));
    assert_eq!(fields[1]["name"][0], 0xd800);
    assert_eq!(fields[1]["value"][0], 0xd801);
    assert_eq!(fields[2]["name"][0], 0xdfff);
    assert_eq!(fields[2]["value"], "�");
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
    assert_eq!(
        repl.run("text.length + arr.length + k99").unwrap()["completion"],
        "369"
    );
}
