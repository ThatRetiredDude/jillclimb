#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::io::Write;
use std::process::{Command, Output, Stdio};

use jillclimb_worker_limits::WorkerLimits;

fn embedder() -> Command {
    Command::new(
        env::current_dir()
            .unwrap()
            .join(env::var_os("EMBEDDER").unwrap()),
    )
}

fn send(bytes: &[u8]) -> Output {
    send_lane(bytes, &[])
}

fn send_lane(bytes: &[u8], lane: &[&str]) -> Output {
    let mut child = embedder()
        .arg("--conformance")
        .args(lane)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}

fn request(mode: &str, source: &str) -> String {
    request_parts(mode, &[source])
}

fn request_parts(mode: &str, parts: &[&str]) -> String {
    let output = send(&frame(mode, parts));
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

fn raw(source: &str) -> String {
    request_parts("script", &[source, "a.js", "default"])
}

/// Both primary execution modes obey the common guest contract.
#[test]
fn shared_language_behavior() {
    let source = std::fs::read_to_string("tests/conformance/host/behavior.js").unwrap();
    assert_eq!(request("script", &source), "ok\n");
    assert_eq!(raw(&source), "ok\n");
}

/// A postlude can require additional work after the drain but never
/// rescue a rejection, a missing completion, or a thrown subject.
#[test]
fn postlude_only_vetoes() {
    let check =
        |mode, code, post| request_parts(mode, &[code, "a.js", "default", "postlude", post]);
    let done = include_str!("embedder_cases/complete.js");
    assert_eq!(
        check(
            "script",
            include_str!("embedder_cases/postlude_only_vetoes.js"),
            include_str!("embedder_cases/check_n.js")
        ),
        "ok\n"
    );
    assert_eq!(
        check(
            "script",
            include_str!("embedder_cases/reject_into_p.js"),
            include_str!("embedder_cases/handle_p.js")
        ),
        "unsupported\n"
    );
    assert_eq!(
        check(
            "script",
            include_str!("embedder_cases/throw_range.js"),
            include_str!("embedder_cases/throw_syntax.js")
        ),
        "throw RangeError\n"
    );
    assert_eq!(
        check(
            "script",
            include_str!("embedder_cases/zero.js"),
            include_str!("embedder_cases/throw_type.js")
        ),
        "unsupported\n"
    );
    assert_eq!(
        check(
            "script",
            include_str!("embedder_cases/zero.js"),
            include_str!("embedder_cases/reject.js")
        ),
        "unsupported\n"
    );
    assert_eq!(
        check("async-script", include_str!("embedder_cases/zero.js"), done),
        "failure\n"
    );
    assert_eq!(check("async-script", done, done), "failure\n");
    for fields in [
        [
            "postlude",
            include_str!("embedder_cases/zero.js"),
            "postlude",
            include_str!("embedder_cases/one_literal.js"),
        ],
        ["shell", "share", "shell", "timeout"],
        [
            "shell",
            "undeclared",
            "postlude",
            include_str!("embedder_cases/zero.js"),
        ],
    ] {
        let mut parts = vec![
            include_str!("embedder_cases/open_comment.raw.js"),
            "a.js",
            "default",
        ];
        parts.extend(fields);
        assert!(!send(&frame("script", &parts)).status.success());
    }
}

/// Each listing resolves only its function's instructions. Ambiguous
/// source and functions absent from the subject can't receive credit.
#[test]
fn compiled_listings() {
    let run = |code| request_parts("script", &[code, "a.js", "default", "shell", "disassemble"]);
    let source = include_str!("embedder_cases/compiled_listings.js");
    assert_eq!(run(source), "ok\n");
    assert_eq!(
        run(include_str!("embedder_cases/compiled_listings_2.js")),
        "unsupported\n"
    );
    assert_eq!(
        run(include_str!("embedder_cases/native_instructions.js")),
        "throw TypeError\n"
    );
    assert_eq!(
        raw(include_str!("embedder_cases/no_instructions.js")),
        "throw ReferenceError\n"
    );
}

/// A guest timer can cancel its request. Shell grants do not leak
/// between requests, and local buffer aliases share writes in both directions.
#[test]
fn shell_capabilities() {
    let mut frames = frame(
        "script",
        &[
            include_str!("embedder_cases/timeout.js"),
            "a.js",
            "default",
            "shell",
            "timeout",
        ],
    );
    frames.extend(frame(
        "script",
        &[
            include_str!("embedder_cases/shell_capabilities.js"),
            "a.js",
            "default",
            "shell",
            "share",
        ],
    ));
    frames.extend(frame(
        "script",
        &[
            include_str!("embedder_cases/shell_capabilities_2.js"),
            "a.js",
            "default",
        ],
    ));
    let output = send(&frames);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"timeout\nok\nok\n");
}

fn frame(mode: &str, parts: &[&str]) -> Vec<u8> {
    let mut payload = mode.as_bytes().to_vec();
    for part in parts {
        write!(payload, " {}", part.len()).unwrap();
    }
    payload.push(b'\n');
    for part in parts {
        payload.extend_from_slice(part.as_bytes());
    }
    let mut bytes = u32::try_from(payload.len()).unwrap().to_le_bytes().to_vec();
    bytes.extend_from_slice(&payload);
    bytes
}

/// The standalone host prints the result of executing verified bytecode.
#[test]
fn example() {
    let output = embedder().output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"7\n");
    assert!(output.stderr.is_empty());
}

/// A script can pass only if compilation and execution both succeed.
#[test]
fn script() {
    assert_eq!(
        request("script", include_str!("embedder_cases/script.js")),
        "ok\n"
    );
    assert_eq!(
        request("script", include_str!("embedder_cases/open_comment.raw.js")),
        "parse SyntaxError\n"
    );
    assert_ne!(
        request("script", include_str!("embedder_cases/throw_one.js")),
        "ok\n"
    );
}

/// Only the test source can produce a parse verdict. Invalid or throwing
/// preludes and an absent completion signal must never count as success.
#[test]
fn test_phases() {
    let context = |mode, source, helper| {
        request_parts(
            mode,
            &[source, "probe.js", "default", "harness/helper.js", helper],
        )
    };
    assert_eq!(
        context(
            "script",
            include_str!("embedder_cases/one.js"),
            include_str!("embedder_cases/two.js")
        ),
        "ok\n"
    );
    assert_eq!(
        context(
            "script",
            include_str!("embedder_cases/open_comment.raw.js"),
            include_str!("embedder_cases/two.js")
        ),
        "parse SyntaxError\n"
    );
    assert_eq!(
        context(
            "module",
            include_str!("embedder_cases/open_comment.raw.js"),
            include_str!("embedder_cases/two.js")
        ),
        "parse SyntaxError\n"
    );
    assert_eq!(
        context(
            "script",
            include_str!("embedder_cases/one.js"),
            include_str!("embedder_cases/open_comment.raw.js")
        ),
        "unsupported\n"
    );
    assert_eq!(
        context(
            "script",
            include_str!("embedder_cases/one.js"),
            include_str!("embedder_cases/throw_two.js")
        ),
        "unsupported\n"
    );
    assert_ne!(
        context(
            "script",
            include_str!("embedder_cases/throw_one.js"),
            include_str!("embedder_cases/two.js")
        ),
        "ok\n"
    );
    assert_ne!(
        context(
            "async-script",
            include_str!("embedder_cases/one.js"),
            include_str!("embedder_cases/two.js")
        ),
        "ok\n"
    );
}

