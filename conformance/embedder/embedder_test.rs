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

/// The standalone host prints its greeting and exits successfully.
#[test]
fn hello_world() {
    let output = embedder().output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"hello world\n");
    assert!(output.stderr.is_empty());
}

/// Embedded newlines and invalid UTF-8 must not move a request boundary.
#[test]
fn consecutive_requests() {
    let output = send(b"\x09\0\0\0json 2\n\n\xff\x09\0\0\0greeting\n");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"unsupported\nhello world\n");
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
