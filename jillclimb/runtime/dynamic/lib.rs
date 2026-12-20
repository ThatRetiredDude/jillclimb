//! Guest-initiated compilation under the running realm's limits.
#![no_std]

use core::convert::Infallible;
use core::fmt;
use core::future::Future;
use core::pin::pin;

use jillclimb_bytecode::{FunctionId, FunctionKind, ImageAccess, Program, ReservedProgram};
use jillclimb_coerce::Text;
use jillclimb_compile_permission::{StringCompilationHost, authorize};
use jillclimb_heap::Strings;
use jillclimb_parsed::{Generated, LowerAccess, Parsed};
use jillclimb_parser::{GrammarSyntax, Kind, Node, ParseError, ParseHost, SyntaxCause};
use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Resource, Stop};
use jillclimb_utf16::{SourceEncoding, SourceText};
use jillclimb_value::Value;

pub use jillclimb_guest_source::{DynamicHost, SourceAccess};
pub use jillclimb_parser::EvalScope;

/// Guest compilation combines an explicit permission with source,
/// grammar and bytecode services. It needs no execution host.
pub trait DynamicCompiler:
    LowerAccess
    + ParseHost<GrammarError = Self::CodeError>
    + SourceAccess<SourceError = Self::CodeError>
    + StringCompilationHost
{
}

impl<H> DynamicCompiler for H where
    H: LowerAccess
        + ParseHost<GrammarError = <H as ImageAccess>::CodeError>
        + SourceAccess<SourceError = <H as ImageAccess>::CodeError>
        + StringCompilationHost
{
}

/// A host-requested Script or eval.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    Script(&'a [u16]),
    Eval {
        units: &'a [u16],
        strict: bool,
        scope: EvalScope,
    },
}

impl Source<'_> {
    /// No fresh budget is created during guest execution. The returned
    /// reservation protects exactly the owned program until it is adopted.
    pub fn compile<'b, H>(
        self,
        host: &H,
        budget: &'b mut Budget,
    ) -> impl Future<Output = Compilation<'b, H::BytecodeBuffer, H::CodeError>> + Send
    where
        H: DynamicCompiler,
    {
        self.compile_in(host, budget, |_, _| Ok(false))
    }

    /// Eval may inherit a private environment. Only spellings enter
    /// the compiler and bytecode. Execution resolves the actual identities.
    pub fn compile_in<'b, H>(
        self,
        host: &H,
        budget: &'b mut Budget,
        private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::CodeError>> + Send,
    ) -> impl Future<Output = Compilation<'b, H::BytecodeBuffer, H::CodeError>> + Send
    where
        H: DynamicCompiler,
    {
        let entry = match self {
            Self::Script(_) => Entry::Script,
            Self::Eval { .. } => Entry::Eval,
        };
        Input::Text(self).compile(host, budget, private, entry)
    }
}

/// `CreateDynamicFunction` instantiates the generated declaration without
/// executing it. Only the last constructor argument supplies the body.
#[derive(Clone, Copy)]
pub struct FunctionSource<'a> {
    pub kind: Constructor,
    pub strings: Strings<'a>,
    pub args: &'a [Value],
}

impl FunctionSource<'_> {
    const ENTRY: FunctionId = FunctionId(0);

    pub fn compile<'b, H>(
        self,
        host: &H,
        budget: &'b mut Budget,
    ) -> impl Future<Output = Compilation<'b, H::BytecodeBuffer, H::CodeError, FunctionId>> + Send
    where
        H: DynamicCompiler,
    {
        Input::Function(self).compile(host, budget, |_, _| Ok(false), Self::ENTRY)
    }
}