/// Only the prelude's own constructor and prototype identify its
/// ordinary runtime errors. Forged names and getters cannot supply it.
#[test]
fn harness_constructor_identity() {
    let helper = include_str!("embedder_cases/install_test262_error.js");
    let context = |mode, source, helper| {
        request_parts(
            mode,
            &[source, "a.js", "default", "harness/helper.js", helper],
        )
    };
    let subject = include_str!("embedder_cases/test262_error.js");
    for mode in ["script", "module"] {
        assert_eq!(context(mode, subject, helper), "throw Test262Error\n");
        assert_eq!(
            context(mode, include_str!("embedder_cases/throw_type.js"), helper),
            "throw TypeError\n"
        );
        assert_eq!(
            context(
                mode,
                include_str!("embedder_cases/open_comment.raw.js"),
                helper
            ),
            "parse SyntaxError\n"
        );
        assert_eq!(
            context(
                mode,
                subject,
                include_str!("embedder_cases/empty_test262_error.raw.js")
            ),
            "unsupported\n"
        );
    }
    assert_eq!(
        raw(include_str!("embedder_cases/empty_test262_error.raw.js")),
        "failure\n"
    );
    for source in [
        include_str!("embedder_cases/harness_constructor_identity.js"),
        include_str!("embedder_cases/harness_constructor_identity_2.js"),
        include_str!("embedder_cases/harness_constructor_identity_3.js"),
        include_str!("embedder_cases/harness_constructor_identity_4.js"),
        include_str!("embedder_cases/harness_constructor_identity_5.js"),
        include_str!("embedder_cases/harness_constructor_identity_6.js"),
        include_str!("embedder_cases/harness_constructor_identity_7.js"),
        include_str!("embedder_cases/harness_constructor_identity_8.js"),
        include_str!("embedder_cases/harness_constructor_identity_9.js"),
        include_str!("embedder_cases/harness_constructor_identity_10.js"),
        include_str!("embedder_cases/harness_constructor_identity_11.js"),
    ] {
        assert_eq!(context("script", source, helper), "failure\n", "{source}");
    }
    assert_eq!(
        context(
            "async-script",
            include_str!("embedder_cases/harness_constructor_identity_12.js"),
            helper
        ),
        "failure\n"
    );
}

/// The module goal isolates declarations, inherits the global prelude
/// and distinguishes parse errors, denied dependencies and guest throws.
#[test]
fn standalone_modules() {
    let module = |source| {
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "harness/globals.js",
                include_str!("embedder_cases/standalone_modules.js"),
                "./irrelevant.js",
                include_str!("embedder_cases/open_comment.raw.js"),
            ],
        )
    };
    assert_eq!(
        module(include_str!("embedder_cases/standalone_modules_2.js")),
        "ok\n"
    );
    assert_eq!(
        module(include_str!("embedder_cases/with_object.js")),
        "parse SyntaxError\n"
    );
    assert_eq!(
        module(include_str!("embedder_cases/standalone_modules_3.js")),
        "throw TypeError\n"
    );
    assert_eq!(
        module(include_str!("embedder_cases/standalone_modules_4.js")),
        "unsupported\n"
    );
    let asynchronous = |source| request_parts("async-module", &[source, "root.js", "default"]);
    assert_eq!(
        asynchronous(include_str!("embedder_cases/default_one.js")),
        "failure\n"
    );
    assert_eq!(
        asynchronous(include_str!("embedder_cases/standalone_modules_5.js")),
        "ok\n"
    );
}

/// Resolve transitive imports by exact name, including an escaped
/// specifier and a cycle back to the root. Observe live exported cells.
#[test]
fn module_graph() {
    let source = include_str!("embedder_cases/module_graph.js");
    assert_eq!(
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "./b.js",
                include_str!("embedder_cases/module_graph_2.js"),
                "./c.js",
                include_str!("embedder_cases/module_graph_3.js"),
            ]
        ),
        "ok\n"
    );
}

/// Helpers, imports, a derived realm and a resumed job each do more than
/// ten million units of work. Replay also exercises the cached helper.
#[test]
fn module_and_jobs_inherit_upstream_fuel() {
    let helper = include_str!("embedder_cases/module_and_jobs_inherit_upstream_fuel.js");
    let root = include_str!("embedder_cases/module_and_jobs_inherit_upstream_fuel_2.js");
    let case = frame(
        "async-module",
        &[
            root,
            "root.js",
            "default",
            "harness/resize.js",
            helper,
            "./dep.js",
            include_str!("embedder_cases/module_and_jobs_inherit_upstream_fuel_3.js"),
        ],
    );
    let result = send(&case.repeat(2));
    assert!(result.status.success());
    assert_eq!(result.stdout, b"ok\nok\n");
    assert!(result.stderr.is_empty());
}

/// The imported source exceeds the default source limit. Its async job
/// allocates beyond the default memory ceiling inside a derived realm.
#[test]
fn imports_and_derived_realms_inherit_permissive_limits() {
    let mut dependency = " ".repeat(1_048_577);
    dependency.push_str(include_str!(
        "embedder_cases/imports_and_derived_realms_inherit_permissive_limits.js"
    ));
    let root =
        include_str!("embedder_cases/imports_and_derived_realms_inherit_permissive_limits_2.js");
    let mut cases = frame(
        "async-module",
        &[root, "root.js", "default", "./dep.js", &dependency],
    );
    cases.extend(frame(
        "module",
        &[include_str!("embedder_cases/dep.js"), "root.js", "default"],
    ));
    let result = send(&cases);
    assert!(result.status.success());
    assert_eq!(result.stdout, b"ok\nunsupported\n");
    assert!(result.stderr.is_empty());
}

/// The loader separates unknown keys, invalid JSON and ungranted
/// module types from duplicate-key errors in the importing source.
#[test]
fn static_attributes_preserve_phase_and_capability() {
    for (source, expected) in [
        (
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability.js"),
            "ok\n",
        ),
        (
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability_2.js"),
            "resolution SyntaxError\n",
        ),
        (
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability_3.raw.js"),
            "parse SyntaxError\n",
        ),
        (
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability_4.js"),
            "ok\n",
        ),
        (
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability_5.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability_6.js"),
            "resolution SyntaxError\n",
        ),
    ] {
        assert_eq!(
            request_parts(
                "module",
                &[
                    source,
                    "root.js",
                    "default",
                    "./dep.js",
                    "",
                    "./data.json",
                    "{"
                ]
            ),
            expected
        );
    }
}

/// Exact host names grant only an empty JS module. They cannot authorize
/// relative paths, different types or any neighboring bare specifier.
#[test]
fn empty_bare_modules_are_explicit() {
    for (body, expected) in [
        (
            include_str!("embedder_cases/empty_bare_modules_are_explicit.js"),
            "ok\n",
        ),
        (
            include_str!("embedder_cases/empty_bare_modules_are_explicit_2.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/empty_bare_modules_are_explicit_3.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/empty_bare_modules_are_explicit_4.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/empty_bare_modules_are_explicit_5.js"),
            "unsupported\n",
        ),
    ] {
        assert_eq!(
            request_parts(
                "module",
                &[
                    body,
                    "root.js",
                    "default",
                    "module-empty",
                    "",
                    "module-empty",
                    "x"
                ]
            ),
            expected
        );
    }
}

/// An opposing assertion can classify a raw failure, never turn it
/// into a pass. Count completed checks and veto any stray replay jobs.
#[test]
fn conflict_controls() {
    let check =
        |source, replay| request_parts("witness", &[source, "a.js", replay, "1", "default"]);
    let rejected = include_str!("embedder_cases/reject.js");
    let replay = include_str!("embedder_cases/conflict_controls.js");
    assert_eq!(
        check(rejected, replay),
        "verified single unhandled rejection\n"
    );
    assert_eq!(
        check(
            include_str!("embedder_cases/conflict_controls_2.js"),
            replay
        ),
        "verified multiple unhandled rejections\n"
    );
    assert_eq!(
        check(include_str!("embedder_cases/zero.js"), replay),
        "ok\n"
    );
    assert_eq!(
        check(
            include_str!("embedder_cases/throw_type_terminated.js"),
            replay
        ),
        "throw TypeError\n"
    );
    for failed in [
        include_str!("embedder_cases/zero.js"),
        include_str!("embedder_cases/conflict_controls_3.js"),
        include_str!("embedder_cases/conflict_controls_4.js"),
        include_str!("embedder_cases/conflict_controls_5.js"),
        include_str!("embedder_cases/open_comment.raw.js"),
    ] {
        let result = check(rejected, failed);
        assert!(!result.starts_with("verified") && !result.starts_with("ok"));
    }
    assert_eq!(
        request_parts("async-witness", &[rejected, "a.js", replay, "1", "default"]),
        "failure\n"
    );
}

/// Intentional rejections need a witnessed call and the right reason.
/// A stray identical rejection, a different captured promise, a failed
/// assertion or an absent completion signal must veto the witness.
#[test]
fn rejection_witnesses_do_not_hide_failures() {
    let original = include_str!("embedder_cases/reject_terminated.js");
    let capture = include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures.js");
    let check = include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_2.js");
    let run = |mode, source, replay| {
        request_parts(
            mode,
            &[
                source,
                "root.js",
                replay,
                check,
                "default",
                "harness/marker.js",
                include_str!("embedder_cases/rejection_marker.js"),
            ],
        )
    };
    let verified = "ok checked-rejection\n";
    assert_eq!(run("rejection", original, capture), verified);
    for (source, replay) in [
        (
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_3.js"),
            capture,
        ),
        (
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_4.js"),
            capture,
        ),
        (
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_5.js"),
            capture,
        ),
        (
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_6.js"),
            capture,
        ),
        (
            original,
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_7.js"),
        ),
        (
            original,
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_8.js"),
        ),
        (
            original,
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_9.js"),
        ),
        (
            original,
            include_str!("embedder_cases/rejection_witnesses_do_not_hide_failures_10.js"),
        ),
    ] {
        assert_ne!(run("rejection", source, replay), verified);
    }
    assert_ne!(run("async-rejection", original, capture), verified);
}

