//! Browser REPL contracts independent of the transport to the page.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{SnapshotReader, SnapshotWriter};
use jillclimb_fixture_text::Input;
use jillclimb_snapshot_codec::{Encoding, Output};
use jillclimb_web::{MAX_SOURCE, Repl};
use serde_json::{Value as Json, from_str};

/// Rebuild the original browser envelope without assuming today's resource list.
fn starter_checkpoint() -> Vec<u8> {
    let file = include_bytes!("starter-26.textproto");
    jillclimb_fixture_text::verify(file);
    let (header, body) = jillclimb_fixture_text::split(file);
    let mut magic = None;
    let mut log = None;
    let mut extent = None;
    let mut usage = [0u64; 8];
    // Preserve the v1 browser's resource order, not the current API's.
    let resources = [
        "parse_work",
        "compile_work",
        "verify_work",
        "fuel",
        "memory_bytes",
        "frames",
        "modules",
        "jobs",
    ];
    for line in header.lines() {
        let (field, value) = line.trim().split_once(": ").unwrap();
        match field {
            "web_magic" => magic = Some(value.trim_matches('"')),
            "web_log" => log = Some(value.parse::<u32>().unwrap()),
            "logical_bytes" => extent = Some(value.parse::<u64>().unwrap()),
            _ => {
                usage[resources.iter().position(|&k| k == field).unwrap()] = value.parse().unwrap()
            }
        }
    }
    let mut bytes = magic.unwrap().as_bytes().to_vec();
    bytes.extend(log.unwrap().to_le_bytes());
    bytes.extend(extent.unwrap().to_le_bytes());
    for value in usage {
        bytes.extend(value.to_le_bytes());
    }

    let mut input = Input::new(body);
    let mut stream = Output::new(Encoding::Varint);
    while let Some(atom) = input.read().unwrap() {
        stream.write(atom).unwrap();
    }
    bytes.extend_from_slice(stream.bytes());
    bytes
}

/// The original demo (87f6685b) saved the third starter cell on first load.
/// Opening it and saving again must not run setup or settle the promise.
#[test]
fn upgrade_starter_checkpoint() {
    let original = Repl::restore(&starter_checkpoint()).unwrap();
    let before = original.variables().unwrap();
    let saved = original.save().unwrap();
    assert!(saved.starts_with(b"JILLWEB2"));
    let upgraded = Repl::restore(&saved).unwrap();
    assert_eq!(before, upgraded.variables().unwrap());
    assert_eq!(original.stats().unwrap().0, 2109);
    assert_eq!(upgraded.stats().unwrap(), original.stats().unwrap());
    let release_two = include_str!("cases/release_two.js");
    let release_sixty = include_str!("cases/release_sixty.js");
    assert_eq!(original.run(release_two).unwrap()["log"], "42\n");
    assert_eq!(upgraded.run(release_sixty).unwrap()["log"], "100\n");
    assert_eq!(upgraded.run(release_two).unwrap()["log"], "");
}

/// A preview writer selector must match both the envelope and the realm version.
#[test]
fn preview_import_requires_matching_writer() {
    let legacy = starter_checkpoint();
    assert!(Repl::restore_owned_v35(&legacy).is_err());
    assert!(Repl::restore_owned_v37(&legacy).is_err());
    let saved = Repl::new().unwrap().save().unwrap();
    assert!(Repl::restore_owned_v35(&saved).is_err());
    assert!(Repl::restore_owned_v37(&saved).is_err());
    let restored = Repl::restore(&saved).unwrap();
    assert_eq!(restored.save().unwrap(), saved);
}

/// Rewind restores the suspended function, its original console callback and
/// its charges, without repeating setup or sharing state with the first branch.
#[test]
fn branch_while_awaiting() {
    let original = Repl::new().unwrap();
    let start = include_str!("cases/branch_while_awaiting.js");
    let setup = original.run(start).unwrap();
    assert_eq!(setup["log"], "setup\n");
    assert_eq!(setup["completion"], "true");
    let before = original.stats().unwrap();
    let saved = original.save().unwrap();
    let collected = original.stats().unwrap();
    assert_eq!(collected.0, before.0);
    assert!(collected.1 <= before.1);
    assert_eq!(
        original.run(include_str!("cases/release_two.js")).unwrap()["log"],
        "42\n"
    );
    let branch = Repl::restore(&saved).unwrap();
    assert_eq!(branch.stats().unwrap(), collected);
    assert_eq!(
        branch.run(include_str!("cases/release_sixty.js")).unwrap()["log"],
        "100\n"
    );
    assert_eq!(
        original
            .run(include_str!("cases/release_sixty.js"))
            .unwrap()["log"],
        ""
    );
}

