#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::env;
use std::fmt;
use std::io::{self, BufRead, Read, Write};

use jillclimb_fixtures::Fixtures;
use jillclimb_host::{Deadline, Local, conformance_policy, run};
use jillclimb_interpreter::{
    CompileError, CompileOptions, ErrorKind, ExecutionError, Fault, Goal, ModuleError, ObjectId,
    Policy, Pristine, Program, Realm, UnhandledRejections, Value, compile, parse,
};
use jillclimb_services::{AgentError, AgentGrant, HarnessError, Services, Signal, with_agents};

/// Limit retained helper images across cases. A full cache still allows
/// every helper to compile and execute under the same guest policy.
const HELPER_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Keep only verified code. Every helper still executes in the new realm.
/// Helper options and compilation policy are fixed throughout a suite.
struct Helpers {
    programs: Vec<Program<Vec<u8>>>,
    remaining: usize,
}

impl Helpers {
    fn new() -> Self {
        Self {
            programs: Vec::new(),
            remaining: HELPER_CACHE_BYTES,
        }
    }

    fn execute<'a, 'b>(
        &mut self,
        services: &Services<'a, 'b>,
        realm: &Realm<'_, Services<'a, 'b>>,
        source: &str,
        policy: &Policy,
    ) -> Reply {
        for program in &self.programs {
            if program.source_bytes() == Some(source.as_bytes()) {
                return Reply::execution(realm, services.execute(realm, program));
            }
        }
        let program = match run(compile(services, source, CompileOptions::default(), policy)) {
            Ok(program) => program,
            Err(error) => return Reply::compilation(error),
        };
        let result = Reply::execution(realm, services.execute(realm, &program));
        if let Some(remaining) = self
            .remaining
            .checked_sub(program.byte_len())
            .and_then(|bytes| bytes.checked_sub(size_of_val(&program)))
        {
            if let Err(error) = self.programs.try_reserve(1) {
                return Reply::Terminal(Fault::Host(error));
            }
            self.programs.push(program);
            self.remaining = remaining;
        }
        result
    }
}

enum Reply {
    Greeting,
    Ok,
    Parsed(u64),
    Promises,
    SyntaxError,
    Resolution(ErrorKind),
    Throw(ErrorKind),
    HarnessError,
    Unsupported,
    Terminal(Fault<TryReserveError>),
    Agent(AgentError, Option<Completion>),
    NoCompletion,
    PendingModule,
    Timeout,
    Withheld(Completion, PostError),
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
        realm: &Realm<'_, Services>,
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

    /// Keep the original diagnostic but veto late results, including
    /// an early syntax error or a completion followed by a stuck job.
    fn report(self, ordinal: u64, deadline: Deadline) -> io::Result<Self> {
        let expired = deadline.expired();
        let detail = match &self {
            Self::Terminal(error) => Some(error.to_string()),
            Self::Agent(error, None) => Some(error.to_string()),
            Self::Agent(error, Some(completion)) => {
                Some(format!("{error} after {}", completion.reply()))
            }
            Self::NoCompletion => Some("missing async completion".to_owned()),
            Self::PendingModule => Some("missing module completion".to_owned()),
            Self::Withheld(completion, post) => {
                Some(format!("{post} after {}", completion.reply()))
            }
            _ => None,
        };
        if expired {
            let detail = detail.unwrap_or_else(|| self.to_string());
            diagnostic(
                ordinal,
                format_args!("request deadline exceeded ({detail})"),
            )?;
            return Ok(Self::Timeout);
        }
        if let Some(detail) = detail {
            diagnostic(ordinal, detail)?;
        }
        Ok(self)
    }

    /// Failures outside the subject never provide an expected guest error.
    fn setup(self) -> Self {
        match self {
            Self::Terminal(_) => self,
            _ => Self::Unsupported,
        }
    }
}