/// A supplied file has distinct identities as JavaScript and as text.
/// Repeated requests for one type retain the same namespace and value.
#[test]
fn module_identity_includes_type() {
    let file = include_str!("embedder_cases/module_identity_includes_type.raw.js");
    let source = include_str!("embedder_cases/module_identity_includes_type_2.js");
    assert_eq!(
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "./dep.js",
                file,
                "./other.js",
                file
            ]
        ),
        "ok\n"
    );
    let source = include_str!("embedder_cases/module_identity_includes_type_3.raw.js");
    assert_eq!(
        request_parts("module", &[source, "root.js", "default"]),
        "ok\n"
    );
}

/// JSON and text keep distinct namespaces. Only imports of the same
/// file and type share a mutable default export, including through re-exports.
#[test]
fn json_module_identity() {
    let data = r#"{"__proto__": [1]}"#;
    let source = include_str!("embedder_cases/json_module_identity.js");
    assert_eq!(
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "./data.json",
                data,
                "./other.json",
                data,
                "./forward.js",
                include_str!("embedder_cases/json_module_identity_2.js"),
            ],
        ),
        "ok\n"
    );
}

/// JSON requires the exact type, a supplied .json file and UTF-8 bytes.
/// A directory listing, the entry module and other file types grant nothing.
#[test]
fn json_requires_explicit_fixture_and_type() {
    for (source, expected) in [
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_2.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_3.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_4.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_5.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_6.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_7.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_8.js"),
            "resolution SyntaxError\n",
        ),
        (
            include_str!("embedder_cases/json_requires_explicit_fixture_and_type_9.js"),
            "resolution SyntaxError\n",
        ),
    ] {
        let result = request_parts(
            "module",
            &[
                source,
                "root.json",
                "default",
                "./dep.js",
                "true",
                "./data.json",
                r#"{"x":1}"#,
                "module-directory",
                "data.json\0dep.js\0private.json\0root.json",
            ],
        );
        assert_eq!(result, expected, "{source}");
    }
    let mut invalid = frame(
        "module",
        &[
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability_6.js"),
            "root.js",
            "default",
            "./data.json",
            "?",
        ],
    );
    *invalid.last_mut().unwrap() = 0xff;
    let output = send(&invalid);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"unsupported\n");
}

/// Text preserves every supplied character and never runs the dependency.
/// Missing files, unsupported types and invalid UTF-8 remain denied.
#[test]
fn static_text_requires_a_matching_grant() {
    let run = |source, dependency| {
        request_parts(
            "module",
            &[source, "root.js", "default", "./dep.js", dependency],
        )
    };
    assert_eq!(
        run(
            include_str!("embedder_cases/static_text_requires_a_matching_grant.js"),
            "\";globalThis.ran=1;//\r\n\0🐈\\",
        ),
        "ok\n"
    );
    for (source, expected) in [
        (
            include_str!("embedder_cases/static_text_requires_a_matching_grant_2.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/static_text_requires_a_matching_grant_3.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/static_text_requires_a_matching_grant_4.js"),
            "unsupported\n",
        ),
        (
            include_str!("embedder_cases/static_text_requires_a_matching_grant_5.js"),
            "resolution SyntaxError\n",
        ),
        (
            include_str!("embedder_cases/static_text_requires_a_matching_grant_6.js"),
            "resolution SyntaxError\n",
        ),
    ] {
        assert_eq!(
            run(
                source,
                include_str!("embedder_cases/static_text_requires_a_matching_grant_7.js")
            ),
            expected,
            "{source}"
        );
    }
    let mut invalid = frame(
        "module",
        &[
            include_str!("embedder_cases/static_attributes_preserve_phase_and_capability_4.js"),
            "root.js",
            "default",
            "./dep.js",
            "?",
        ],
    );
    *invalid.last_mut().unwrap() = 0xff;
    let output = send(&invalid);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"unsupported\n");
}

/// Only a genuine dependency or linking error may provide a resolution
/// verdict. A guest throw from dependency evaluation remains a runtime error.
#[test]
fn module_phases() {
    let module = |subject, dependency| {
        request_parts(
            "module",
            &[subject, "root.js", "default", "./dep.js", dependency],
        )
    };
    let imports = include_str!("embedder_cases/module_phases.js");
    assert_eq!(
        module(
            include_str!("embedder_cases/incomplete_import.raw.js"),
            include_str!("embedder_cases/open_comment.raw.js")
        ),
        "parse SyntaxError\n"
    );
    assert_eq!(
        module(imports, include_str!("embedder_cases/open_comment.raw.js")),
        "resolution SyntaxError\n"
    );
    assert_eq!(
        module(imports, include_str!("embedder_cases/throw_one.js")),
        "resolution SyntaxError\n"
    );
    assert_eq!(
        module(imports, include_str!("embedder_cases/module_phases_2.js")),
        "throw TypeError\n"
    );
    assert_eq!(
        module(
            include_str!("embedder_cases/module_phases_3.js"),
            include_str!("embedder_cases/open_comment.raw.js")
        ),
        "unsupported\n"
    );
    assert_eq!(
        module(
            include_str!("embedder_cases/module_phases_4.js"),
            include_str!("embedder_cases/open_comment.raw.js")
        ),
        "unsupported\n"
    );
    assert_eq!(
        request_parts(
            "module",
            &[
                include_str!("embedder_cases/module_phases_5.js"),
                "root.js",
                "default",
                "./a.json",
                "/*"
            ]
        ),
        "unsupported\n"
    );
    for files in [
        [
            "./dep.js",
            "",
            "./dep.js",
            include_str!("embedder_cases/open_comment.raw.js"),
        ],
        ["./root.js", "", "./dep.js", ""],
    ] {
        let mut parts = vec![imports, "root.js", "default"];
        parts.extend(files);
        let output = send(&frame("module", &parts));
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

/// Fixture identity follows the exact decoded name. Equivalent escapes
/// reuse a key, while byte-identical modules with different names stay distinct.
#[test]
fn fixture_identities() {
    let source = include_str!("embedder_cases/fixture_identities.js");
    let dependency = include_str!("embedder_cases/fixture_identities_2.js");
    assert_eq!(
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "./é.js",
                dependency,
                "./e\u{301}.js",
                dependency
            ]
        ),
        "ok\n"
    );
}