/// Syntax errors and uncaught values leave the same realm usable. Output
/// includes ready jobs, followed by the script's own completion value.
#[test]
fn guest_errors_and_jobs() {
    let repl = Repl::new().unwrap();
    repl.run(include_str!("cases/initial_value.js")).unwrap();
    let diagnostic = repl.run(include_str!("cases/syntax_error.raw.js")).unwrap();
    assert!(
        diagnostic["diagnostic"]
            .as_str()
            .unwrap()
            .contains("syntax error"),
        "{diagnostic}"
    );
    assert_eq!(
        repl.run(include_str!("cases/throw_error.js")).unwrap()["diagnostic"],
        "uncaught oops"
    );
    let result = repl
        .run(include_str!("cases/log_and_increment.js"))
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
    let result = repl.run(include_str!("cases/bounded_turn.js")).unwrap();
    assert!(
        result["log"]
            .as_str()
            .unwrap()
            .ends_with("[output truncated]")
    );
    assert_eq!(
        repl.run(include_str!("cases/product.js")).unwrap()["completion"],
        "42"
    );
}

/// Guest text never determines severity, and a full log cannot hide an exception.
#[test]
fn separate_transcript_fields() {
    let repl = Repl::new().unwrap();
    let result = repl.run(include_str!("cases/fake_throw.js")).unwrap();
    assert_eq!(result["log"], "uncaught fake\n");
    assert_eq!(result["completion"], "\"\"");
    assert!(result["diagnostic"].is_null());
    let result = repl
        .run(include_str!("cases/throw_after_output.js"))
        .unwrap();
    assert!(
        result["log"]
            .as_str()
            .unwrap()
            .ends_with("[output truncated]")
    );
    assert_eq!(result["diagnostic"], "uncaught TypeError: oops");
    assert!(result["completion"].is_null());
}

/// Lone surrogates remain distinct from each other and from the replacement
/// character, while pairs and literal backslashes survive untouched.
#[test]
fn transcript_utf16() {
    let repl = Repl::new().unwrap();
    let result = repl.run(include_str!("cases/transcript_utf16.js")).unwrap();
    assert_eq!(result["log"], "\\uD800 \\uD801 � 😀 \\\n");
    assert_eq!(result["completion"], r"\uDFFF");
    let error = repl.run(include_str!("cases/throw_surrogate.js")).unwrap();
    assert_eq!(error["diagnostic"], r"uncaught Error: \uD800");
}

/// Presenting a thrown error must not invoke its message getter.
#[test]
fn error_accessor() {
    let repl = Repl::new().unwrap();
    let result = repl.run(include_str!("cases/error_accessor.js")).unwrap();
    assert_eq!(result["diagnostic"], "uncaught Error");
    assert_eq!(
        repl.run(include_str!("cases/touched.js")).unwrap()["completion"],
        "false"
    );
}

/// Restored errors keep their brand and safe message. Prototype lookalikes
/// stay opaque and diagnostic formatting never calls guest accessors.
#[test]
fn restored_error_diagnostics() {
    let repl = Repl::new().unwrap();
    let setup = repl
        .run(include_str!("cases/restored_error_diagnostics.js"))
        .unwrap();
    assert!(setup["diagnostic"].is_null(), "{setup}");
    let branch = Repl::restore(&repl.save().unwrap()).unwrap();
    for (source, expected) in [
        (
            include_str!("cases/throw_custom.js"),
            "uncaught Error: detail",
        ),
        (
            include_str!("cases/throw_aggregate.js"),
            "uncaught AggregateError: many",
        ),
        (
            include_str!("cases/throw_suppressed.js"),
            "uncaught SuppressedError: both",
        ),
        (include_str!("cases/throw_guarded.js"), "uncaught Error"),
        (
            include_str!("cases/throw_detached.js"),
            "uncaught Error: alone",
        ),
        (include_str!("cases/throw_fake.js"), "uncaught [object]"),
        (
            include_str!("cases/throw_disposing.js"),
            "uncaught SuppressedError",
        ),
    ] {
        assert_eq!(
            branch.run(source).unwrap()["diagnostic"],
            expected,
            "{source}"
        );
    }
    assert_eq!(
        branch.run(include_str!("cases/touched.js")).unwrap()["completion"],
        "false"
    );
}

