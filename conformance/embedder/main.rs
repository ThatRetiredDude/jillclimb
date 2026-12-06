#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::env;
use std::fmt;
use std::io::{self, BufRead, Read, Write};

use host::{Local, run};
use jillclimb::{
    CompileError, CompileOptions, ErrorKind, ExecutionError, Fault, Goal, Policy, Pristine, Realm,
    Value, compile, parse,
};

enum Reply {
    Greeting,
    Ok,
    Parsed(u64),
    SyntaxError,
    Throw(ErrorKind),
    Unsupported,
    Terminal(Fault<TryReserveError>),
    Failure,
}

impl Reply {
    fn compilation(error: CompileError<TryReserveError>) -> Self {
        match error {
            CompileError::Syntax { .. } => Self::SyntaxError,
            CompileError::Fault(error) => Self::fault(error),
        }
    }

    fn execution(
        realm: &Realm<'_, Local>,
        result: Result<Value, ExecutionError<TryReserveError>>,
    ) -> Self {
        match result {
            Ok(_) => Self::Ok,
            Err(ExecutionError::Exception(value)) => match realm.error_kind(value) {
                Ok(Some(kind)) => Self::Throw(kind),
                Ok(None) => Self::Failure,
                Err(ExecutionError::Fault(error)) => Self::fault(error),
                Err(_) => Self::Terminal(Fault::InvalidState),
            },
            Err(ExecutionError::Fault(error)) => Self::fault(error),
            Err(ExecutionError::Busy) => Self::Terminal(Fault::InvalidState),
        }
    }

    fn fault(error: Fault<TryReserveError>) -> Self {
        match error {
            Fault::Unsupported | Fault::MissingCapability(_) => Self::Unsupported,
            _ => Self::Terminal(error),
        }
    }
}

impl fmt::Display for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Greeting => f.write_str("hello world"),
            Self::Ok => f.write_str("ok"),
            Self::Parsed(hash) => write!(f, "ok {hash:016x}"),
            Self::SyntaxError => f.write_str("parse SyntaxError"),
            Self::Throw(kind) => write!(f, "throw {kind}"),
            Self::Unsupported => f.write_str("unsupported"),
            Self::Terminal(_) | Self::Failure => f.write_str("failure"),
        }
    }
}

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
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).map_err(io::Error::other)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut payload = Vec::new();
    let mut ordinal = 0_u64;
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
        ordinal += 1;
        let realm = Realm::from_template(&Local, &policy, &template);
        let reply = request(&payload, &realm, &policy)?;
        if let Reply::Terminal(error) = &reply {
            eprintln!("request {ordinal}: {error}");
        }
        writeln!(output, "{reply}")?;
        output.flush()?;
    }
    Ok(())
}

/// The harness sends a mode followed by decimal byte counts, LF and the
/// concatenated parts. Source bytes can contain LF or invalid UTF-8.
fn request(payload: &[u8], realm: &Realm<'_, Local>, policy: &Policy) -> io::Result<Reply> {
    let mut lines = payload.splitn(2, |byte| *byte == b'\n');
    let header = lines.next().ok_or_else(invalid)?;
    let body = lines.next().ok_or_else(invalid)?;
    let mut sizes = str::from_utf8(header).map_err(|_| invalid())?.split(' ');
    let mode = sizes.next().ok_or_else(invalid)?;
    let mut parts = Parts { sizes, body };
    match (mode, parts.next()?, parts.next()?) {
        // Transport control used by the harness self-test.
        ("greeting", None, None) => Ok(Reply::Greeting),
        ("script", Some(code), None) => {
            let source = str::from_utf8(code).map_err(|_| invalid())?;
            Ok(script(realm, policy, source))
        }
        ("parse-script" | "parse-module", Some(code), None) => {
            let goal = if mode == "parse-module" {
                Goal::Module
            } else {
                Goal::Script
            };
            let source = str::from_utf8(code).map_err(|_| invalid())?;
            Ok(syntax(source, goal, policy))
        }
        ("json", Some(bytes), None) => Ok(Reply::execution(realm, run(realm.parse_json(bytes)))),
        // TODO(anp) Connect these modes to their adapters.
        ("promises", Some(_), None) => Ok(Reply::Unsupported),
        ("script" | "module" | "async-script" | "async-module", Some(_), Some(_)) => {
            let can_block = parts.next()?.ok_or_else(invalid)?;
            if !matches!(can_block, b"default" | b"true" | b"false") {
                return Err(invalid());
            }
            while parts.next()?.is_some() {
                parts.next()?.ok_or_else(invalid)?;
            }
            Ok(Reply::Unsupported)
        }
        _ => Err(invalid()),
    }
}

fn syntax(source: &str, goal: Goal, policy: &Policy) -> Reply {
    let options = CompileOptions {
        goal,
        ..CompileOptions::default()
    };
    let tree = match run(parse(&Local, source, options, policy)) {
        Ok(tree) => tree,
        Err(error) => return Reply::compilation(error),
    };
    match tree
        .nodes()
        .and_then(|nodes| fingerprint::normalized(source, nodes))
    {
        Some(hash) => Reply::Parsed(hash),
        None => Reply::Failure,
    }
}

fn script(realm: &Realm<'_, Local>, policy: &Policy, source: &str) -> Reply {
    let program = match run(compile(&Local, source, CompileOptions::default(), policy)) {
        Ok(program) => program,
        Err(error) => return Reply::compilation(error),
    };
    Reply::execution(realm, run(realm.execute(&program)))
}
