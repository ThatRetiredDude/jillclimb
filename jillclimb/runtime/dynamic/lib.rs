//! Guest-initiated compilation under the running realm's limits.
#![no_std]

use core::future::Future;
use core::pin::pin;

use jillclimb_bytecode::{CompileOptions, FunctionId, FunctionKind, Goal, Program};
use jillclimb_call::ErrorKind;
use jillclimb_coerce::Text;
use jillclimb_heap::Strings;
use jillclimb_lower::LowerHost;
use jillclimb_parser::{Kind, Node, ParseError, ParseHost};
use jillclimb_policy::{Budget, Capability, Fault, Host, Reservation, Resource};
use jillclimb_value::Value;

pub use jillclimb_parser::EvalScope;

/// Temporary source storage for eval and the function constructors.
/// `Host::allow_string_compilation` controls access to this operation.
pub trait DynamicHost: ParseHost + LowerHost {
    type SourceBuffer: AsRef<[u8]> + AsMut<[u8]> + Send;

    /// Decide whether to admit this generated UTF-8 source before allocating it.
    fn source_buffer(
        &self,
        bytes: usize,
    ) -> impl Future<Output = Result<Self::SourceBuffer, Self::Error>> + Send;
}

/// A host-requested Script, eval or `CreateDynamicFunction`. The last
/// constructor argument is the body. No arguments means an empty body.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    Script(&'a [u16]),
    Eval {
        units: &'a [u16],
        strict: bool,
        scope: EvalScope,
    },
    Function {
        kind: Constructor,
        strings: Strings<'a>,
        args: &'a [Value],
    },
}

impl Source<'_> {
    /// No fresh budget is created during guest execution. The returned
    /// reservation protects exactly the owned program until it is adopted.
    pub fn compile<'b, H>(
        self,
        host: &H,
        budget: &'b mut Budget,
    ) -> impl Future<Output = Compilation<'b, H::BytecodeBuffer, H::Error>>
    where
        H: DynamicHost,
    {
        self.compile_in(host, budget, |_, _| Ok(false))
    }

    /// Eval may inherit a private environment. Only spellings enter
    /// the compiler and bytecode. Execution resolves the actual identities.
    pub async fn compile_in<'b, H>(
        self,
        host: &H,
        budget: &'b mut Budget,
        private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<H::Error>>,
    ) -> Compilation<'b, H::BytecodeBuffer, H::Error>
    where
        H: DynamicHost,
    {
        check(host, budget)?;
        let Some(size) = self.encode(host, budget, None)? else {
            check(host, budget)?;
            return Ok(Err(ErrorKind::Type));
        };
        budget.check_charge(host, Resource::ParseWork, size.len)?;
        u32::try_from(size.len).map_err(|_| Fault::Overflow)?;
        let (mut buffer, mut memory) =
            pin!(budget.storage(host, size.len, || host.source_buffer(size.len))).await?;
        let bytes = buffer.as_mut();
        if bytes.len() != size.len || self.encode(host, &mut memory, Some(bytes))? != Some(size) {
            return Err(Fault::Capacity);
        }
        let source = core::str::from_utf8(bytes).map_err(|_| Fault::InvalidState)?;
        let (strict, scope) = match self {
            Self::Eval { strict, scope, .. } => (strict, scope),
            Self::Script(_) | Self::Function { .. } => (false, EvalScope::Global),
        };
        let before = memory.used(Resource::MemoryBytes);
        let eval = matches!(self, Self::Eval { .. });
        let parsed = pin!(jillclimb_parser::parse_eval(
            host,
            &mut memory,
            source,
            strict,
            scope,
            |budget, name| Ok(eval && private(budget, name)?)
        ))
        .await;
        let tree = match parsed {
            Ok(tree) => tree,
            Err(ParseError::Syntax(_) | ParseError::RegExp { .. }) => {
                drop(buffer);
                check(host, &mut memory)?;
                return Ok(Err(ErrorKind::Syntax));
            }
            Err(ParseError::Fault(error)) => return Err(error),
        };
        let tree_bytes = memory
            .used(Resource::MemoryBytes)
            .checked_sub(before)
            .ok_or(Fault::InvalidState)?;
        memory.reclaim_storage(tree_bytes)?;
        if tree.storage_bytes() != tree_bytes {
            return Err(Fault::Capacity);
        }
        let nodes = tree.nodes().ok_or(Fault::Capacity)?;
        let root = nodes.last().ok_or(Fault::InvalidState)?;
        if let Self::Function { kind, .. } = self
            && !size.framed(nodes, root, kind)
        {
            drop(tree);
            drop(buffer);
            check(host, &mut memory)?;
            return Ok(Err(ErrorKind::Syntax));
        }
        let options = if matches!(self, Self::Script(_)) {
            CompileOptions::default()
        } else {
            CompileOptions {
                goal: Goal::Eval,
                strict: root.strict,
            }
        };
        let code = pin!(jillclimb_lower::lower(
            host,
            &mut memory,
            source,
            options,
            nodes
        ))
        .await?;
        memory.reclaim_storage(code.byte_len())?;
        drop(tree);
        memory.shrink(tree_bytes)?;
        drop(buffer);
        memory.shrink(size.len)?;
        let entry = match self {
            Self::Script(_) => Entry::Script,
            Self::Eval { .. } => Entry::Eval,
            Self::Function { kind, .. } => {
                // Only the function is instantiated. Executing the surrounding
                // declaration would incorrectly bind "anonymous" in the realm.
                let id = FunctionId(0);
                let function = code.function(id).ok_or(Fault::InvalidState)?;
                if function.kind != kind.metadata().2
                    || function.source_start != 0
                    || usize::try_from(function.source_end).ok() != Some(size.len)
                {
                    return Err(Fault::InvalidState);
                }
                Entry::Function(id)
            }
        };
        check(host, &mut memory)?;
        Ok(Ok(Compiled {
            code,
            memory,
            entry,
        }))
    }

    // Measure and write using the same primitive spellings and separators.
    // Any effectful coercion must have finished in the VM before either pass.
    fn encode<H>(
        self,
        host: &H,
        budget: &mut Budget,
        output: Option<&mut [u8]>,
    ) -> Result<Option<Size>, Fault<H::Error>>
    where
        H: Host,
    {
        let mut writer = Writer { output, len: 0 };
        let mut parameters_end = 0;
        match self {
            Self::Script(units) | Self::Eval { units, .. } => writer.units(host, budget, units)?,
            Self::Function {
                kind,
                strings,
                args,
            } => {
                writer.append(kind.metadata().0)?;
                writer.append(b" anonymous(")?;
                let (body, params) = if let Some((body, params)) = args.split_last() {
                    (Some(*body), params)
                } else {
                    (None, &[][..])
                };
                for (index, &value) in params.iter().enumerate() {
                    budget.charge(host, Resource::Fuel, 1)?;
                    let Some(text) = Text::new(value)? else {
                        return Ok(None);
                    };
                    if index != 0 {
                        writer.append(b",")?;
                    }
                    writer.units(host, budget, text.units(strings)?)?;
                }
                writer.append(b"\n)")?;
                parameters_end = writer.len;
                writer.append(b" {\n")?;
                if let Some(body) = body {
                    budget.charge(host, Resource::Fuel, 1)?;
                    let Some(text) = Text::new(body)? else {
                        return Ok(None);
                    };
                    writer.units(host, budget, text.units(strings)?)?;
                }
                writer.append(b"\n}")?;
            }
        }
        Ok(Some(Size {
            len: writer.len,
            parameters_end,
        }))
    }
}