#[derive(Clone, Copy)]
enum Input<'a> {
    Text(Source<'a>),
    Function(FunctionSource<'a>),
}

impl Input<'_> {
    async fn compile<'b, H, T>(
        self,
        host: &H,
        budget: &'b mut Budget,
        private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::CodeError>> + Send,
        entry: T,
    ) -> Compilation<'b, H::BytecodeBuffer, H::CodeError, T>
    where
        H: DynamicCompiler,
    {
        // Widen small internal faults only on return. Otherwise each fallible
        // check can reserve space for the host's error in the poll frame.
        let size = match pin!(self.measure(host, budget)).await {
            Ok(Some(size)) => size,
            Ok(None) => return Ok(Err(Rejection::ArgumentType)),
            Err(fault) => return Err(fault.widen()),
        };
        let (mut buffer, mut memory) =
            match pin!(jillclimb_guest_source::reserve(host, budget, size.len)).await {
                Ok(storage) => storage,
                Err(fault) => return Err(fault),
            };
        let source = match pin!(self.write(host, &mut memory, size, buffer.as_mut())).await {
            Ok(text) => text,
            Err(fault) => return Err(fault.widen()),
        };
        let mode = match self {
            Self::Text(Source::Eval { strict, scope, .. }) => Generated::Eval { strict, scope },
            Self::Function(_) => Generated::Eval {
                strict: false,
                scope: EvalScope::Global,
            },
            Self::Text(Source::Script(_)) => Generated::Script,
        };
        let eval = matches!(self, Self::Text(Source::Eval { .. }));
        // The parser owns the resolver so its teardown precedes the final grant check.
        let parsed = pin!(jillclimb_parsed::generated(
            host,
            &mut memory,
            source,
            mode,
            move |budget, name| Ok(eval && private(budget, name)?)
        ))
        .await;
        let mut rejection = Rejection::Syntax(None);
        let mut tree = match parsed {
            Ok(tree) => Some(tree),
            Err(ParseError::Grammar { cause, offset }) => {
                rejection = self
                    .grammar_error(host, &mut memory, source, offset, cause)
                    .map_err(Fault::widen)?;
                None
            }
            Err(ParseError::Literal { cause, .. }) => {
                rejection = Rejection::Syntax(Some(SyntaxCause::Literal(cause)));
                None
            }
            Err(ParseError::RegExp { cause, .. }) => {
                rejection = Rejection::Syntax(Some(SyntaxCause::RegExp(cause)));
                None
            }
            Err(ParseError::Syntax(_)) => None,
            Err(ParseError::Fault(error)) => return Err(error),
        };
        let syntax = match self.syntax(size, tree.as_mut()) {
            Ok(Some(syntax)) => syntax,
            Ok(None) => {
                drop(tree);
                drop(buffer);
                if let Err(fault) = authorize(host, &mut memory) {
                    return Err(fault.widen());
                }
                return Ok(Err(rejection));
            }
            Err(fault) => return Err(fault.widen()),
        };
        if host
            .compilation_depth_limit()
            .is_some_and(|limit| syntax.peak_frames > limit)
        {
            // Parsing reclaimed the tree's entire storage reservation.
            // Rejection releases it and must still honor a revoked grant.
            drop(tree);
            drop(buffer);
            authorize(host, &mut memory).map_err(Fault::widen)?;
            return Ok(Err(Rejection::Depth));
        }
        let code = match pin!(syntax.input.lower()).await {
            Ok(code) => code,
            Err(fault) => return Err(fault),
        };
        let tree_bytes = syntax.tree_bytes;
        // Close the lowering loan, keeping its slots until the image is
        // covered by the reservation in case their destructor unwinds.
        let tree = tree.map(Parsed::detach);
        if let Err(fault) = memory.reclaim_storage(code.byte_len()) {
            return Err(fault.widen());
        }
        drop(tree);
        if let Err(fault) = memory.shrink(tree_bytes) {
            return Err(fault.widen());
        }
        drop(buffer);
        self.publish(host, memory, size, code, entry)
    }

    // Finish lowering before taking space on the native stack for an
    // owned image and its reservation. The budget remains borrowed.
    fn publish<'b, H, T>(
        self,
        host: &H,
        mut memory: Reservation<'b>,
        size: Size,
        code: Program<H::BytecodeBuffer>,
        entry: T,
    ) -> Compilation<'b, H::BytecodeBuffer, H::CodeError, T>
    where
        H: DynamicCompiler,
    {
        self.finish(host, &mut memory, size, &code)
            .map_err(Fault::widen)?;
        let image = code.with_reservation(memory).map_err(Fault::widen)?;
        Ok(Ok(Compiled { image, entry }))
    }

    async fn measure(
        self,
        host: &(impl Cancellation + StringCompilationHost),
        budget: &mut Budget,
    ) -> Result<Option<Size>, Fault<Infallible>> {
        authorize(host, budget)?;
        let Some(mut size) = pin!(self.encode(host, budget, SourceEncoding::Utf8, None)).await?
        else {
            authorize(host, budget)?;
            return Ok(None);
        };
        if size.encoding == SourceEncoding::Surrogates {
            // Real private-use scalars before the first surrogate also need
            // escaping. Recount the whole framed source with that fixed mode.
            size = pin!(self.encode(host, budget, size.encoding, None))
                .await?
                .ok_or(Fault::InvalidState)?;
        }
        budget
            .projected(host, Resource::ParseWork, size.len)
            .map_err(Stop::fault)?;
        u32::try_from(size.len).map_err(|_| Fault::Overflow)?;
        Ok(Some(size))
    }

    async fn write<'s>(
        self,
        host: &impl Cancellation,
        budget: &mut Budget,
        size: Size,
        bytes: &'s mut [u8],
    ) -> Result<SourceText<'s>, Fault<Infallible>> {
        if bytes.len() != size.len
            || pin!(self.encode(host, budget, size.encoding, Some(bytes))).await? != Some(size)
        {
            return Err(Fault::Capacity);
        }
        let text = core::str::from_utf8(bytes).map_err(|_| Fault::InvalidState)?;
        Ok(size.encoding.text(text))
    }

    // Lower only the checked borrow, with the goal of the generated source.
    fn syntax<'n, H>(
        self,
        size: Size,
        tree: Option<&'n mut Parsed<'_, '_, H>>,
    ) -> Result<Option<Syntax<'n, H>>, Fault<Infallible>>
    where
        H: ParseHost,
    {
        let Some(tree) = tree else {
            return Ok(None);
        };
        let tree_bytes = tree.storage_bytes();
        let peak_frames = tree.peak_frames();
        let input = tree.input()?;
        let nodes = input.nodes();
        let root = nodes.last().ok_or(Fault::InvalidState)?;
        if let Self::Function(FunctionSource { kind, .. }) = self
            && !size.framed(nodes, root, kind)
        {
            return Ok(None);
        }
        Ok(Some(Syntax {
            tree_bytes,
            peak_frames,
            input,
        }))
    }

    // Release the dropped source's charge. Validate a constructor's entry
    // before the final permission and cancellation checks.
    fn finish(
        self,
        host: &(impl Cancellation + StringCompilationHost),
        memory: &mut Reservation<'_>,
        size: Size,
        code: &Program<impl AsRef<[u8]>>,
    ) -> Result<(), Fault<Infallible>> {
        memory.shrink(size.len)?;
        if let Self::Function(FunctionSource { kind, .. }) = self {
            let function = code
                .function(FunctionSource::ENTRY)
                .ok_or(Fault::InvalidState)?;
            if function.kind != kind.metadata().2
                || function.source_start != 0
                || usize::try_from(function.source_end).ok() != Some(size.len)
            {
                return Err(Fault::InvalidState);
            }
        }
        authorize(host, memory)?;
        Ok(())
    }

    // A Script or eval has one original guest string. The constructor
    // wrapper joins several arguments and has no such string to index.
    fn grammar_error<H>(
        self,
        host: &H,
        budget: &mut Budget,
        text: SourceText<'_>,
        offset: usize,
        cause: GrammarSyntax,
    ) -> Result<Rejection, Fault<Infallible>>
    where
        H: Cancellation,
    {
        if let GrammarSyntax::EscapedKeyword { bytes } = cause
            && matches!(self, Self::Text(_))
        {
            // Escaped spellings of ASCII keywords consist of ASCII
            // characters. Only the prefix needs conversion to code units.
            let prefix = text.spelling.get(..offset).ok_or(Fault::InvalidState)?;
            let mut start = 0u32;
            for _ in text.encoding.text(prefix).units() {
                budget
                    .spend(host, Resource::ParseWork, 1)
                    .map_err(Stop::fault)?;
                start = start.checked_add(1).ok_or(Fault::Overflow)?;
            }
            return Ok(Rejection::EscapedKeyword {
                start,
                length: bytes,
            });
        }
        Ok(Rejection::Syntax(Some(SyntaxCause::Grammar(cause))))
    }

    // Measure and write using the same primitive spellings and separators.
    // Any effectful coercion must have finished in the VM before either pass.
    async fn encode<H>(
        self,
        host: &H,
        budget: &mut Budget,
        encoding: SourceEncoding,
        output: Option<&mut [u8]>,
    ) -> Result<Option<Size>, Fault<Infallible>>
    where
        H: Cancellation,
    {
        let mut writer = Writer {
            output,
            len: 0,
            encoding,
        };
        let mut parameters_end = 0;
        match self {
            Self::Text(Source::Script(units) | Source::Eval { units, .. }) => {
                pin!(writer.units(host, budget, units)).await?
            }
            Self::Function(FunctionSource {
                kind,
                strings,
                args,
            }) => {
                writer.append(kind.metadata().0)?;
                writer.append(b" anonymous(")?;
                let (body, params) = if let Some((body, params)) = args.split_last() {
                    (Some(*body), params)
                } else {
                    (None, &[][..])
                };
                let mut comma = false;
                for &value in params {
                    pin!(budget.fuel(host, 1)).await.map_err(Stop::fault)?;
                    let Some(text) = Text::new(value)? else {
                        return Ok(None);
                    };
                    if comma {
                        writer.append(b",")?;
                    }
                    comma = true;
                    pin!(writer.units(host, budget, text.units(strings)?)).await?;
                }
                writer.append(b"\n)")?;
                parameters_end = writer.len;
                writer.append(b" {\n")?;
                if let Some(body) = body {
                    pin!(budget.fuel(host, 1)).await.map_err(Stop::fault)?;
                    let Some(text) = Text::new(body)? else {
                        return Ok(None);
                    };
                    pin!(writer.units(host, budget, text.units(strings)?)).await?;
                }
                writer.append(b"\n}")?;
            }
        }
        Ok(Some(Size {
            encoding: writer.encoding,
            len: writer.len,
            parameters_end,
        }))
    }
}

