//! Run scripts in a local realm with explicit quotas and no ambient guest I/O.
#![forbid(unsafe_code)]

use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::pin::pin;

use anyhow::{Context, Result, bail};
use clap::{Arg, ArgAction, Command, value_parser};
use jillclimb::{
    BigInt, BigIntHandle, CompileError, CompileOptions, ExecutionError, ExtensionHost, ExtensionId,
    Fault, Goal, Host, HostBinding, HostDispatch, HostResult, Limit, OrdinaryProperty, OwnValue,
    Policy, Realm, Resource, StringHandle, ValueHandle, compile,
};
use jillclimb_local_storage::implement_storage;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};

macro_rules! shell_storage {
    (SourceBuffer, source_buffer, u8) => {
        type SourceBuffer = Vec<u8>;

        async fn source_buffer(&self, count: usize) -> io::Result<Vec<u8>> {
            if count > self.source_bytes {
                return Err(io::Error::other("generated source exceeds --source-bytes"));
            }
            Ok(jillclimb_local_storage::storage(count)?)
        }
    };
    (BytecodeBuffer, bytecode_buffer, u8) => {
        type BytecodeBuffer = Vec<u8>;

        async fn bytecode_buffer(&self, count: usize) -> io::Result<Vec<u8>> {
            if count > self.bytecode_bytes {
                return Err(io::Error::other("bytecode exceeds --bytecode-bytes"));
            }
            Ok(jillclimb_local_storage::storage(count)?)
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        implement_storage!($buffer, $request, $element);
    };
}

const PRINT: ExtensionId = ExtensionId::new(1);
const SHELL_HELP: &str = "With no input argument, the shell starts the REPL on a terminal and
reads a single UTF-8 script from redirected stdin. Use - or --module
to read stdin to EOF even on a terminal.

The REPL shares one realm and fuel budget across lines. Syntax errors,
guest exceptions and unhandled rejections leave it open. Running out of
fuel or memory ends the session. Enter .exit or send EOF to quit.

The shell drains ready promise jobs and prints non-undefined results.
print and console.log separate arguments with spaces. Objects and symbols
print as placeholders. Use JSON.stringify to inspect serializable data.
In batch mode, errors, unhandled rejections and pending module evaluations
produce a nonzero exit status.

Each limit accepts an inclusive count (including 0) or 'unlimited'.
--source-bytes and --bytecode-bytes default to unlimited even with
--bounded. REPL line endings do not count toward --source-bytes.
Guest memory excludes host input and output buffers.

The guest has no timers, clock, randomness or shared memory service.

Examples
  jillclimb --bounded --fuel 100000 script.js
  jillclimb --module -e 'console.log(await Promise.resolve(42))'
  jillclimb --repl";

struct Shell {
    policy: Policy,
    source_bytes: usize,
    bytecode_bytes: usize,
    options: CompileOptions,
    exhausted: std::sync::OnceLock<Resource>,
    allow_eval: bool,
    quiet: bool,
}

impl Shell {
    fn parse() -> (Self, Input) {
        let mut cmd = Command::new("jillclimb")
            .about("Run JavaScript in jillclimb. Use the default unlimited quotas only for trusted code.")
            .after_help("Use --help for input modes, limits and examples.")
            .after_long_help(SHELL_HELP)
            .arg(Arg::new("file")
                .value_name("FILE")
                .help("Read a UTF-8 file, or - for stdin")
                .value_parser(value_parser!(PathBuf)))
            .arg(Arg::new("eval").short('e').long("eval")
                .value_name("CODE").allow_hyphen_values(true)
                .help("Run JavaScript from the command line").conflicts_with("file"))
            .arg(Arg::new("repl").short('i').long("repl")
                .action(ArgAction::SetTrue).conflicts_with_all(["file", "eval", "module"])
                .help("Read one script per line in the same realm"))
            .arg(Arg::new("module").long("module").action(ArgAction::SetTrue)
                .help("Run a standalone module without a module loader"))
            .arg(Arg::new("strict").long("strict").action(ArgAction::SetTrue)
                .help("Compile in strict mode"))
            .arg(Arg::new("allow-eval").long("allow-eval").action(ArgAction::SetTrue)
                .help("Allow guest string compilation via eval and Function"))
            .arg(Arg::new("quiet").short('q').long("quiet").action(ArgAction::SetTrue)
                .help("Suppress the completion value. print and console.log still write to stdout"))
            .arg(Arg::new("bounded").long("bounded").action(ArgAction::SetTrue)
                .help("Use the listed finite quotas. Individual limits override this preset"));
        let bounded = Policy::bounded();
        for &resource in Resource::ALL {
            let mut help = resource.description().to_owned();
            if let Limit::Finite(n) = bounded.limit(resource) {
                help.push_str(&format!(" [bounded: {n}]"));
            }
            cmd = cmd.arg(limit_arg(resource.name()).help(help));
        }
        let mut args = cmd
            .arg(
                limit_arg("source-bytes")
                    .help("UTF-8 bytes per script, REPL line or generated source buffer"),
            )
            .arg(
                limit_arg("bytecode-bytes")
                    .help("Bytes per bytecode buffer, including its copy of the source"),
            )
            .get_matches();
        let mut policy = if args.get_flag("bounded") {
            bounded
        } else {
            Policy::permissive()
        };
        for &resource in Resource::ALL {
            if let Some(&limit) = args.get_one::<Limit>(resource.name()) {
                policy.set(resource, limit);
            }
        }
        let module = args.get_flag("module");
        let input = if let Some(source) = args.remove_one("eval") {
            Input::Code(source)
        } else if let Some(mut path) = args.remove_one::<PathBuf>("file") {
            if path.as_os_str() == "-" {
                Input::Stdin
            } else {
                // Bazel starts the binary in its runfiles directory.
                if let Some(cwd) = std::env::var_os("BUILD_WORKING_DIRECTORY") {
                    path = PathBuf::from(cwd).join(path);
                }
                Input::File(path)
            }
        } else if args.get_flag("repl") || (!module && io::stdin().is_terminal()) {
            Input::Repl
        } else {
            Input::Stdin
        };
        let shell = Self {
            policy,
            source_bytes: maximum(
                args.get_one("source-bytes")
                    .copied()
                    .unwrap_or(Limit::Unlimited),
            ),
            bytecode_bytes: maximum(
                args.get_one("bytecode-bytes")
                    .copied()
                    .unwrap_or(Limit::Unlimited),
            ),
            options: CompileOptions {
                strict: args.get_flag("strict"),
                goal: if module { Goal::Module } else { Goal::Script },
            },
            exhausted: std::sync::OnceLock::new(),
            allow_eval: args.get_flag("allow-eval"),
            quiet: args.get_flag("quiet"),
        };
        (shell, input)
    }

    async fn run(&self, input: Input) -> Result<()> {
        let realm = Realm::new(self, &self.policy);
        let print = HostBinding::Function {
            service: PRINT,
            arity: 1,
        };
        realm.install(None, "print", print).await?;
        let console = realm.install(None, "console", HostBinding::Object).await?;
        realm.install(Some(console), "log", print).await?;

        let source = match input {
            Input::Code(source) => {
                self.check_input(source.len())?;
                source
            }
            Input::File(path) => {
                let file = tokio::fs::File::open(&path)
                    .await
                    .with_context(|| format!("cannot open {}", path.display()))?;
                self.read(file).await?
            }
            Input::Stdin => self.read(tokio::io::stdin()).await?,
            Input::Repl => return self.repl(&realm).await,
        };
        let value = self.evaluate(&realm, &source).await?;
        if realm.has_unhandled_rejection()? {
            bail!("unhandled promise rejection");
        }
        self.show(&realm, value).await?;
        Ok(())
    }

    fn input_limit(&self) -> usize {
        // Parsing costs at least one work unit per byte.
        self.source_bytes
            .min(maximum(self.policy.limit(Resource::ParseWork)))
    }

    fn check_input(&self, count: usize) -> Result<()> {
        if count > self.input_limit() {
            if self.input_limit() == self.source_bytes {
                bail!("input exceeds --source-bytes");
            }
            bail!(Fault::<io::Error>::Exhausted(Resource::ParseWork));
        }
        Ok(())
    }

    async fn read(&self, input: impl AsyncRead + Unpin) -> Result<String> {
        // Read one extra byte to distinguish EOF from a truncated script.
        let mut source = Vec::new();
        input
            .take((self.input_limit() as u64).saturating_add(1))
            .read_to_end(&mut source)
            .await?;
        self.check_input(source.len())?;
        Ok(String::from_utf8(source)?)
    }

    async fn repl(&self, realm: &Realm<'_, Self>) -> Result<()> {
        let interactive = io::stdin().is_terminal();
        let mut input = BufReader::new(tokio::io::stdin());
        let mut bytes = Vec::new();
        // A line may end with CRLF. Do not count the delimiter as guest source.
        let line_limit = (self.input_limit() as u64).saturating_add(2);
        loop {
            if interactive {
                let mut out = tokio::io::stdout();
                out.write_all(b"> ").await?;
                out.flush().await?;
            }
            bytes.clear();
            if (&mut input)
                .take(line_limit)
                .read_until(b'\n', &mut bytes)
                .await?
                == 0
            {
                break;
            }
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
                if bytes.last() == Some(&b'\r') {
                    bytes.pop();
                }
            }
            self.check_input(bytes.len())?;
            let source = std::str::from_utf8(&bytes)?;
            match source.trim() {
                ".exit" => break,
                "" => continue,
                _ => {}
            }
            let value = match self.evaluate(realm, source).await {
                Ok(value) => value,
                Err(error) => {
                    // Only guest errors leave the realm suitable for another turn.
                    if !matches!(
                        error.downcast_ref(),
                        Some(CompileError::<io::Error>::Syntax { .. })
                    ) && !matches!(
                        error.downcast_ref(),
                        Some(ExecutionError::<io::Error>::Exception(_))
                    ) {
                        return Err(error);
                    }
                    eprintln!("{error}");
                    ValueHandle::Undefined
                }
            };
            if realm.has_unhandled_rejection()? {
                eprintln!("unhandled promise rejection");
            }
            self.show(realm, value).await?;
        }
        Ok(())
    }

    async fn evaluate(&self, realm: &Realm<'_, Self>, source: &str) -> Result<ValueHandle> {
        let program = pin!(compile(self, source, self.options, &self.policy)).await?;
        let (result, thrown) = match pin!(realm.execute_owned(&program)).await {
            Ok(value) => (value, false),
            Err(ExecutionError::Exception(value)) => (value, true),
            Err(ExecutionError::Busy) => return Err(ExecutionError::<io::Error>::Busy.into()),
            Err(ExecutionError::JobCallLimit) => {
                return Err(ExecutionError::<io::Error>::JobCallLimit.into());
            }
            Err(ExecutionError::Fault(error)) => return Err(error.into()),
        };
        while pin!(realm.run_next_job()).await? {}
        let value = realm.value_handle(&result)?;
        if thrown {
            let error = ExecutionError::<io::Error>::Exception(value);
            if let Some(id) = value.object()
                && let Some(label) = realm.error_label(value)?
            {
                let mut text = format!("uncaught {label}");
                // Inspect own data only. A proxy or a guest getter must not run
                // while we are reporting an earlier exception.
                let property = realm.inspect_object(id, &b"message".map(u16::from))?;
                if let Some(OwnValue::Data(ValueHandle::String(message))) =
                    property.map(OrdinaryProperty::value)
                {
                    realm.with_string(message, |units| {
                        if !units.is_empty() {
                            text.push_str(": ");
                            for scalar in char::decode_utf16(units.iter().copied()) {
                                match scalar {
                                    Ok(c)
                                        if c.is_control()
                                            || matches!(c, '\u{2028}' | '\u{2029}') =>
                                    {
                                        text.extend(c.escape_debug())
                                    }
                                    Ok(c) => text.push(c),
                                    Err(lone) => text
                                        .push_str(&format!("\\u{:04X}", lone.unpaired_surrogate())),
                                }
                            }
                        }
                    })?;
                }
                return Err(anyhow::Error::new(error).context(text));
            }
            return Err(error.into());
        }
        match (self.options.goal, value) {
            (Goal::Module, ValueHandle::Object(promise)) => realm
                .promise_result(promise)?
                .context("module evaluation is still pending"),
            _ => Ok(value),
        }
    }

    async fn show(&self, realm: &Realm<'_, Self>, value: ValueHandle) -> io::Result<()> {
        if !self.quiet && value != ValueHandle::Undefined {
            let text = display(
                value,
                |id| {
                    realm
                        .with_string(id, String::from_utf16_lossy)
                        .map_err(io::Error::other)
                },
                |id| realm.with_bigint(id, bigint).map_err(io::Error::other),
            )?;
            let mut out = tokio::io::stdout();
            out.write_all(text.as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
        Ok(())
    }
}

impl Host for Shell {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.exhausted.get().is_some()
    }

    // CLI quotas are hard ceilings. Cancel the parked turn and report the
    // denied resource to the caller instead of waiting for a scheduler.
    fn refill(
        &self,
        request: jillclimb::Request,
    ) -> impl Future<Output = Result<std::num::NonZeroUsize, jillclimb::PumpError>> + Send {
        self.exhausted.get_or_init(|| request.resource());
        std::future::pending()
    }
}

impl jillclimb::StringCompilationHost for Shell {
    type Compilation = Self;

    fn string_compilation(&self) -> &Self {
        self
    }
}

impl jillclimb::StringCompilationPermission for Shell {
    fn granted(&self) -> bool {
        self.allow_eval
    }
}

implement_storage!(Shell => shell_storage, jillclimb_local_storage::ADDRESSABLE_BYTES; scripts);

impl ExtensionHost for Shell {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> io::Result<Option<HostResult<'_, Self>>> {
        let (_, service, call) = request.into_parts();
        if service != PRINT {
            return Ok(None);
        }
        let mut out = BufWriter::new(tokio::io::stdout());
        for (index, value) in call.values().enumerate() {
            let text = display(
                value,
                |_| {
                    Ok(String::from_utf16_lossy(
                        call.string(jillclimb::HostInput::Argument(index))
                            .map_err(io::Error::other)?,
                    ))
                },
                |_| {
                    let n = call
                        .bigint(jillclimb::HostInput::Argument(index))
                        .map_err(io::Error::other)?;
                    Ok(bigint(n.negative(), n.limbs()))
                },
            )?;
            if index != 0 {
                out.write_all(b" ").await?;
            }
            out.write_all(text.as_bytes()).await?;
        }
        out.write_all(b"\n").await?;
        out.flush().await?;
        Ok(Some(HostResult::Return(jillclimb::Immediate::Undefined)))
    }
}

