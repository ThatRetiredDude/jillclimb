#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::env;
use std::io::{self, BufRead, Read, Write};

use host::{Local, run};
use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, Policy, Realm, Value, compile,
};

/// Decode the harness's decimal part lengths without allocating a
/// descriptor for every part of an untrusted frame.
struct Parts<'a> {
    sizes: std::str::Split<'a, char>,
    body: &'a [u8],
}

impl<'a> Parts<'a> {
    fn next(&mut self) -> io::Result<Option<&'a [u8]>> {
        let Some(field) = self.sizes.next() else {
            if self.body.is_empty() {
                return Ok(None);
            }
            return Err(invalid());
        };
        if !field.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let size = field.parse().map_err(|_| invalid())?;
        let (part, tail) = self.body.split_at_checked(size).ok_or_else(invalid)?;
        self.body = tail;
        Ok(Some(part))
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid request")
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    match args.next() {
        None => {
            let policy = Policy::default();
            let program = run(compile(
                &Local,
                "1 + 2 * 3;",
                CompileOptions::default(),
                &policy,
            ))
            .map_err(io::Error::other)?;
            let realm = Realm::new(&Local, &policy);
            let Value::Number(number) = run(realm.execute(&program)).map_err(io::Error::other)?
            else {
                return Err(io::Error::other("expected a number"));
            };
            println!("{number}");
        }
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
    let mut lines = payload.splitn(2, |byte| *byte == b'\n');
    let header = lines.next().ok_or_else(invalid)?;
    let body = lines.next().ok_or_else(invalid)?;
    let mut sizes = str::from_utf8(header).map_err(|_| invalid())?.split(' ');
    let mode = sizes.next().ok_or_else(invalid)?;
    let mut parts = Parts { sizes, body };
    match (mode, parts.next()?, parts.next()?) {
        // Transport control used by the harness self-test.
        ("greeting", None, None) => Ok("hello world"),
        ("script", Some(code), None) => {
            let source = str::from_utf8(code).map_err(|_| invalid())?;
            Ok(script(source))
        }
        // TODO(anp) Connect these modes to their adapters.
        ("json" | "parse-script" | "parse-module" | "promises", Some(_), None) => Ok("unsupported"),
        ("script" | "module" | "async-script" | "async-module", Some(_), Some(_)) => {
            let can_block = parts.next()?.ok_or_else(invalid)?;
            if !matches!(can_block, b"default" | b"true" | b"false") {
                return Err(invalid());
            }
            while parts.next()?.is_some() {
                parts.next()?.ok_or_else(invalid)?;
            }
            Ok("unsupported")
        }
        _ => Err(invalid()),
    }
}

fn script(source: &str) -> &'static str {
    let policy = Policy::default();
    let program = match run(compile(&Local, source, CompileOptions::default(), &policy)) {
        Ok(program) => program,
        Err(CompileError::Syntax { .. }) => return "parse SyntaxError",
        Err(CompileError::Fault(error)) => return fault(error),
    };
    let realm = Realm::new(&Local, &policy);
    match run(realm.execute(&program)) {
        Ok(_) => "ok",
        Err(ExecutionError::Fault(error)) => fault(error),
        // TODO(anp) Report the observed guest exception class.
        Err(ExecutionError::Exception(_)) => "unsupported",
        Err(ExecutionError::Busy) => "failure",
    }
}

fn fault(error: Fault<TryReserveError>) -> &'static str {
    if matches!(error, Fault::Unsupported) {
        return "unsupported";
    }
    eprintln!("{error}");
    "failure"
}