impl fmt::Display for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout | Self::Agent(AgentError::Timeout, _) => f.write_str("timeout"),
            Self::Terminal(Fault::Host(_))
            | Self::Withheld(_, PostError::Execution(ExecutionError::Fault(Fault::Host(_))))
            | Self::Agent(
                AgentError::Fault(Fault::Host(_))
                | AgentError::Execution(ExecutionError::Fault(Fault::Host(_)))
                | AgentError::Compilation(CompileError::Fault(Fault::Host(_)))
                | AgentError::Thread(_),
                _,
            ) => f.write_str("host-resource"),
            Self::Greeting => f.write_str("hello world"),
            Self::Ok => f.write_str("ok"),
            Self::Parsed(hash) => write!(f, "ok {hash:016x}"),
            Self::Promises => f.write_str("ok promises"),
            Self::SyntaxError => f.write_str("parse SyntaxError"),
            Self::Resolution(kind) => write!(f, "resolution {kind}"),
            Self::Throw(kind) => write!(f, "throw {kind}"),
            Self::HarnessError => f.write_str("throw Test262Error"),
            Self::Withheld(_, post) => f.write_str(match post {
                PostError::Rejection
                | PostError::Execution(ExecutionError::Fault(
                    Fault::Unsupported | Fault::MissingCapability(_),
                )) => "unsupported",
                PostError::FailedSignal | PostError::Execution(_) => "failure",
            }),
            Self::Unsupported
            | Self::Agent(
                AgentError::Execution(ExecutionError::Fault(
                    Fault::Unsupported | Fault::MissingCapability(_),
                ))
                | AgentError::Compilation(CompileError::Fault(
                    Fault::Unsupported | Fault::MissingCapability(_),
                ))
                | AgentError::Fault(Fault::Unsupported | Fault::MissingCapability(_))
                | AgentError::InvalidSource,
                _,
            ) => f.write_str("unsupported"),
            Self::Agent(_, _)
            | Self::Terminal(_)
            | Self::NoCompletion
            | Self::PendingModule
            | Self::Failure => f.write_str("failure"),
        }
    }
}

/// The evaluation promise belongs to the graph that returned it. In
/// particular, an object returned by a script is never a module result.
enum Observation {
    Immediate(Completion),
    Module(ObjectId),
}

/// Preserve an otherwise creditable subject observation while jobs drain.
/// Capture the thrown error's class before those jobs can change its properties.
#[derive(Clone, Copy)]
enum Completion {
    Normal,
    Resolution(ErrorKind),
    Throw(ErrorKind),
    HarnessError,
}

impl Completion {
    fn reply(self) -> Reply {
        match self {
            Self::Normal => Reply::Ok,
            Self::Resolution(kind) => Reply::Resolution(kind),
            Self::Throw(kind) => Reply::Throw(kind),
            Self::HarnessError => Reply::HarnessError,
        }
    }

    fn finish(
        self,
        realm: &Realm<'_, Services>,
        services: &Services,
        asynchronous: bool,
        rejected_root: Option<ObjectId>,
    ) -> Reply {
        if asynchronous {
            match services.signal() {
                Signal::Failed if matches!(self, Self::Normal) => return Reply::Failure,
                Signal::Failed => return Reply::Withheld(self, PostError::FailedSignal),
                Signal::Pending if matches!(self, Self::Normal) => return Reply::NoCompletion,
                Signal::Complete | Signal::Pending => {}
            }
        }
        // A detached async assertion can reject after a completion signal or
        // alongside a synchronous throw. An idle scan also lets late handlers
        // run. An intentional unhandled rejection is ambiguous to the host.
        let detached = if let Some(root) = rejected_root {
            // The root's rejection supplied the runtime exception. Every
            // other rejection must veto it, even one with the same reason.
            match realm.unhandled_rejections() {
                Ok(UnhandledRejections::None) => Ok(false),
                Ok(UnhandledRejections::One(id)) => Ok(id != root),
                Ok(UnhandledRejections::Multiple) => Ok(true),
                Err(error) => Err(error),
            }
        } else {
            realm.has_unhandled_rejection()
        };
        match detached {
            Ok(false) => self.reply(),
            Ok(true) => Reply::Withheld(self, PostError::Rejection),
            Err(error) => Reply::Withheld(self, PostError::Execution(error)),
        }
    }
}

enum PostError {
    Rejection,
    FailedSignal,
    Execution(ExecutionError<TryReserveError>),
}