/// Unrequested files remain inert in both goals. An ambiguous fixture
/// frame cannot masquerade as a guest parse error, even for a script.
#[test]
fn fixture_frame_validation() {
    for mode in ["script", "module"] {
        let mut bytes = frame(
            mode,
            &[
                include_str!("embedder_cases/answer.js"),
                "root.js",
                "default",
                "./unused.js",
                include_str!("embedder_cases/x.raw.js"),
            ],
        );
        *bytes.last_mut().unwrap() = 0xff;
        let result = send(&bytes);
        assert!(result.status.success());
        assert_eq!(result.stdout, b"ok\n");
        let bytes = frame(
            mode,
            &[
                include_str!("embedder_cases/open_comment.raw.js"),
                "root.js",
                "default",
                "./a.js",
                "",
                "./a.js",
                "",
            ],
        );
        let result = send(&bytes);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
}

/// Concurrent and chained requests reuse the same namespace and live
/// bindings. The dependency body runs only once in either root goal.
#[test]
fn dynamic_fixture_identity() {
    let source = include_str!("embedder_cases/dynamic_fixture_identity.js");
    for mode in ["async-script", "async-module"] {
        assert_eq!(
            request_parts(
                mode,
                &[
                    source,
                    "root.js",
                    "default",
                    "./a.js",
                    include_str!("embedder_cases/dynamic_fixture_identity_2.js"),
                    "./b.js",
                    include_str!("embedder_cases/dynamic_fixture_identity_3.js"),
                    "./unused.js",
                    include_str!("embedder_cases/open_comment.raw.js"),
                ]
            ),
            "ok\n"
        );
    }
}

/// Separate evaluation graphs cannot execute a shared dependency twice.
/// Early success, a guest throw and byte-identical referrers cannot hide it.
#[test]
fn dynamic_overlap() {
    for dependency in [
        include_str!("embedder_cases/dynamic_overlap.js"),
        include_str!("embedder_cases/dynamic_overlap_2.js"),
    ] {
        for (finish, expected) in [
            (include_str!("embedder_cases/complete.js"), "ok\n"),
            (
                include_str!("embedder_cases/throw_type.js"),
                "throw TypeError\n",
            ),
        ] {
            let source = format!(
                include_str!("embedder_cases/dynamic_overlap.js.in"),
                finish = finish
            );
            assert_eq!(
                request_parts(
                    "async-script",
                    &[
                        &source,
                        "root.js",
                        "default",
                        "./a.js",
                        dependency,
                        "./b.js",
                        dependency,
                        "./c.js",
                        include_str!("embedder_cases/dynamic_overlap_3.js"),
                    ]
                ),
                expected,
                "{dependency} {finish}"
            );
        }
    }
    assert_eq!(
        request_parts(
            "module",
            &[
                include_str!("embedder_cases/dynamic_overlap_4.js"),
                "root.js",
                "default"
            ],
        ),
        "ok\n"
    );
    assert_eq!(
        request_parts(
            "script",
            &[
                include_str!("embedder_cases/dynamic_overlap_5.js"),
                "root.js",
                "default",
                "./granted.js",
                "",
            ]
        ),
        "unsupported\n"
    );
}

/// Separate names with identical images still denote distinct modules.
/// Repeat grants to the same importing source preserve namespace identity.
#[test]
fn distinct_named_images() {
    let source = include_str!("embedder_cases/distinct_named_images.js");
    let module = include_str!("embedder_cases/distinct_named_images_2.js");
    assert_eq!(
        request_parts(
            "async-script",
            &[
                source, "root.js", "default", "./a.js", module, "./b.js", module
            ],
        ),
        "ok\n"
    );
}

/// Each invocation authorizes its own fixture bytes. A stale registry
/// or program from the preceding request cannot answer a new import.
#[test]
fn dynamic_grant_lifetime() {
    let subject = include_str!("embedder_cases/dynamic_grant_lifetime.js");
    let mut frames = Vec::new();
    for dependency in [
        include_str!("embedder_cases/dynamic_grant_lifetime_2.js"),
        include_str!("embedder_cases/dynamic_grant_lifetime_3.js"),
    ] {
        frames.extend(frame(
            "async-script",
            &[subject, "root.js", "default", "./dep.js", dependency],
        ));
    }
    frames.extend(frame("async-script", &[subject, "root.js", "default"]));
    let result = send(&frames);
    assert!(result.status.success());
    assert_eq!(result.stdout, b"ok\nfailure\nunsupported\n");
}

/// Calling a primary closure from a child preserves its referrer. A
/// child closure cannot borrow the caller's grant or hide a denial.
#[test]
fn fixture_grants_follow_defining_realm() {
    let primary = include_str!("embedder_cases/fixture_grants_follow_defining_realm.js");
    let foreign = include_str!("embedder_cases/fixture_grants_follow_defining_realm_2.js");
    for mode in ["async-script", "async-module"] {
        let mut frames = Vec::new();
        for (source, file) in [
            (
                primary,
                include_str!("embedder_cases/fixture_grants_follow_defining_realm_3.js"),
            ),
            (
                primary,
                include_str!("embedder_cases/fixture_grants_follow_defining_realm_4.js"),
            ),
            (
                foreign,
                include_str!("embedder_cases/fixture_grants_follow_defining_realm_3.js"),
            ),
        ] {
            frames.extend(frame(
                mode,
                &[source, "root.js", "default", "./dep.js", file],
            ));
        }
        frames.extend(frame(
            "script",
            &[include_str!("embedder_cases/dynamic_dep.js")],
        ));
        let output = send(&frames);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"ok\nfailure\nunsupported\nunsupported\n");
        assert!(output.stderr.is_empty());
    }
}

/// A malformed request target or a missing export rejects the import
/// promise. Only a genuine body throw can supply an evaluation error.
#[test]
fn dynamic_fixture_errors() {
    for (dependency, kind) in [
        (
            include_str!("embedder_cases/open_comment.raw.js"),
            "SyntaxError",
        ),
        (
            include_str!("embedder_cases/dynamic_fixture_errors.js"),
            "SyntaxError",
        ),
        (
            include_str!("embedder_cases/dynamic_fixture_errors_2.js"),
            "RangeError",
        ),
    ] {
        let subject = format!(
            include_str!("embedder_cases/dynamic_fixture_errors.js.in"),
            kind = kind
        );
        assert_eq!(
            request_parts(
                "async-script",
                &[
                    &subject, "root.js", "default", "./dep.js", dependency, "./ok.js", "",
                ]
            ),
            "ok\n"
        );
    }
}

/// An explicit denial cannot become a guest success or an ordinary
/// rejected promise. Unpaired surrogates cannot alias replacement characters.
#[test]
fn dynamic_fixture_denials() {
    for name in [
        "../dep.js",
        "dep.js",
        "./absent.js",
        "./root.js",
        "./file.json",
        "./data.txt",
        r"./\ud800.js",
    ] {
        let source = format!(
            include_str!("embedder_cases/dynamic_fixture_denials.js.in"),
            name = name
        );
        assert_eq!(
            request_parts(
                "async-script",
                &[
                    &source,
                    "root.js",
                    "default",
                    "./dep.js",
                    include_str!("embedder_cases/one.js"),
                    "./file.json",
                    include_str!("embedder_cases/one.js"),
                    "./data.txt",
                    include_str!("embedder_cases/one.js"),
                    "./\u{fffd}.js",
                    include_str!("embedder_cases/one.js"),
                ]
            ),
            "unsupported\n",
            "{name}"
        );
    }
    let mut invalid = frame(
        "async-script",
        &[
            include_str!("embedder_cases/dynamic_fixture_denials.js"),
            "root.js",
            "default",
            "./dep.js",
            "x",
        ],
    );
    *invalid.last_mut().unwrap() = 0xff;
    let output = send(&invalid);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"unsupported\n");
}

fn closed_directory(mode: &str, source: &str) -> String {
    request_parts(
        mode,
        &[
            source,
            "root.js",
            "default",
            "./dep.js",
            include_str!("embedder_cases/closed_directory.js"),
            "module-directory",
            "dep.js\0private.js\0root.js",
        ],
    )
}

/// An authorized lookup of an absent local script rejects asynchronously.
/// Resolving a granted fixture still requires the original module bytes.
#[test]
fn absent_dynamic_script() {
    let source = include_str!("embedder_cases/absent_dynamic_script.js");
    assert_eq!(closed_directory("async-script", source), "ok\n");
    let source = include_str!("embedder_cases/absent_dynamic_script_2.js");
    assert_eq!(closed_directory("module", source), "ok\n");
}

/// A directory listing grants no file, path alias, or static dependency.
/// Denial persists even if the script catches errors and signals completion.
#[test]
fn directory_preserves_denials() {
    for name in [
        "./private.js",
        "./root.js",
        "dep.js",
        "../other.js",
        "./sub/file.js",
        "././other.js",
        "./.js",
        "./%64ep.js",
        "./absent.json",
        "./absent.txt",
        r"./a\\b.js",
        r"./\u0000.js",
        r"./\ud800.js",
    ] {
        let source = format!(
            include_str!("embedder_cases/directory_preserves_denials.js.in"),
            name = name
        );
        assert_eq!(
            closed_directory("async-script", &source),
            "unsupported\n",
            "{name}"
        );
    }
    assert_eq!(
        closed_directory("module", include_str!("embedder_cases/missing.js")),
        "unsupported\n"
    );
}

/// Unhandled errors, wrong assertions, and missing or repeated completion
/// signals must remain visible after a registered lookup fails.
#[test]
fn absent_script_completion_checks() {
    for (mode, source, expected) in [
        (
            "script",
            include_str!("embedder_cases/dynamic_missing.js"),
            "unsupported\n",
        ),
        (
            "script",
            include_str!("embedder_cases/absent_script_completion_checks.js"),
            "unsupported\n",
        ),
        (
            "async-script",
            include_str!("embedder_cases/absent_script_completion_checks_2.js"),
            "failure\n",
        ),
        (
            "async-script",
            include_str!("embedder_cases/absent_script_completion_checks_3.js"),
            "unsupported\n",
        ),
        (
            "async-script",
            include_str!("embedder_cases/absent_script_completion_checks_4.js"),
            "failure\n",
        ),
    ] {
        assert_eq!(closed_directory(mode, source), expected, "{source}");
    }
}