pub struct Compiled<'b, B> {
    pub code: Program<B>,
    pub memory: Reservation<'b>,
    pub entry: Entry,
}

type Compilation<'b, B, E> = Result<Result<Compiled<'b, B>, ErrorKind>, Fault<E>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    Script,
    Eval,
    Function(FunctionId),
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

#[derive(Clone, Copy, Eq, PartialEq)]
struct Size {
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
    output: Option<&'a mut [u8]>,
    len: usize,
}

impl Writer<'_> {
    fn units<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        units: &[u16],
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let minimum = self.len.checked_add(units.len()).ok_or(Fault::Overflow)?;
        budget.check_charge(host, Resource::ParseWork, minimum)?;
        for ch in char::decode_utf16(units.iter().copied()) {
            budget.charge(host, Resource::Fuel, 1)?;
            // TODO(anp) Preserve raw lone surrogates when the source format
            // can represent them. Replacement would change literals and eval.
            let ch = ch.map_err(|_| Fault::Unsupported)?;
            let mut utf8 = [0; 4];
            self.append(ch.encode_utf8(&mut utf8).as_bytes())?;
        }
        Ok(())
    }

    fn append<E>(&mut self, bytes: &[u8]) -> Result<(), Fault<E>> {
        let end = self.len.checked_add(bytes.len()).ok_or(Fault::Overflow)?;
        if let Some(output) = &mut self.output {
            let part = output.get_mut(self.len..end).ok_or(Fault::Capacity)?;
            part.copy_from_slice(bytes);
        }
        self.len = end;
        Ok(())
    }
}

/// Recheck both cancellation and the executing host's grant after suspension.
pub fn check<H>(host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
where
    H: DynamicHost,
{
    budget.check(host)?;
    if !host.allow_string_compilation() {
        return Err(Fault::MissingCapability(Capability::StringCompilation));
    }
    budget.check(host)
}