impl fmt::Display for PostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejection => f.write_str("unhandled promise rejection"),
            Self::FailedSignal => f.write_str("failed async completion"),
            Self::Execution(error) => error.fmt(f),
        }
    }
}

struct Prepared<'a> {
    subject: Subject<'a>,
    program: Program<Vec<u8>>,
    modules: Fixtures<'a>,
    files: Parts<'a>,
}

struct Subject<'a> {
    name: &'a str,
    source: &'a str,
    goal: Goal,
    asynchronous: bool,
}

/// Decode the harness's decimal part lengths without allocating a
/// descriptor for every part of an untrusted frame.
#[derive(Clone)]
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

    fn file(&mut self) -> io::Result<Option<(&'a str, &'a [u8])>> {
        let Some(path) = self.next()? else {
            return Ok(None);
        };
        let path = str::from_utf8(path).map_err(|_| invalid())?;
        if !path.starts_with("harness/") && !path.starts_with("./") && path != "module-directory" {
            return Err(invalid());
        }
        let content = self.next()?.ok_or_else(invalid)?;
        Ok(Some((path, content)))
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid request")
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    match args.next() {
        None => {
            let policy = conformance_policy();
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
        Some(arg) if arg == "--conformance" || arg == "--conformance-worker" => {
            let mut number = || {
                args.next()
                    .map(|arg| {
                        arg.to_str()
                            .ok_or_else(invalid)?
                            .parse::<u64>()
                            .map_err(io::Error::other)
                    })
                    .transpose()
            };
            let (first, stride) = match (number()?, number()?) {
                (None, None) => (1, 1),
                (Some(first), Some(stride)) => (first, stride),
                _ => return Err(invalid()),
            };
            let completed = number()?.unwrap_or(0);
            if args.next().is_some() {
                return Err(invalid());
            }
            let ordinal =
                jillclimb_request_limits::ordinal(first, stride, completed).ok_or_else(invalid)?;
            run_cases(ordinal, stride, arg == "--conformance-worker")?;
        }
        Some(_) => {
            return Err(io::Error::other(
                "usage: embedder [--conformance|--conformance-worker [first stride [completed]]]",
            ));
        }
    }
    Ok(())
}

/// An ordered worker acknowledges the request number before processing its
/// payload. The ordinary executable protocol still returns just one text line.
fn run_cases(mut ordinal: u64, stride: u64, supervised: bool) -> io::Result<()> {
    let policy = conformance_policy();
    let mut template = None;
    let mut helpers = Helpers::new();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut payload = Vec::new();
    while !input.fill_buf()?.is_empty() {
        let mut header = [0; 4];
        input.read_exact(&mut header)?;
        let size = usize::try_from(u32::from_le_bytes(header)).map_err(io::Error::other)?;
        if size > jillclimb_request_limits::MAX_BYTES {
            return Err(io::Error::other("oversized request"));
        }
        if supervised {
            output.write_all(&ordinal.to_le_bytes())?;
            output.flush()?;
        }
        payload.clear();
        if let Err(error) = payload.try_reserve(size) {
            // Consume exactly this frame so the caller can still finish its
            // write. A truncated request remains an invalid exchange.
            let size = u64::try_from(size).map_err(io::Error::other)?;
            if io::copy(&mut input.by_ref().take(size), &mut io::sink())? != size {
                return Err(invalid());
            }
            diagnostic(ordinal, error)?;
            writeln!(output, "host-resource")?;
            return output.flush();
        }
        payload.resize(size, 0);
        input.read_exact(&mut payload)?;
        let services = Services::default();
        // Create the initial guest state under the first receipt too.
        let pristine = if let Some(pristine) = &template {
            pristine
        } else {
            match run(Pristine::new(&services, &policy)) {
                Ok(pristine) => template.insert(pristine),
                Err(error @ (Fault::Host(_) | Fault::Cancelled)) => {
                    let reply = Reply::Terminal(error).report(ordinal, services.deadline())?;
                    writeln!(output, "{reply}")?;
                    return output.flush();
                }
                Err(error) => return Err(io::Error::other(error)),
            }
        };
        let realm = Realm::from_template(&services, &policy, pristine);
        let mut reply = match request(&payload, &realm, &policy, &mut helpers, &services) {
            Ok(reply) => reply,
            Err(error) => Reply::Terminal(Fault::Host(error.downcast::<TryReserveError>()?)),
        };
        if let Some(error) = services.take_fault() {
            reply = Reply::Terminal(error);
        }
        let reply = reply.report(ordinal, services.deadline())?;
        writeln!(output, "{reply}")?;
        output.flush()?;
        ordinal = ordinal.checked_add(stride).ok_or_else(invalid)?;
    }
    Ok(())
}

/// Workers share stderr. Write a complete diagnostic in one short write
/// so concurrent faults cannot interleave their ordinals and messages.
fn diagnostic(ordinal: u64, message: impl fmt::Display) -> io::Result<()> {
    let line = format!("request {ordinal}: {message}\n");
    io::stderr().lock().write_all(line.as_bytes())
}

/// The harness sends a mode followed by decimal byte counts, LF and the
/// concatenated parts. Source bytes can contain LF or invalid UTF-8.
fn request<'a, 'b>(
    payload: &[u8],
    realm: &Realm<'_, Services<'a, 'b>>,
    policy: &Policy,
    helpers: &mut Helpers,
    services: &Services<'a, 'b>,
) -> io::Result<Reply> {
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
            Ok(script(services, realm, policy, source))
        }
        ("parse-script" | "parse-module", Some(code), None) => {
            let goal = if mode == "parse-module" {
                Goal::Module
            } else {
                Goal::Script
            };
            let source = str::from_utf8(code).map_err(|_| invalid())?;
            Ok(syntax(services, source, goal, policy))
        }
        ("json", Some(bytes), None) => Ok(Reply::execution(realm, run(realm.parse_json(bytes)))),
        ("promises", Some(code), None) => {
            let source = str::from_utf8(code).map_err(|_| invalid())?;
            Ok(promises(services, realm, policy, source))
        }
        ("script" | "module" | "async-script" | "async-module", Some(code), Some(name)) => {
            let subject = Subject {
                name: str::from_utf8(name).map_err(|_| invalid())?,
                source: str::from_utf8(code).map_err(|_| invalid())?,
                goal: if matches!(mode, "module" | "async-module") {
                    Goal::Module
                } else {
                    Goal::Script
                },
                asynchronous: matches!(mode, "async-script" | "async-module"),
            };
            test262(realm, policy, subject, parts, helpers, services)
        }
        _ => Err(invalid()),
    }
}