pub struct Compiled<'b, B, T = Entry> {
    pub image: ReservedProgram<'b, B>,
    pub entry: T,
}

type Compilation<'b, B, E, T = Entry> = Result<Result<Compiled<'b, B, T>, Rejection>, Fault<E>>;

/// A catchable rejection of guest source. Host, policy and cancellation
/// failures leave compilation through the separate fault channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rejection {
    ArgumentType,
    Depth,
    EscapedKeyword { start: u32, length: u32 },
    Syntax(Option<SyntaxCause>),
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ArgumentType => f.write_str("invalid function argument"),
            Self::Depth => f.write_str("dynamic program exceeds the host's grammar depth limit"),
            Self::EscapedKeyword { length, .. } => {
                GrammarSyntax::EscapedKeyword { bytes: *length }.fmt(f)
            }
            Self::Syntax(None) => f.write_str("invalid dynamic source"),
            Self::Syntax(Some(cause)) => cause.fmt(f),
        }
    }
}

impl core::error::Error for Rejection {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::ArgumentType | Self::Depth | Self::EscapedKeyword { .. } | Self::Syntax(None) => {
                None
            }
            Self::Syntax(Some(cause)) => Some(cause.error()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    Script,
    Eval,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Constructor {
    Normal,
    Generator,
    Async,
    AsyncGenerator,
}

impl Constructor {
    const fn metadata(self) -> (&'static [u8], Kind, FunctionKind) {
        match self {
            Self::Normal => (b"function", Kind::FunctionDeclaration, FunctionKind::Normal),
            Self::Generator => (
                b"function*",
                Kind::GeneratorDeclaration,
                FunctionKind::Generator,
            ),
            Self::Async => (
                b"async function",
                Kind::AsyncFunctionDeclaration,
                FunctionKind::Async,
            ),
            Self::AsyncGenerator => (
                b"async function*",
                Kind::AsyncGeneratorDeclaration,
                FunctionKind::AsyncGenerator,
            ),
        }
    }
}

struct Syntax<'a, H> {
    tree_bytes: usize,
    peak_frames: usize,
    input: jillclimb_parsed::Input<'a, H>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Size {
    encoding: SourceEncoding,
    len: usize,
    parameters_end: usize,
}

impl Size {
    // §20.2.1.1.1 requires parameters and body to parse independently.
    // Require the parser to have consumed the generated delimiters themselves,
    // so a comment, literal or early closing token cannot cross this boundary.
    fn framed(self, nodes: &[Node], root: &Node, kind: Constructor) -> bool {
        let get = |id: Option<jillclimb_parser::Id>| nodes.get(id?.index());
        let Some(function) = get(root.first_child) else {
            return false;
        };
        let Some(name) = get(function.first_child) else {
            return false;
        };
        let Some(params) = get(name.next) else {
            return false;
        };
        let Some(body) = get(params.next) else {
            return false;
        };
        function.kind == kind.metadata().1
            && function.next.is_none()
            && params.kind == Kind::Parameters
            && body.kind == Kind::Block
            && usize::try_from(params.span.end).ok() == Some(self.parameters_end)
            && usize::try_from(body.span.start).ok() == self.parameters_end.checked_add(1)
            && usize::try_from(body.span.end).ok() == Some(self.len)
    }
}

struct Writer<'a> {
    encoding: SourceEncoding,
    output: Option<&'a mut [u8]>,
    len: usize,
}