/// Rejections stay with the checkpoint until handled, outside later transcripts.
#[test]
fn rejection_status() {
    let repl = Repl::new().unwrap();
    let rejected = repl.run(include_str!("cases/reject.js")).unwrap();
    assert_eq!(rejected["unhandled"], true);
    let branch = Repl::restore(&repl.save().unwrap()).unwrap();
    let later = branch.run(include_str!("cases/forty_two.js")).unwrap();
    assert_eq!(later["unhandled"], true);
    assert_eq!(later["completion"], "42");
    assert_eq!(later["log"], "");
    assert!(later["diagnostic"].is_null());
    assert_eq!(
        branch.run(include_str!("cases/catch.js")).unwrap()["unhandled"],
        false
    );
    assert_eq!(
        repl.run(include_str!("cases/syntax_error.raw.js")).unwrap()["unhandled"],
        true
    );
}

/// Releasing a large buffer frees memory but not the work of filling it.
/// The checkpoint must admit the accumulated fuel on restore too.
#[test]
fn metering_without_quotas() {
    let repl = Repl::new().unwrap();
    repl.run(include_str!("cases/save_answer.js")).unwrap();
    let saved = repl.save().unwrap();
    let result = repl.run(include_str!("cases/exhaust_storage.js")).unwrap();
    assert!(result["diagnostic"].is_null(), "{result}");
    let (fuel, bytes) = repl.stats().unwrap();
    assert!(fuel > 10_000_000 && bytes > 64 * 1024 * 1024);
    repl.run(include_str!("cases/release_storage.js")).unwrap();
    let after = repl.stats().unwrap();
    assert!(after.0 > fuel && after.1 < bytes);
    let restored = Repl::restore(&repl.save().unwrap()).unwrap();
    let collected = repl.stats().unwrap();
    assert_eq!(collected.0, after.0);
    assert!(collected.1 <= after.1);
    assert_eq!(restored.stats().unwrap(), collected);
    assert_eq!(
        restored
            .run(include_str!("cases/buffer_length.js"))
            .unwrap()["completion"],
        "0"
    );
    let recovered = Repl::restore(&saved).unwrap();
    assert_eq!(
        recovered.run(include_str!("cases/read_answer.js")).unwrap()["completion"],
        "42"
    );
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
    assert_eq!(
        repl.run(include_str!("cases/one.js")).unwrap()["completion"],
        "1"
    );
}