fn test262<'a, 'b, 'src>(
    realm: &Realm<'_, Services<'a, 'b>>,
    policy: &Policy,
    subject: Subject<'src>,
    mut parts: Parts<'src>,
    helpers: &mut Helpers,
    services: &Services<'a, 'b>,
) -> io::Result<Reply> {
    let can_block = parts.next()?.ok_or_else(invalid)?;
    if !matches!(can_block, b"default" | b"true" | b"false") {
        return Err(invalid());
    }
    // A malformed frame must fail even if the subject has an early error.
    let mut modules = Fixtures::new(subject.name)?.with_deadline(services.deadline());
    let files = parts.clone();
    let mut agents = false;
    while let Some((path, bytes)) = parts.file()? {
        if path == "harness/atomicsHelper.js" {
            agents = true;
        }
        if path.starts_with("harness/") && str::from_utf8(bytes).is_err() {
            return Err(invalid());
        }
        if let Some(name) = path.strip_prefix("./") {
            modules.add(name, bytes)?;
        } else if path == "module-directory" {
            modules.close_directory(bytes)?;
        }
    }
    let grant = if agents {
        Some(AgentGrant::Concurrent {
            can_block: can_block != b"false",
        })
    } else if can_block == b"true" {
        Some(AgentGrant::BlockingOnly)
    } else {
        None
    };
    // The synchronous fixture loader cannot drive suspended agent calls.
    // Unavailable modes cannot supply a phase of a negative test.
    if grant.is_some() && (subject.goal == Goal::Module || modules.has_files()) {
        return Ok(Reply::Unsupported);
    }
    let options = CompileOptions {
        goal: subject.goal,
        ..CompileOptions::default()
    };
    // Parse only the subject in its requested goal. The suite supplies any
    // strict directive. A prelude error must not satisfy a negative case.
    let program = match run(compile(services, subject.source, options, policy)) {
        Ok(program) => program,
        Err(error) => return Ok(Reply::compilation(error)),
    };
    let case = Prepared {
        subject,
        program,
        modules,
        files,
    };
    let mut parent = None;
    if let Some(grant) = grant {
        return match with_agents(
            policy,
            grant,
            services.deadline(),
            |services, realm, global| {
                evaluate(services, realm, global, policy, helpers, case, &mut parent)
            },
        ) {
            Ok(reply) => reply,
            Err(error) => Ok(Reply::Agent(error, parent)),
        };
    }
    let global = match run(services.install(realm)) {
        Ok(global) => global,
        Err(error) => return Ok(Reply::execution(realm, Err(error)).setup()),
    };
    evaluate(services, realm, global, policy, helpers, case, &mut parent)
}