enum Input {
    Code(String),
    File(PathBuf),
    Stdin,
    Repl,
}

fn limit_arg(name: &'static str) -> Arg {
    Arg::new(name)
        .long(name.replace('_', "-"))
        .value_name("LIMIT")
        .help_heading("Resource limits")
        .value_parser(parse_limit)
}

fn maximum(limit: Limit) -> usize {
    match limit {
        Limit::Finite(n) => n,
        Limit::Unlimited => usize::MAX,
    }
}

fn parse_limit(s: &str) -> Result<Limit, &'static str> {
    if s == "unlimited" {
        return Ok(Limit::Unlimited);
    }
    s.parse()
        .map(Limit::Finite)
        .map_err(|_| "expected a nonnegative integer or unlimited")
}

fn display(
    value: ValueHandle,
    string: impl FnOnce(StringHandle) -> io::Result<String>,
    integer: impl FnOnce(BigIntHandle) -> io::Result<String>,
) -> io::Result<String> {
    Ok(match value {
        ValueHandle::Undefined => "undefined".into(),
        ValueHandle::Null => "null".into(),
        ValueHandle::Boolean(b) => b.to_string(),
        ValueHandle::Number(f64::INFINITY) => "Infinity".into(),
        ValueHandle::Number(f64::NEG_INFINITY) => "-Infinity".into(),
        ValueHandle::Number(n) => n.to_string(),
        ValueHandle::String(id) => return string(id),
        ValueHandle::BigInt(id) => return integer(id),
        ValueHandle::Object(_) => "[object]".into(),
        ValueHandle::Symbol(_) => "[symbol]".into(),
    })
}

fn bigint(negative: bool, limbs: &[u32]) -> String {
    if let Some(n) = BigInt::new(negative, limbs).and_then(BigInt::as_i128) {
        return format!("{n}n");
    }
    let mut text = String::from(if negative { "-0x" } else { "0x" });
    for word in limbs.iter().rev() {
        text.push_str(&format!("{word:08x}"));
    }
    text.push('n');
    text
}

fn main() -> Result<()> {
    let (shell, input) = Shell::parse();
    let result = tokio::runtime::Builder::new_current_thread()
        .build()?
        .block_on(shell.run(input));
    if let Some(&resource) = shell.exhausted.get() {
        bail!(Fault::<io::Error>::Exhausted(resource));
    }
    result
}