/// A checkpoint preserves the actual promise state and lexical values, not
/// just their declaration text. Inspection neither spends fuel nor changes it.
#[test]
fn inspect_across_branches() {
    let repl = Repl::new().unwrap();
    repl.run(include_str!("cases/inspect_across_branches.js"))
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

    for (source, input, output) in [
        (include_str!("cases/release_two.js"), "2", "42"),
        (include_str!("cases/release_sixty.js"), "60", "100"),
    ] {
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
    repl.run(include_str!("cases/inspect_without_guest_code.js"))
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
    assert_eq!(
        repl.run(include_str!("cases/read_hits.js")).unwrap()["completion"],
        "0"
    );
}

/// Clipping a label preserves its binding identity across restore. A name
/// beyond the key budget opts out of matching instead of aliasing a peer.
#[test]
fn inspect_long_keys() {
    let repl = Repl::new().unwrap();
    repl.run(include_str!("cases/inspect_long_keys.js"))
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
    repl.run(include_str!("cases/inspect_utf16.js")).unwrap();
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
    repl.run(include_str!("cases/long_values.js")).unwrap();
    let data = repl.variables().unwrap();
    let vars = data["items"].as_array().unwrap();
    let arr = vars.iter().find(|v| v["name"] == "arr").unwrap();
    assert_eq!(arr["truncated"], true);
    let string = vars.iter().find(|v| v["name"] == "text").unwrap();
    assert!(string["value"].as_str().unwrap().ends_with('…'));
    repl.run(include_str!("cases/many_globals.js")).unwrap();
    assert_eq!(repl.variables().unwrap()["truncated"], true);
    assert_eq!(
        repl.run(include_str!("cases/inspect_omitted.js")).unwrap()["completion"],
        "369"
    );
}

/// Reading a window never redraws it. Restored buttons close over their own
/// checkpoint's state, even after the original component has been removed.
#[test]
fn window_across_branches() {
    let main = Repl::new().unwrap();
    let setup = main.run(include_str!("cases/window_counter.js")).unwrap();
    assert!(setup["diagnostic"].is_null(), "{setup}");
    let saved = main.save().unwrap();
    let before = main.stats().unwrap();
    let display = main.view().unwrap();
    let tree: Json = from_str(&display).unwrap();
    assert_eq!(tree["children"][0]["text"], "40");
    assert_eq!(tree["children"][1]["onClick"], 0);
    assert_eq!(main.stats().unwrap(), before);
    assert_eq!(main.save().unwrap(), saved);

    let click = include_str!("cases/window_click.js");
    main.run(click).unwrap();
    let tip = main.save().unwrap();
    main.run(include_str!("cases/window_clear.js")).unwrap();
    assert_eq!(main.view().unwrap(), "null");

    let fork = Repl::restore(&saved).unwrap();
    assert_eq!(fork.view().unwrap(), display);
    assert_eq!(fork.stats().unwrap(), before);
    assert_eq!(
        fork.run(include_str!("cases/window_renders.js")).unwrap()["completion"],
        "2"
    );
    fork.run(include_str!("cases/window_double.js")).unwrap();
    fork.run(click).unwrap();
    let tree: Json = from_str(&fork.view().unwrap()).unwrap();
    assert_eq!(tree["children"][0]["text"], "48");

    let forward = Repl::restore(&tip).unwrap();
    let tree: Json = from_str(&forward.view().unwrap()).unwrap();
    assert_eq!(tree["children"][0]["text"], "44");
    forward.run(click).unwrap();
    assert_eq!(forward.view().unwrap(), fork.view().unwrap());
}

/// Jobs may draw after the script returns. A rejected render must not
/// replace the last good tree or its callbacks.
#[test]
fn window_after_jobs_and_errors() {
    let repl = Repl::new().unwrap();
    repl.run(include_str!("cases/window_promise.js")).unwrap();
    let button = repl.view().unwrap();
    let saved = repl.save().unwrap();
    for source in [
        include_str!("cases/window_long_text.js"),
        include_str!("cases/window_many_nodes.js"),
        include_str!("cases/window_invalid_handler.js"),
        include_str!("cases/window_throw_render.js"),
        include_str!("cases/window_throw_effect.js"),
    ] {
        let attempt = Repl::restore(&saved).unwrap();
        let error = attempt.run(source).unwrap_err();
        assert!(error.contains("window render failed"), "{source}: {error}");
    }
    let branch = Repl::restore(&saved).unwrap();
    assert_eq!(branch.view().unwrap(), button);
    branch.run(include_str!("cases/window_click.js")).unwrap();
    assert_eq!(branch.view().unwrap(), r#""<b>done</b>""#);
}

/// The browser transcript uses the compiler's byte offset and exact cause.
#[test]
fn literal_diagnostics() {
    let repl = Repl::new().unwrap();
    for (source, reason) in [
        (
            include_str!("cases/diagnostic_escape.raw.js"),
            "invalid string escape",
        ),
        (
            include_str!("cases/diagnostic_unterminated.raw.js"),
            "unterminated string or template",
        ),
    ] {
        assert_eq!(
            repl.run(source).unwrap()["diagnostic"],
            format!("JavaScript syntax error at byte 9: {reason}")
        );
    }
    assert_eq!(
        repl.run(include_str!("cases/product.js")).unwrap()["completion"],
        "42"
    );
}