/// A malformed or incomplete catalogue is a transport error even when
/// the submitted script has a parse error. Additional grants invalidate it.
#[test]
fn invalid_closed_directory() {
    let args = [
        include_str!("embedder_cases/invalid_declaration.raw.js"),
        "root.js",
        "default",
        "./dep.js",
        "",
        "module-directory",
    ];
    for names in [
        "",
        "dep.js",
        "root.js",
        "dep.js\0root.js\0",
        "dep.js\0dep.js\0root.js",
        "root.js\0dep.js",
        "../other.js\0dep.js\0root.js",
    ] {
        let mut parts = args.to_vec();
        parts.push(names);
        let out = send(&frame("script", &parts));
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    for extra in ["module-directory", "./other.js"] {
        let mut parts = args.to_vec();
        parts.extend(["dep.js\0root.js", extra, "dep.js\0root.js"]);
        let out = send(&frame("script", &parts));
        assert!(!out.status.success() && out.stdout.is_empty());
    }
}

/// Harness setup cannot queue a granted fixture request or satisfy
/// a negative evaluation with an error from a prelude.
#[test]
fn prelude_fixture_grant() {
    let parts = [
        include_str!("embedder_cases/throw_type_terminated.js"),
        "root.js",
        "default",
        "harness/prelude.js",
        include_str!("embedder_cases/dynamic_dep.js"),
        "./dep.js",
        include_str!("embedder_cases/throw_type_terminated.js"),
    ];
    for mode in ["script", "module"] {
        assert_eq!(request_parts(mode, &parts), "unsupported\n");
    }
}

/// All clock reads within one request share a deterministic timeline.
/// Success and inverted checks must replay in separate fresh requests.
#[test]
fn request_clock() {
    let probe = include_str!("embedder_cases/request_clock.js");
    let mut frames = Vec::new();
    for mode in ["async-module", "async-script"] {
        for fixture in [
            include_str!("embedder_cases/request_clock_2.js"),
            include_str!("embedder_cases/request_clock_3.js"),
        ] {
            frames.extend(frame(
                mode,
                &[probe, "m.js", "default", "./clock.js", fixture],
            ));
        }
    }
    let output = send(&frames);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"ok\nfailure\nok\nfailure\n");
    assert!(output.stderr.is_empty());
}

/// Reused helper code must execute in each fresh global environment.
/// A changed script under the same filename must never use the old code.
#[test]
fn helper_identity() {
    let subject = include_str!("embedder_cases/helper_identity.js");
    let mut requests = Vec::new();
    for helper in [
        include_str!("embedder_cases/helper_identity_2.js"),
        include_str!("embedder_cases/helper_identity_2.js"),
        include_str!("embedder_cases/throw_two.js"),
        include_str!("embedder_cases/helper_identity_2.js"),
    ] {
        requests.extend(frame(
            "script",
            &[subject, "a.js", "default", "harness/helper.js", helper],
        ));
    }
    let output = send(&requests);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"ok\nok\nunsupported\nok\n");
}

/// Module tests receive the original hidden constructor only on the host
/// object. Invocation and construction both produce guest type errors.
#[test]
fn hidden_constructor() {
    let module = |source| request_parts("module", &[source, "x.js", "default"]);
    assert_eq!(
        module(include_str!("embedder_cases/hidden_constructor.js")),
        "ok\n"
    );
    assert_eq!(
        module(include_str!("embedder_cases/hidden_constructor_2.js")),
        "throw TypeError\n"
    );
    assert_eq!(
        module(include_str!("embedder_cases/hidden_constructor_3.js")),
        "throw TypeError\n"
    );
}

/// A missing HTMLDDA property is also falsy. Require the actual callable
/// object, including strict identity, nullish handling and method dispatch.
#[test]
fn web_host_object() {
    let source = include_str!("embedder_cases/web_host_object.js");
    assert_eq!(
        request_parts("script", &[source, "x.js", "default"]),
        "ok\n"
    );
    assert_ne!(
        request_parts(
            "script",
            &[
                include_str!("embedder_cases/web_host_object_2.js"),
                "x.js",
                "default"
            ]
        ),
        "ok\n"
    );
}

/// Raw scripts see the real global object. A denied service is terminal
/// even inside a guest catch block.
#[test]
fn host_bindings() {
    assert_eq!(raw(include_str!("embedder_cases/host_bindings.js")), "ok\n");
    assert_eq!(
        raw(include_str!("embedder_cases/host_bindings_2.js")),
        "unsupported\n"
    );
}

/// Direct eval can observe the caller. A constructor uses the global
/// environment. Syntax errors in guest-generated code occur at runtime.
#[test]
fn generated_source() {
    assert_eq!(
        raw(include_str!("embedder_cases/generated_source.js")),
        "ok\n"
    );
    assert_eq!(
        raw(include_str!("embedder_cases/generated_source_2.js")),
        "throw SyntaxError\n"
    );
    assert_eq!(
        raw(include_str!("embedder_cases/generated_source_3.js")),
        "throw SyntaxError\n"
    );
    assert_eq!(
        raw(include_str!("embedder_cases/generated_source_4.raw.js")),
        "parse SyntaxError\n"
    );
    assert_eq!(
        raw(include_str!("embedder_cases/generated_source_5.js")),
        "unsupported\n"
    );
}

/// Host-requested script evaluation shares the global environment.
/// Declarations persist and a syntax error is thrown into the calling script.
#[test]
fn host_script() {
    assert_eq!(raw(include_str!("embedder_cases/host_script.js")), "ok\n");
    assert_eq!(
        raw(include_str!("embedder_cases/host_script_2.js")),
        "throw SyntaxError\n"
    );
    assert_eq!(
        raw(include_str!("embedder_cases/host_script_3.js")),
        "throw TypeError\n"
    );
    assert_eq!(raw(include_str!("embedder_cases/host_script_4.js")), "ok\n");
    assert_eq!(
        raw(include_str!("embedder_cases/host_script_5.js")),
        "unsupported\n"
    );
}

/// Secondary globals repeat the explicit host API without inheriting
/// any prelude or state from the realm that created them.
#[test]
fn secondary_realms() {
    let code = include_str!("embedder_cases/secondary_realms.js");
    for mode in ["script", "module"] {
        assert_eq!(
            request_parts(
                mode,
                &[
                    code,
                    "r.js",
                    "default",
                    "harness/helper.js",
                    include_str!("embedder_cases/secondary_realms_2.js")
                ]
            ),
            "ok\n"
        );
    }
}

/// Secondary realms cannot grant agents or leak host bindings into a
/// subsequent plain script. A denied call survives guest catch blocks.
#[test]
fn secondary_authority() {
    let mut bytes = frame(
        "script",
        &[
            include_str!("embedder_cases/secondary_authority.js"),
            "r.js",
            "default",
        ],
    );
    bytes.extend(frame(
        "script",
        &[include_str!("embedder_cases/secondary_authority_2.js")],
    ));
    let result = send(&bytes);
    assert!(result.status.success());
    assert_eq!(result.stdout, b"unsupported\nok\n");
}

/// Print signals from a secondary realm are visible only to this
/// test. Duplicating a signal across realms is still an error.
#[test]
fn print_across_realms() {
    let done = include_str!("embedder_cases/print_across_realms.js");
    let duplicate = format!(
        include_str!("embedder_cases/print_across_realms.js.in"),
        done = done
    );
    let mut bytes = Vec::new();
    for code in [done, &duplicate, ""] {
        bytes.extend(frame("async-script", &[code, "r.js", "default"]));
    }
    let result = send(&bytes);
    assert!(result.status.success());
    assert_eq!(result.stdout, b"ok\nfailure\nfailure\n");
}

/// Detachment affects all aliases. An explicit undefined key, a shared
/// buffer and an invalid receiver cause genuine guest type errors.
#[test]
fn host_detachment() {
    assert_eq!(
        raw(include_str!("embedder_cases/host_detachment.js")),
        "ok\n"
    );
    for expr in [
        include_str!("embedder_cases/empty_object.js"),
        include_str!("embedder_cases/host_detachment_2.raw.js"),
        include_str!("embedder_cases/host_detachment_3.raw.js"),
    ] {
        assert_eq!(
            raw(&format!(
                include_str!("embedder_cases/host_detachment.js.in"),
                expr = expr
            )),
            "throw TypeError\n"
        );
    }
}

