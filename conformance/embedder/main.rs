#![forbid(unsafe_code)]

use std::env;
use std::io::{self, BufRead, Read, Write};

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    match args.next() {
        None => println!("hello world"),
        Some(arg) if arg == "--conformance" && args.next().is_none() => run_cases()?,
        Some(_) => return Err(io::Error::other("usage: embedder [--conformance]")),
    }
    Ok(())
}

/// Each request is a little-endian u32 byte count followed by an opaque payload.
fn run_cases() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut payload = Vec::new();
    while !input.fill_buf()?.is_empty() {
        let mut header = [0; 4];
        input.read_exact(&mut header)?;
        let size = usize::try_from(u32::from_le_bytes(header)).map_err(io::Error::other)?;
        if size > 64 * 1024 * 1024 {
            return Err(io::Error::other("oversized request"));
        }
        payload.clear();
        payload.try_reserve(size).map_err(io::Error::other)?;
        payload.resize(size, 0);
        input.read_exact(&mut payload)?;
        writeln!(output, "{}", request(&payload)?)?;
        output.flush()?;
    }
    Ok(())
}

/// The harness sends a mode followed by decimal byte counts, LF and the
/// concatenated parts. Source bytes can contain LF or invalid UTF-8.
fn request(payload: &[u8]) -> io::Result<&'static str> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid request");
    let mut lines = payload.splitn(2, |byte| *byte == b'\n');
    let header = lines.next().ok_or_else(invalid)?;
    let mut remaining = lines.next().ok_or_else(invalid)?;
    let mut fields = str::from_utf8(header).map_err(|_| invalid())?.split(' ');
    let mode = fields.next().ok_or_else(invalid)?;
    let mut parts = Vec::new();
    for field in fields {
        if !field.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        let size = field.parse().map_err(|_| invalid())?;
        let (part, tail) = remaining.split_at_checked(size).ok_or_else(invalid)?;
        parts.try_reserve(1).map_err(io::Error::other)?;
        parts.push(part);
        remaining = tail;
    }
    if !remaining.is_empty() {
        return Err(invalid());
    }
    match (mode, parts.as_slice()) {
        // Transport control used by the harness self-test.
        ("greeting", []) => Ok("hello world"),
        // TODO(anp) Route each mode through the public interpreter.
        ("json" | "parse-script" | "parse-module" | "promises" | "script", [_]) => {
            Ok("unsupported")
        }
        ("script" | "module" | "async-script" | "async-module", [_, _, _, files @ ..])
            if files.len().is_multiple_of(2) =>
        {
            Ok("unsupported")
        }
        _ => Err(invalid()),
    }
}
