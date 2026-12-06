#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn embedder() -> Command {
    Command::new(
        env::current_dir()
            .unwrap()
            .join(env::var_os("EMBEDDER").unwrap()),
    )
}

fn send(bytes: &[u8]) -> Output {
    let mut child = embedder()
        .arg("--conformance")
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
    assert_eq!(request("script", "1 +\n2 * 3"), "ok\n");
    assert_eq!(request("script", "/*"), "parse SyntaxError\n");
    assert_ne!(request("script", "throw 1;"), "ok\n");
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
    assert_eq!(context("script", "1;", "2;"), "ok\n");
    assert_eq!(context("script", "/*", "2;"), "parse SyntaxError\n");
    assert_eq!(context("module", "/*", "2;"), "parse SyntaxError\n");
    assert_eq!(context("script", "1;", "/*"), "unsupported\n");
    assert_eq!(context("script", "1;", "throw 2;"), "unsupported\n");
    assert_ne!(context("script", "throw 1;", "2;"), "ok\n");
    assert_ne!(context("async-script", "1;", "2;"), "ok\n");
}

/// Reused helper code must execute in each fresh global environment.
/// A changed script under the same filename must never use the old code.
#[test]
fn helper_identity() {
    let subject = "if (x !== 1) throw 1; x = 9;";
    let mut requests = Vec::new();
    for helper in ["let x = 1;", "let x = 1;", "throw 2;", "let x = 1;"] {
        requests.extend(frame(
            "script",
            &[subject, "a.js", "default", "harness/helper.js", helper],
        ));
    }
    let output = send(&requests);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"ok\nok\nunsupported\nok\n");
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
    let baseline = parse("1 + 2 * 3");
    assert_eq!(baseline, parse("(1) + /*...*/ ((2.0) * 3);"));
    assert_eq!(parse("'a'"), parse(r#""\x61""#));
    for code in ["(1 + 2) * 3", "1 + 2 / 3", "1 + 2 * 4", "1 + 3 * 2"] {
        assert_ne!(baseline, parse(code));
    }
    assert_ne!(parse("1 - (2 - 3)"), parse("1 - 2 - 3"));
    assert_ne!(parse(r"'\uD800'"), parse(r"'\uD801'"));
    assert_eq!(parse("x,y,z"), parse("(x,y),z"));
    assert_ne!(parse("x,y,z"), parse("x,(y,z)"));
    assert_ne!(parse("f((x,y,z))"), parse("f((x,y),z)"));
    assert_ne!(parse("x"), parse("y"));
    assert_eq!(parse("({x: 3})"), parse("({'x': 3})"));
    assert_eq!(parse("({1.0: 3})"), parse("({'1': 3})"));
    assert_ne!(parse("({1.0: 3})"), parse("({'1.0': 3})"));
    assert_ne!(parse("({x: 3})"), parse("({y: 3})"));
    assert_ne!(parse("({x: 3})"), parse("({[x]: 3})"));
    let setter = parse("({__proto__: null})");
    assert_eq!(setter, parse("({'__proto__': null})"));
    assert_ne!(setter, parse("({['__proto__']: null})"));
    assert_ne!(setter, parse("({__proto__})"));
    assert_ne!(setter, parse("({set __proto__(p) {}})"));
    assert_ne!(parse("x.y"), parse("x[y]"));
    assert_ne!(parse("x?.y.z"), parse("(x?.y).z"));
    assert_ne!(parse("new f()"), parse("f()"));
    assert_ne!(parse("'use strict'"), parse("('use strict')"));
    assert_eq!(request("parse-script", "/*"), "parse SyntaxError\n");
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