/// Completion must be observed once, during the current subject or a
/// drained reaction. Neither another request nor a prelude may supply it.
#[test]
fn async_signal() {
    let done = include_str!("embedder_cases/async_signal.js");
    let fail = include_str!("embedder_cases/async_signal_2.js");
    let mode = "async-script";
    let mut requests = Vec::new();
    for source in [
        &format!(
            include_str!("embedder_cases/async_signal.js.in"),
            done = done
        ),
        include_str!("embedder_cases/one.js"),
        &format!("{done}{fail}"),
        &format!("{fail}{done}"),
        &format!("{done}{done}"),
        include_str!("embedder_cases/async_signal_3.js"),
    ] {
        requests.extend(frame(mode, &[source, "a.js", "default"]));
    }
    requests.extend(frame(
        mode,
        &[
            include_str!("embedder_cases/one.js"),
            "a.js",
            "default",
            "harness/bad.js",
            done,
        ],
    ));
    let output = send(&requests);
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"ok\nfailure\nfailure\nfailure\nfailure\nfailure\nfailure\n"
    );
}

/// A guest exception cannot overwrite a failed async assertion. An
/// unavailable agent cannot report any phase of a negative test.
#[test]
fn contradictory_observations() {
    let failed = include_str!("embedder_cases/contradictory_observations.js");
    for mode in ["async-script", "async-module"] {
        assert_eq!(
            request_parts(mode, &[failed, "a.js", "default"]),
            "failure\n"
        );
        let denied = include_str!("embedder_cases/contradictory_observations_2.js");
        assert_eq!(
            request_parts(mode, &[denied, "a.js", "default"]),
            "unsupported\n"
        );
    }
    for mode in ["script", "module"] {
        assert_eq!(
            request_parts(
                mode,
                &[
                    include_str!("embedder_cases/open_comment.raw.js"),
                    "a.js",
                    "true"
                ]
            ),
            if mode == "module" {
                "unsupported\n"
            } else {
                "parse SyntaxError\n"
            }
        );
        assert_eq!(
            request_parts(
                mode,
                &[
                    include_str!("embedder_cases/open_comment.raw.js"),
                    "a.js",
                    "false"
                ]
            ),
            "parse SyntaxError\n"
        );
    }
}

/// Detached async assertions may fail on either side of a completion
/// signal. Require an actual handler, including across secondary globals.
#[test]
fn detached_subject_rejections() {
    let mut bytes = Vec::new();
    let mut replies = String::new();
    let mut diagnostics = String::new();
    let mut ordinal = 2;
    for mode in ["script", "async-script", "module", "async-module"] {
        let done = if mode.starts_with("async-") {
            include_str!("embedder_cases/async_signal.js")
        } else {
            ""
        };
        for (body, handled) in [
            (
                include_str!("embedder_cases/detached_subject_rejections.js"),
                false,
            ),
            (
                include_str!("embedder_cases/detached_subject_rejections_2.js"),
                false,
            ),
            (
                include_str!("embedder_cases/detached_subject_rejections_3.js"),
                false,
            ),
            (
                include_str!("embedder_cases/detached_subject_rejections_4.js"),
                false,
            ),
            (
                include_str!("embedder_cases/detached_subject_rejections_5.js"),
                true,
            ),
            (
                include_str!("embedder_cases/detached_subject_rejections_6.js"),
                true,
            ),
            (
                include_str!("embedder_cases/detached_subject_rejections_7.js"),
                true,
            ),
        ] {
            let source = format!("{body} {done}");
            bytes.extend(frame(mode, &[&source, "a.js", "default"]));
            if handled {
                replies.push_str("ok\n");
            } else {
                replies.push_str("unsupported\n");
                diagnostics.push_str(&format!(
                    "request {ordinal}: unhandled promise rejection after ok\n"
                ));
            }
            ordinal += 3;
        }
    }
    let output = send_lane(&bytes, &["2", "3"]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), replies);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), diagnostics);
}

/// A matching guest exception cannot hide a later failed job or an
/// explicit failure. A queued handler still preserves the original throw.
#[test]
fn rejection_beside_guest_error() {
    for mode in ["async-script", "async-module"] {
        let mut bytes = Vec::new();
        for code in [
            include_str!("embedder_cases/rejection_beside_guest_error.js"),
            include_str!("embedder_cases/rejection_beside_guest_error_2.js"),
            include_str!("embedder_cases/rejection_beside_guest_error_3.js"),
        ] {
            bytes.extend(frame(mode, &[code, "root.js", "default"]));
        }
        let output = send(&bytes);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"unsupported\nthrow TypeError\nfailure\n");
        assert_eq!(output.stderr, b"request 1: unhandled promise rejection after throw TypeError\nrequest 3: failed async completion after throw TypeError\n");
    }
}

/// A prelude rejection cannot earn resolution or harness-error credit.
/// Early parsing still takes place before the prelude executes.
#[test]
fn helper_rejection_and_error_phases() {
    let mut bytes = Vec::new();
    for code in [
        include_str!("embedder_cases/open_comment.raw.js"),
        include_str!("embedder_cases/module_phases.js"),
        include_str!("embedder_cases/helper_rejection_and_error_phases.js"),
    ] {
        bytes.extend(frame(
            "module",
            &[
                code,
                "root.js",
                "default",
                "./dep.js",
                include_str!("embedder_cases/open_comment.raw.js"),
                "harness/helper.js",
                include_str!("embedder_cases/helper_rejection_and_error_phases_2.raw.js"),
            ],
        ));
    }
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"parse SyntaxError\nunsupported\nunsupported\n"
    );
    assert_eq!(output.stderr, b"request 2: unhandled promise rejection after resolution SyntaxError\nrequest 3: unhandled promise rejection after throw Test262Error\n");
}