fn evaluate<'a, 'b>(
    services: &Services<'a, 'b>,
    realm: &Realm<'_, Services<'a, 'b>>,
    global: ObjectId,
    policy: &Policy,
    helpers: &mut Helpers,
    case: Prepared<'_>,
    parent: &mut Option<Completion>,
) -> io::Result<Reply> {
    let Prepared {
        subject,
        program,
        modules,
        mut files,
    } = case;
    while let Some((path, bytes)) = files.file()? {
        if path.starts_with("harness/") {
            let helper = str::from_utf8(bytes).map_err(|_| invalid())?;
            match helpers.execute(services, realm, helper, policy) {
                Reply::Ok => {}
                other => return Ok(other.setup()),
            }
            if let Err(error) = services.drain(realm) {
                return Ok(Reply::execution(realm, Err(error)).setup());
            }
        }
    }
    if subject.asynchronous && services.signal() != Signal::Pending {
        return Ok(Reply::Failure);
    }
    let harness_error = match HarnessError::capture(realm, global) {
        Ok(class) => class,
        Err(error) => return Ok(Reply::execution(realm, Err(error)).setup()),
    };
    let mut requests = if subject.goal == Goal::Module || modules.has_files() {
        services.enable_module_requests();
        Some(modules.requests(realm, policy))
    } else {
        None
    };
    let result = match (subject.goal, &mut requests) {
        (Goal::Module, Some(modules)) => modules.execute(program),
        (Goal::Script, _) => services
            .execute(realm, &program)
            .map_err(ModuleError::Execution),
        (Goal::Module, None) | (Goal::Eval, _) => return Ok(Reply::Terminal(Fault::InvalidState)),
    };
    let capture = |error: ExecutionError<TryReserveError>| {
        // Terminal faults cannot resume. An explicit async failure is final.
        let ExecutionError::Exception(value) = error else {
            return Err(Reply::execution(realm, Err(error)));
        };
        if subject.asynchronous && services.signal() == Signal::Failed {
            return Err(Reply::Failure);
        }
        if let Value::Object(id) = value
            && let Some(class) = &harness_error
        {
            match class.matches(realm, id) {
                Ok(true) => return Ok(Completion::HarnessError),
                Ok(false) => {}
                Err(error) => return Err(Reply::execution(realm, Err(error)).setup()),
            }
        }
        match Reply::execution(realm, Err(error)) {
            Reply::Throw(kind) => Ok(Completion::Throw(kind)),
            other => Err(other),
        }
    };
    let observation = match result {
        Ok(Value::Object(id)) if subject.goal == Goal::Module => Observation::Module(id),
        Ok(Value::Undefined) => Observation::Immediate(Completion::Normal),
        Ok(_) if subject.goal == Goal::Script => Observation::Immediate(Completion::Normal),
        Ok(_) => return Ok(Reply::Terminal(Fault::InvalidState)),
        Err(ModuleError::Link(kind)) => Observation::Immediate(Completion::Resolution(kind)),
        Err(ModuleError::Execution(error)) => match capture(error) {
            Ok(completion) => Observation::Immediate(completion),
            Err(reply) => return Ok(reply),
        },
    };
    // A worker fault can interrupt the drain or arrive during join.
    // Remember only the phase and error class of an observed result.
    if let Observation::Immediate(completion) = observation {
        *parent = Some(completion);
    }
    // A synchronous throw must not mask a queued, denied module request.
    let drained = match &mut requests {
        Some(modules) => modules.drain(),
        None => services.drain(realm),
    };
    if let Err(error) = drained {
        return Ok(match observation {
            Observation::Immediate(Completion::Normal) | Observation::Module(_) => {
                Reply::execution(realm, Err(error)).setup()
            }
            Observation::Immediate(negative) => {
                Reply::Withheld(negative, PostError::Execution(error))
            }
        });
    }
    // An async completion signal cannot settle a pending evaluation.
    let (completion, rejected_root) = match observation {
        Observation::Immediate(completion) => (completion, None),
        Observation::Module(root) => match realm.promise_result(root) {
            Ok(Some(Value::Undefined)) => (Completion::Normal, None),
            Ok(None) => return Ok(Reply::PendingModule),
            Ok(Some(_)) => return Ok(Reply::Terminal(Fault::InvalidState)),
            Err(error) => match capture(error) {
                Ok(completion) => (completion, Some(root)),
                Err(reply) => return Ok(reply),
            },
        },
    };
    Ok(completion.finish(realm, services, subject.asynchronous, rejected_root))
}