impl Writer<'_> {
    async fn units<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<(), Fault<Infallible>>
    where
        H: Cancellation,
    {
        let minimum = self.len.checked_add(units.len()).ok_or(Fault::Overflow)?;
        budget
            .projected(host, Resource::ParseWork, minimum)
            .map_err(Stop::fault)?;
        for ch in char::decode_utf16(units.iter().copied()) {
            pin!(budget.fuel(host, 1)).await.map_err(Stop::fault)?;
            match ch {
                Ok(scalar) if self.encoding.point(scalar).scalar().is_some() => {
                    self.append(scalar.encode_utf8(&mut [0; 4]).as_bytes())?;
                }
                Ok(scalar) => {
                    for &unit in scalar.encode_utf16(&mut [0; 2]).iter() {
                        self.surrogate(unit)?;
                    }
                }
                Err(lone) => {
                    self.encoding = SourceEncoding::Surrogates;
                    self.surrogate(lone.unpaired_surrogate())?;
                }
            }
        }
        Ok(())
    }

    fn surrogate(&mut self, unit: u16) -> Result<(), Fault<Infallible>> {
        let scalar = SourceEncoding::marker(unit).ok_or(Fault::InvalidState)?;
        self.append(scalar.encode_utf8(&mut [0; 4]).as_bytes())
    }

    fn append(&mut self, bytes: &[u8]) -> Result<(), Fault<Infallible>> {
        let end = self.len.checked_add(bytes.len()).ok_or(Fault::Overflow)?;
        if let Some(output) = &mut self.output {
            let part = output.get_mut(self.len..end).ok_or(Fault::Capacity)?;
            part.copy_from_slice(bytes);
        }
        self.len = end;
        Ok(())
    }
}