/// Parallel diagnostics must name the same global request as serial
/// diagnostics. A missing completion remains a failure on every worker.
#[test]
fn global_request_ordinals() {
    let requests = frame(
        "async-script",
        &[include_str!("embedder_cases/one.js"), "a.js", "default"],
    )
    .repeat(2);
    let output = send_lane(&requests, &["3", "4"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"failure\nfailure\n");
    assert_eq!(
        output.stderr,
        b"request 3: missing async completion\nrequest 7: missing async completion\n"
    );
    for invalid in [["0", "1"], ["2", "1"], ["1", "0"], ["-1", "4"]] {
        assert!(!send_lane(&[], &invalid).status.success());
    }
    assert!(!send_lane(&[], &["2"]).status.success());
    let resumed = send_lane(&requests, &["3", "4", "2"]);
    assert!(resumed.status.success());
    assert_eq!(resumed.stdout, output.stdout);
    assert_eq!(
        resumed.stderr,
        b"request 11: missing async completion\nrequest 15: missing async completion\n"
    );
    for invalid in [
        ["2", "1", "0"],
        ["1", "1", "-1"],
        ["1", "2", "9223372036854775808"],
        ["1", "1", "18446744073709551615"],
    ] {
        assert!(!send_lane(&[], &invalid).status.success());
    }
    assert!(!send_lane(&[], &["1", "1", "1", "1"]).status.success());
}

/// The supervisor receives one checked global ordinal per request, including
/// language errors. Guest output cannot impersonate a protocol response.
#[test]
fn supervised_receipts() {
    let limits = WorkerLimits::new().unwrap();
    let mut child = limits
        .command(embedder().get_program())
        .args(["--conformance-worker", "3", "4", "2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut requests = frame(
        "script",
        &[
            include_str!("embedder_cases/supervised_receipts.js"),
            "a.js",
            "default",
        ],
    );
    requests.extend(frame("script", &[include_str!("embedder_cases/add.js")]));
    child.stdin.take().unwrap().write_all(&requests).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert!(result.stderr.is_empty());
    let mut expected = 11u64.to_le_bytes().to_vec();
    expected.extend(b"throw TypeError\n");
    expected.extend(15u64.to_le_bytes());
    expected.extend(b"ok\n");
    assert_eq!(result.stdout, expected);
}

/// Refusal by the OS under the permissive guest policy must remain a host
/// resource failure even if the script tries to catch it and throw `TypeError`.
#[test]
fn supervised_storage_refusal() {
    let limits = WorkerLimits::new().unwrap();
    assert!(limits.bytes() <= 256 * 1024 * 1024);
    let length = limits.bytes().checked_add(1).unwrap();
    let source = format!(
        include_str!("embedder_cases/supervised_storage_refusal.js.in"),
        length = length
    );
    let mut child = limits
        .command(embedder().get_program())
        .arg("--conformance-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = frame("script", &[&source, "a.js", "default"]);
    child.stdin.take().unwrap().write_all(&request).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stderr, b"request 1: host failure\n");
    let mut expected = 1u64.to_le_bytes().to_vec();
    expected.extend(b"host-resource\n");
    assert_eq!(result.stdout, expected);
}

/// Ordinary script success, an unverified pass signal and inconsistent
/// completion state must never become an A+ success.
#[test]
fn promise_completion() {
    for source in [
        include_str!("embedder_cases/one.js"),
        include_str!("embedder_cases/promise_completion.js"),
        include_str!("embedder_cases/promise_completion_2.js"),
        include_str!("embedder_cases/promise_completion_3.js"),
    ] {
        assert_ne!(request("promises", source), "ok promises\n");
    }
}

/// Reactions must run before the first timer, between timers and after
/// the final hook. A late failure invalidates a tentative pass.
#[test]
fn reaction_order() {
    let source = include_str!("embedder_cases/reaction_order.js");
    assert_eq!(request("promises", source), "ok promises\n");
    let late = include_str!("embedder_cases/reaction_order_2.js");
    assert_eq!(request("promises", late), "failure\n");
}

/// Precedence, operators, literal values and child order are observable.
/// Optional grouping, comments, semicolons and equivalent spelling are not.
#[test]
fn parse_comparison() {
    let parse = |code| {
        let reply = request("parse-script", code);
        assert!(reply.starts_with("ok "), "{code}: {reply}");
        reply
    };
    let baseline = parse(include_str!("embedder_cases/sum_product.raw.js"));
    assert_eq!(
        baseline,
        parse(include_str!("embedder_cases/grouped_product.raw.js"))
    );
    assert_eq!(
        parse(include_str!("embedder_cases/quoted_a.raw.js")),
        parse(include_str!("embedder_cases/escaped_a.raw.js"))
    );
    for code in [
        include_str!("embedder_cases/grouped_sum.raw.js"),
        include_str!("embedder_cases/sum_quotient.raw.js"),
        include_str!("embedder_cases/other_operand.raw.js"),
        include_str!("embedder_cases/swapped_operands.raw.js"),
    ] {
        assert_ne!(baseline, parse(code));
    }
    assert_ne!(
        parse(include_str!("embedder_cases/grouped_difference.raw.js")),
        parse(include_str!("embedder_cases/difference.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/high_surrogate.raw.js")),
        parse(include_str!("embedder_cases/other_high_surrogate.raw.js"))
    );
    assert_eq!(
        parse(include_str!("embedder_cases/sequence.raw.js")),
        parse(include_str!("embedder_cases/left_sequence.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/sequence.raw.js")),
        parse(include_str!("embedder_cases/right_sequence.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/sequence_argument.raw.js")),
        parse(include_str!("embedder_cases/two_arguments.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/x.raw.js")),
        parse(include_str!("embedder_cases/y.raw.js"))
    );
    assert_eq!(
        parse(include_str!("embedder_cases/literal_key.raw.js")),
        parse(include_str!("embedder_cases/quoted_key.raw.js"))
    );
    assert_eq!(
        parse(include_str!("embedder_cases/numeric_key.raw.js")),
        parse(include_str!("embedder_cases/quoted_integer_key.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/numeric_key.raw.js")),
        parse(include_str!("embedder_cases/quoted_decimal_key.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/literal_key.raw.js")),
        parse(include_str!("embedder_cases/other_key.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/literal_key.raw.js")),
        parse(include_str!("embedder_cases/computed_key.raw.js"))
    );
    let field = parse(include_str!("embedder_cases/literal_field.raw.js"));
    assert_eq!(
        field,
        parse(include_str!("embedder_cases/quoted_field.raw.js"))
    );
    assert_eq!(
        parse(include_str!("embedder_cases/numeric_field.raw.js")),
        parse(include_str!("embedder_cases/quoted_integer_field.raw.js"))
    );
    assert_ne!(
        field,
        parse(include_str!("embedder_cases/computed_field.raw.js"))
    );
    assert_ne!(
        field,
        parse(include_str!("embedder_cases/static_field.raw.js"))
    );
    assert_ne!(
        field,
        parse(include_str!("embedder_cases/string_initializer.raw.js"))
    );
    let setter = parse(include_str!("embedder_cases/proto_setter.raw.js"));
    assert_eq!(
        setter,
        parse(include_str!("embedder_cases/quoted_proto.raw.js"))
    );
    assert_ne!(
        setter,
        parse(include_str!("embedder_cases/computed_proto.raw.js"))
    );
    assert_ne!(
        setter,
        parse(include_str!("embedder_cases/shorthand_proto.raw.js"))
    );
    assert_ne!(
        setter,
        parse(include_str!("embedder_cases/proto_accessor.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/member.raw.js")),
        parse(include_str!("embedder_cases/indexed_member.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/optional_chain.raw.js")),
        parse(include_str!("embedder_cases/grouped_optional.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/construct.raw.js")),
        parse(include_str!("embedder_cases/call.raw.js"))
    );
    assert_ne!(
        parse(include_str!("embedder_cases/strict.raw.js")),
        parse(include_str!("embedder_cases/grouped_directive.raw.js"))
    );
    assert_eq!(
        request(
            "parse-script",
            include_str!("embedder_cases/open_comment.raw.js")
        ),
        "parse SyntaxError\n"
    );
}

/// Embedded newlines and invalid UTF-8 must not move a request boundary.
#[test]
fn consecutive_requests() {
    let output = send(b"\x09\0\0\0json 2\n\n\xff\x09\0\0\0greeting\n");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"throw SyntaxError\nhello world\n");
}

/// Only an actual JSON rejection produces a runtime syntax error.
/// The bytes are data, never JavaScript source.
#[test]
fn json() {
    assert_eq!(request("json", r#"{"x":[1,"\uD800"]}"#), "ok\n");
    for input in ["", "[1,]", "0; throw 1"] {
        assert_eq!(request("json", input), "throw SyntaxError\n");
    }
}

/// A partial header, missing payload or oversized frame is a transport error.
#[test]
fn broken_requests() {
    for frame in [b"\0".as_slice(), b"\x01\0\0\0", b"\xff\xff\xff\xff"] {
        let output = send(frame);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

/// Invalid part lengths or arities cannot yield guest-language verdicts.
#[test]
fn invalid_parts() {
    for payload in [
        "json 1\n",
        "json 0\nX",
        "json +1\nX",
        "json 18446744073709551616\n",
        "json 0",
        "greeting 0\n",
        "script 0 0 0 0\n",
        "unknown\n",
    ] {
        let mut frame = u32::try_from(payload.len()).unwrap().to_le_bytes().to_vec();
        frame.extend_from_slice(payload.as_bytes());
        let output = send(&frame);
        assert!(!output.status.success(), "{payload}");
        assert!(output.stdout.is_empty(), "{payload}");
    }
}

/// An async module must settle successfully, even if the guest has
/// already signaled success. Async tests also need a completion signal.
#[test]
fn module_completion() {
    let completed = include_str!("embedder_cases/async_signal.js");
    for mode in ["module", "async-module"] {
        let evaluate = |source| request_parts(mode, &[source, "m.js", "default"]);
        let subject = format!(
            include_str!("embedder_cases/module_completion.js.in"),
            completed = completed
        );
        assert_eq!(evaluate(&subject), "ok\n");
        let pending = format!(
            include_str!("embedder_cases/module_completion_2.js.in"),
            completed = completed
        );
        let output = send(&frame(mode, &[&pending, "m.js", "default"]));
        assert!(output.status.success());
        assert_eq!(output.stdout, b"failure\n");
        assert!(String::from_utf8_lossy(&output.stderr).contains("missing module completion"));
        let rejected = format!(
            include_str!("embedder_cases/module_completion_3.js.in"),
            completed = completed
        );
        assert_eq!(evaluate(&rejected), "throw RangeError\n");
    }
    let source = [
        include_str!("embedder_cases/module_completion.js"),
        "m.js",
        "default",
    ];
    assert_eq!(request_parts("module", &source), "ok\n");
    assert_eq!(request_parts("async-module", &source), "failure\n");
    let failed = include_str!("embedder_cases/module_completion_2.js");
    assert_eq!(
        request_parts("async-module", &[failed, "m.js", "default"]),
        "failure\n"
    );
    assert_eq!(
        raw(include_str!(
            "embedder_cases/detached_subject_rejections_7.js"
        )),
        "ok\n"
    );
}

/// The root's ready jobs advance in FIFO order after linking, and a
/// rejection after resumption keeps its runtime phase and original value.
#[test]
fn module_job_order() {
    let source = include_str!("embedder_cases/module_job_order.js");
    let parts = [
        source,
        "root.js",
        "default",
        "./dep.js",
        include_str!("embedder_cases/module_job_order_2.js"),
    ];
    assert_eq!(request_parts("async-module", &parts), "ok\n");
    let thrown = include_str!("embedder_cases/module_job_order_3.js");
    assert_eq!(
        request_parts(
            "module",
            &[
                thrown,
                "root.js",
                "default",
                "harness/e.js",
                include_str!("embedder_cases/module_job_order_4.js")
            ]
        ),
        "throw Test262Error\n"
    );
}

/// Only the exact evaluation promise supplies a module's runtime error.
/// A second rejection of the same object is still a detached failure.
#[test]
fn rejected_evaluation_identity() {
    for mode in ["module", "async-module"] {
        let mut bytes = Vec::new();
        for body in [
            include_str!("embedder_cases/rejected_evaluation_identity.js"),
            include_str!("embedder_cases/rejected_evaluation_identity_2.js"),
            include_str!("embedder_cases/rejected_evaluation_identity_3.js"),
            include_str!("embedder_cases/rejected_evaluation_identity_4.js"),
            include_str!("embedder_cases/rejected_evaluation_identity_5.js"),
        ] {
            let subject = format!(
                include_str!("embedder_cases/rejected_evaluation_identity.js.in"),
                body = body
            );
            bytes.extend(frame(mode, &[&subject, "root.js", "default"]));
        }
        let output = send(&bytes);
        assert!(output.status.success());
        assert_eq!(
            output.stdout,
            b"throw RangeError\nunsupported\nunsupported\nthrow RangeError\nunsupported\n"
        );
        assert_eq!(output.stderr, b"request 2: unhandled promise rejection after throw RangeError\nrequest 3: unhandled promise rejection after throw RangeError\nrequest 5: unhandled promise rejection after ok\n");
    }
}

/// Jobs can change the prototype of the object already thrown. Capture
/// its original synchronous classification before advancing the queue.
#[test]
fn immediate_throw_precedes_job_mutation() {
    for mode in ["script", "module"] {
        let subject = include_str!("embedder_cases/immediate_throw_precedes_job_mutation.js");
        assert_eq!(
            request_parts(mode, &[subject, "root.js", "default"]),
            "throw TypeError\n"
        );
    }
}

/// A granted import cannot hide a failed assertion in its dependency.
/// Draining the same queue lets a later handler settle before observation.
#[test]
fn dynamic_fixture_rejection() {
    for mode in ["script", "module"] {
        let mut bytes = Vec::new();
        for dependency in [
            include_str!("embedder_cases/dynamic_fixture_rejection.js"),
            include_str!("embedder_cases/dynamic_fixture_rejection_2.js"),
        ] {
            bytes.extend(frame(
                mode,
                &[
                    include_str!("embedder_cases/dynamic_dep.js"),
                    "root.js",
                    "default",
                    "./dep.js",
                    dependency,
                ],
            ));
        }
        let output = send(&bytes);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"unsupported\nok\n");
        assert_eq!(
            output.stderr,
            b"request 1: unhandled promise rejection after ok\n"
        );
    }
}

/// A request can run concurrent services only with a host grant. Worker
/// exceptions never satisfy a parent negative, even after leaving.
#[test]
fn agent_grant_is_local() {
    let source = include_str!("embedder_cases/agent_grant_is_local.js");
    let grant = |code: &str| {
        request_parts(
            "script",
            &[code, "a.js", "default", "harness/atomicsHelper.js", ""],
        )
    };
    assert_eq!(grant(source), "ok\n");
    assert_eq!(raw(source), "unsupported\n");
    assert_eq!(
        grant(include_str!("embedder_cases/agent_grant_is_local_2.js")),
        "failure\n",
    );
    for (reaction, expected) in [("", "failure\n"), (".catch(() => {})", "throw TypeError\n")] {
        let source = format!(
            include_str!("embedder_cases/agent_grant_is_local.js.in"),
            reaction = reaction
        );
        assert_eq!(grant(&source), expected);
    }
}

/// Synchronous suspension is independent of the grant to spawn workers.
#[test]
fn blocking_permission() {
    let wait = include_str!("embedder_cases/blocking_permission.js");
    assert_eq!(request_parts("script", &[wait, "x.js", "true"]), "ok\n");
    assert_eq!(
        request_parts("script", &[wait, "x.js", "false"]),
        "throw TypeError\n"
    );
    assert_eq!(
        request_parts(
            "script",
            &[wait, "x.js", "false", "harness/atomicsHelper.js", ""]
        ),
        "throw TypeError\n"
    );
    assert_eq!(
        request_parts(
            "script",
            &[
                include_str!("embedder_cases/blocking_permission_2.js"),
                "x.js",
                "true"
            ]
        ),
        "unsupported\n"
    );
}

/// A granted parent must service timers before checking an abrupt completion.
/// A detached failure and a late handler have opposite effects on credit.
#[test]
fn agent_parent_finishes_jobs() {
    let mut bytes = Vec::new();
    for code in [
        include_str!("embedder_cases/agent_parent_finishes_jobs.js"),
        include_str!("embedder_cases/agent_parent_finishes_jobs_2.js"),
        include_str!("embedder_cases/agent_parent_finishes_jobs_3.js"),
    ] {
        let source = format!(
            include_str!("embedder_cases/agent_parent_finishes_jobs.js.in"),
            code = code
        );
        bytes.extend(frame(
            "script",
            &[&source, "a.js", "default", "harness/atomicsHelper.js", ""],
        ));
    }
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"unsupported\nthrow TypeError\nunsupported\n"
    );
    assert_eq!(
        output.stderr,
        b"request 1: unhandled promise rejection after throw TypeError\nrequest 3: unhandled promise rejection after ok\n"
    );
}

/// Fixture jobs require the live registry. A suspended agent needs a
/// different executor. A conflicting grant cannot supply a negative error.
#[test]
fn fixtures_decline_suspended_agents() {
    let mut bytes = Vec::new();
    let mut expected = String::new();
    for mode in ["script", "async-script", "module", "async-module"] {
        for source in [
            include_str!("embedder_cases/open_comment.raw.js"),
            include_str!("embedder_cases/throw_range.js"),
        ] {
            let mut fields = vec![
                source,
                "root.js",
                "true",
                "./dep.js",
                include_str!("embedder_cases/default_export.js"),
            ];
            bytes.extend(frame(mode, &fields));
            fields[2] = "false";
            fields.extend(["harness/atomicsHelper.js", ""]);
            bytes.extend(frame(mode, &fields));
            expected.push_str("unsupported\nunsupported\n");
        }
    }
    bytes.extend(frame(
        "module",
        &[
            include_str!("embedder_cases/fixtures_decline_suspended_agents.js"),
            "root.js",
            "false",
            "./dep.js",
            include_str!("embedder_cases/default_export.js"),
        ],
    ));
    expected.push_str("ok\n");
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty());
}

/// A missing broadcast surfaces at join. Report the actual parent outcome
/// while refusing credit, without exposing the thrown message or a stale grant.
#[test]
fn join_failure_retains_parent_completion() {
    let mut bytes = Vec::new();
    for end in [
        "",
        include_str!("embedder_cases/join_failure_retains_parent_completion.js"),
    ] {
        let source = format!(
            include_str!("embedder_cases/join_failure_retains_parent_completion.js.in"),
            end = end
        );
        bytes.extend(frame(
            "script",
            &[
                &source,
                "root.js",
                "default",
                "harness/atomicsHelper.js",
                "",
            ],
        ));
    }
    bytes.extend(frame(
        "script",
        &[
            include_str!("embedder_cases/throw_type_terminated.js"),
            "root.js",
            "default",
        ],
    ));
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"failure\nfailure\nthrow TypeError\n");
    assert_eq!(
        output.stderr,
        b"request 1: agent never received broadcast after ok\n\
          request 2: agent never received broadcast after throw RangeError\n"
    );
}

/// The selected type separates two imports of the same bytes. Collect
/// enumerable entries once and reject unknown keys before loading.
#[test]
fn dynamic_module_types() {
    let source = include_str!("embedder_cases/dynamic_module_types.js");
    assert_eq!(
        request_parts(
            "async-script",
            &[source, "root.js", "default", "./a.json", "17"]
        ),
        "ok\n"
    );
}