fn syntax(services: &Services, source: &str, goal: Goal, policy: &Policy) -> Reply {
    let options = CompileOptions {
        goal,
        ..CompileOptions::default()
    };
    let tree = match run(parse(services, source, options, policy)) {
        Ok(tree) => tree,
        Err(error) => return Reply::compilation(error),
    };
    match tree
        .nodes()
        .and_then(|nodes| jillclimb_fingerprint::normalized(source, nodes))
    {
        Some(hash) => Reply::Parsed(hash),
        None => Reply::Failure,
    }
}

fn script(
    services: &Services,
    realm: &Realm<'_, Services>,
    policy: &Policy,
    source: &str,
) -> Reply {
    let program = match run(compile(services, source, CompileOptions::default(), policy)) {
        Ok(program) => program,
        Err(error) => return Reply::compilation(error),
    };
    Reply::execution(realm, run(realm.execute(&program)))
}

fn promises(
    services: &Services,
    realm: &Realm<'_, Services>,
    policy: &Policy,
    source: &str,
) -> Reply {
    match script(services, realm, policy, source) {
        Reply::Ok => {}
        other => return other,
    }
    let options = CompileOptions::default();
    let step = match run(compile(services, "stepPromiseTest();", options, policy)) {
        Ok(program) => program,
        Err(error) => return Reply::compilation(error),
    };
    let check = "failed === false && completed === true && timers.length === 0;";
    let finish = match run(compile(services, check, options, policy)) {
        Ok(program) => program,
        Err(error) => return Reply::compilation(error),
    };
    match drive_timers(realm, &step, &finish) {
        Ok(true) => Reply::Promises,
        Ok(false) => Reply::Failure,
        Err(error) => Reply::execution(realm, Err(error)),
    }
}

/// The guest harness orders equal-deadline timers. Drain the realm's
/// FIFO to quiescence before each timer and after the final hooks.
/// Each iteration uses the original realm and its policy.
fn drive_timers(
    realm: &Realm<'_, Services>,
    step: &Program<Vec<u8>>,
    finish: &Program<Vec<u8>>,
) -> Result<bool, ExecutionError<TryReserveError>> {
    drain_jobs(realm)?;
    loop {
        let Value::String(status) = run(realm.execute(step))? else {
            return Ok(false);
        };
        let pending = realm.with_string(status, |units| {
            if units.iter().copied().eq("pending".encode_utf16()) {
                Some(true)
            } else if units.iter().copied().eq("pass".encode_utf16()) {
                Some(false)
            } else {
                None
            }
        })?;
        drain_jobs(realm)?;
        match pending {
            Some(true) => {}
            Some(false) => return Ok(matches!(run(realm.execute(finish))?, Value::Boolean(true))),
            None => return Ok(false),
        }
    }
}

fn drain_jobs(realm: &Realm<'_, Services>) -> Result<(), ExecutionError<TryReserveError>> {
    while run(realm.run_next_job())? {}
    Ok(())
}
