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

/// The embedding binary prints the library's greeting and exits successfully.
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
    let output = send(b"\x02\0\0\0\n\xff\0\0\0\0");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"hello world\nhello world\n");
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
