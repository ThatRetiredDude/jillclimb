//! Nonrecursive lowering from a flat syntax tree to a verified program.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::pin::pin;

use jillclimb_bytecode::{
    AssemblyLayout, Builder, CodeHost, CompileOptions, Constant, Instruction, Program, Register,
};
use jillclimb_lower_binding::Scope;
use jillclimb_lower_core::{Emitter, Pass, Slot, Task};
use jillclimb_lower_function::{InferredName, Name};
use jillclimb_lower_ref::ResultUse;
use jillclimb_policy::{Budget, Fault};
use jillclimb_syntax::{Id, Kind, Legacy, Node};
use jillclimb_utf16::SourceText;

pub use jillclimb_lower_core::SourceSite;

/// Each lowering crate owns its steps. Store the destination in the same
/// variant so wide aligned steps do not add padding to every frame.
macro_rules! steps {
    ($( $kind:ident($step:ty) ),+ $(,)?) => {
        #[derive(Clone,Copy)]
        enum Step {
            $( $kind(Register, $step), )+
        }

        $(
            impl Slot<$step> for LowerFrame {
                fn make(dst:Register, step:$step) -> Self {
                    Self(Step::$kind(dst, step))
                }
                fn select(&mut self)->Option<(Register,&mut $step)> {
                    if let Step::$kind(dst, step) = &mut self.0 {
                        Some((*dst, step))
                    } else {
                        None
                    }
                }
            }
        )+
    };
}

const COMPLETION: Register = Register(0);

/// Scratch buffers must expose the same initialized slots through both views.
pub trait LowerHost: Sync {
    type Error: Error + Send + 'static;
    type LowerFrames: AsRef<[LowerFrame]> + AsMut<[LowerFrame]> + Send;

    fn lower_frames(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::LowerFrames, Self::Error>> + Send;
}

/// Lowering selects temporary tasks separately from bytecode and verifier storage.
pub trait LowerAccess: CodeHost {
    type Lowering: LowerHost<Error: Into<Self::CodeError>>;

    fn lowering_provider(&self) -> &Self::Lowering;
}

impl<H> LowerAccess for H
where
    H: CodeHost + LowerHost,
    H::Error: Into<H::CodeError>,
{
    type Lowering = H;

    fn lowering_provider(&self) -> &H {
        self
    }
}

/// One suspended operation on the lowering stack.
#[derive(Clone, Copy)]
pub struct LowerFrame(Step);

impl jillclimb_lower_core::Frame for LowerFrame {
    fn scope_exit(self) -> Option<jillclimb_lower_core::ScopeExit> {
        match self.0 {
            Step::Core(_, Task::Leave(exit)) => Some(exit),
            Step::Class(_, step) => step.scope_exit(),
            Step::Core(..)
            | Step::Expression(..)
            | Step::Function(..)
            | Step::Literal(..)
            | Step::Pattern(..)
            | Step::Reference(..)
            | Step::Statement(..)
            | Step::Try(..)
            | Step::Member(..) => None,
        }
    }
}

impl Default for LowerFrame {
    fn default() -> Self {
        Self::make(COMPLETION, Task::Finish)
    }
}

steps! {
    Core(Task),
    Class(jillclimb_lower_class::Step),
    Expression(jillclimb_lower_expr::Step),
    Function(jillclimb_lower_function::Step),
    Literal(jillclimb_lower_literal::Step),
    Pattern(jillclimb_lower_pattern::Step),
    Reference(jillclimb_lower_ref::Step),
    Statement(jillclimb_lower_stmt::Step),
    Try(jillclimb_lower_try::Step),
    Member(jillclimb_lower_member::Step),
}

/// Lower the parser's postorder tree. The program retains no syntax nodes.
pub async fn lower<'s, H>(
    host: &H,
    budget: &mut Budget,
    source: impl Into<SourceText<'s>> + Send,
    options: CompileOptions,
    nodes: &[Node],
) -> Result<Program<H::BytecodeBuffer>, Fault<H::CodeError>>
where
    H: LowerAccess,
{
    let (program, _) = pin!(lower_with_sites(host, budget, source, options, nodes, None)).await?;
    Ok(program)
}

/// Return the number of sites visited, including sites that did not fit in the buffer.
pub async fn lower_with_sites<'s, H>(
    host: &H,
    budget: &mut Budget,
    source: impl Into<SourceText<'s>> + Send,
    options: CompileOptions,
    nodes: &[Node],
    sites: Option<&mut [SourceSite]>,
) -> Result<(Program<H::BytecodeBuffer>, usize), Fault<H::CodeError>>
where
    H: LowerAccess,
{
    let tree = pin!(jillclimb_lower_core::Postorder::read(
        host,
        budget,
        source.into(),
        options,
        nodes
    ))
    .await
    .map_err(Fault::widen)?;
    let slots = nodes.len();
    let (mut storage, mut memory) =
        pin!(budget.storage(host, slots, || host.lowering_provider().lower_frames(slots)))
            .await
            .map_err(|fault| fault.map_host(Into::into))?;
    // Keep one checked view across both passes and the intervening host call.
    let frames = storage.as_mut();
    if let Err(stop) = memory.poll(host) {
        return Err(stop.fault());
    }
    if frames.len() != slots {
        return Err(Fault::Capacity);
    }

    let mut sizing = Pass::<Builder<H, &mut [u8]>, _>::new(host, &mut memory, tree, frames, None);
    start(&mut sizing).map_err(Fault::widen)?;
    let (layout, sections) = pin!(sizing.run(resume)).await.map_err(Fault::widen)?;
    let mut needed = 0;
    let staged = pin!(Builder::assemble(
        host,
        AssemblyLayout::current(&mut memory, layout),
        tree.source(),
        tree.options(),
        sections,
        async |budget, builder| {
            let mut emission =
                Pass::new(host, budget, tree, frames, Some(builder)).with_sites(sites, &mut needed);
            start(&mut emission).map_err(Fault::widen)?;
            pin!(emission.run(resume)).await.map_err(Fault::widen)?;
            Ok::<_, Fault<H::CodeError>>(())
        },
    ))
    .await?;
    // Host destructors may unwind or cancel after successful verification.
    drop(storage);
    Ok((staged.finish()?, needed))
}

/// Both passes operate on reserved storage. Widen their faults at the
/// boundary where a storage request can return a host error.
fn start<W>(pass: &mut Pass<'_, W, LowerFrame>) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
{
    let root = pass.root();
    pass.push(COMPLETION, Task::Finish)?;
    let scope = if root.kind == Kind::Module {
        Scope::Module
    } else {
        Scope::Script
    };
    scope.start(pass, COMPLETION, *root)
}

// Keep setup and the core-task scratch off the native stack while a
// specialized lowering step runs inside a guest Function constructor.
fn resume<W>(
    pass: &mut Pass<'_, W, LowerFrame>,
    LowerFrame(step): LowerFrame,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
{
    match step {
        Step::Class(dst, step) => jillclimb_lower_class::resume(pass, dst, step),
        Step::Member(dst, step) => jillclimb_lower_member::resume(pass, dst, step),
        Step::Statement(dst, step) => jillclimb_lower_stmt::resume(pass, dst, step),
        Step::Try(dst, step) => jillclimb_lower_try::resume(pass, dst, step),
        Step::Expression(dst, step) => jillclimb_lower_expr::resume(pass, dst, step),
        Step::Function(dst, step) => jillclimb_lower_function::resume(pass, dst, step),
        Step::Literal(dst, step) => jillclimb_lower_literal::resume(pass, dst, step),
        Step::Pattern(dst, step) => jillclimb_lower_pattern::resume(pass, dst, step),
        Step::Reference(dst, step) => step.resume(pass, dst),
        Step::Core(dst, task) => task_step(pass, dst, task),
    }
}

fn task_step<W>(
    pass: &mut Pass<'_, W, LowerFrame>,
    dst: Register,
    task: Task,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
{
    match task {
        Task::Finish => {
            if pass.root().kind == Kind::Module {
                pass.load(dst, Constant::Undefined)?;
            }
            pass.emit(Instruction::Return { src: dst })?;
        }
        Task::Statements(id, mut resources) => {
            // The lexical names already exist. Calls preceding
            // the first using can still be tail calls (§15.10.2).
            let dst = if resources == Some(id) {
                resources = None;
                jillclimb_lower_try::resources(
                    pass,
                    dst,
                    jillclimb_lower_try::Resources::Statements(id),
                )?
            } else {
                dst
            };
            if let Some(next) = pass.node(id)?.next {
                pass.push(dst, Task::Statements(next, resources))?;
            }
            pass.push(dst, Task::Node(id))?;
        }
        Task::FunctionBody(id, parameter_expressions) => {
            let body = pass.take(id)?;
            Scope::Function {
                parameter_expressions,
            }
            .start(pass, dst, body)?;
        }
        Task::Named(id, name) => {
            named(pass, dst, id, InferredName::Fixed(name))?;
        }
        Task::Computed(id, key) => {
            named(pass, dst, id, InferredName::Computed(key))?;
        }
        Task::Node(id) | Task::Discard(id) => {
            let (id, result) = if matches!(task, Task::Discard(_)) {
                (pass.ungroup(id)?, ResultUse::Discard)
            } else {
                (id, ResultUse::Value)
            };
            let node = pass.take(id)?;
            if node.legacy == Legacy::Overridden {
                // The early checks cover all definitions, but only
                // the last one creates a function (§10.2.11, §16.1.7).
                let start = usize::try_from(node.subtree_start).map_err(|_| Fault::Overflow)?;
                if start >= id.index() || !jillclimb_lower_function::is_declaration(node.kind) {
                    return Err(Fault::InvalidState);
                }
                for index in start..id.index() {
                    pass.charge(1)?;
                    pass.take(Id::new(index).ok_or(Fault::Overflow)?)?;
                }
            } else {
                definition(pass, dst, node, InferredName::Anonymous, result)?;
            }
        }
        Task::Patch(branch) => pass.patch(branch, pass.current())?,
        Task::Pattern(id, mode) => jillclimb_lower_pattern::start(pass, dst, id, mode)?,
        Task::Return => jillclimb_lower_stmt::return_value(pass, dst)?,
        Task::Leave(exit) => exit.emit(pass)?,
        Task::Throw(child) => pass.emit_at(child, Instruction::Throw { src: dst })?,
        Task::Emit(instruction) => {
            pass.emit(instruction)?;
        }
    }
    Ok(())
}

/// Parentheses preserve name inference. A compound expression consumes the
/// name here without passing it on to any nested function or class.
fn named<W>(
    pass: &mut Pass<'_, W, LowerFrame>,
    dst: Register,
    id: Id,
    name: InferredName,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
{
    let id = pass.ungroup(id)?;
    let node = pass.take(id)?;
    definition(pass, dst, node, name, ResultUse::Value)
}

fn definition<W>(
    pass: &mut Pass<'_, W, LowerFrame>,
    dst: Register,
    node: Node,
    name: InferredName,
    result: ResultUse,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
{
    if matches!(node.kind, Kind::ClassDeclaration | Kind::ClassExpression) {
        return jillclimb_lower_class::start(pass, dst, node, name);
    }
    if jillclimb_lower_function::is_declaration(node.kind) {
        return jillclimb_lower_binding::evaluate_function(pass, dst, node);
    }
    if node.kind.is_function() {
        return jillclimb_lower_function::start(pass, dst, node, Name::Inferred(name));
    }
    if matches!(
        node.kind,
        Kind::Assignment | Kind::PrefixUpdate | Kind::PostfixUpdate
    ) {
        return jillclimb_lower_ref::start(pass, dst, node, result);
    }
    visit(pass, dst, node)
}

fn visit<W>(
    pass: &mut Pass<'_, W, LowerFrame>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
{
    if node.kind == Kind::Block {
        return Scope::Block.start(pass, dst, node);
    }
    // TODO(anp) Retain static import phases when the module linker supports them.
    if matches!(node.kind, Kind::SourceImport | Kind::DeferredImport) {
        return Err(Fault::Unsupported);
    }
    if matches!(
        node.kind,
        Kind::Import
            | Kind::Export
            | Kind::StarExport
            | Kind::ExportDeclaration
            | Kind::ExportDefault
    ) {
        return jillclimb_lower_module::item(pass, dst, node);
    }
    if node.kind == Kind::Return {
        pass.push(dst, Task::Return)?;
        return if let Some(value) = node.first_child {
            if jillclimb_lower_expr::async_generator(pass, node)? {
                pass.push(dst, Task::Emit(Instruction::Await { dst, src: dst }))?;
            }
            pass.push(dst, Task::Node(value))
        } else {
            pass.load(dst, Constant::Undefined)
        };
    }
    if node.kind == Kind::This {
        pass.emit(Instruction::This { dst })?;
        return Ok(());
    }
    if node.kind == Kind::ImportMeta {
        pass.emit(Instruction::ImportMeta { dst })?;
        return Ok(());
    }
    if node.kind == Kind::NewTarget {
        pass.emit(Instruction::NewTarget { dst })?;
        return Ok(());
    }
    if node.kind == Kind::Try {
        return jillclimb_lower_try::start(pass, dst, node);
    }
    if matches!(
        node.kind,
        Kind::Let | Kind::Var | Kind::Const | Kind::Using | Kind::AwaitUsing
    ) {
        return pass.push(
            dst,
            Task::Statements(node.first_child.ok_or(Fault::InvalidState)?, None),
        );
    }
    if node.kind == Kind::Binding {
        return jillclimb_lower_binding::initialize(pass, dst, node);
    }
    if matches!(node.kind, Kind::Array | Kind::Object) {
        return jillclimb_lower_literal::start(pass, dst, node);
    }
    if matches!(node.kind, Kind::Empty | Kind::Debugger) {
        return Ok(());
    }
    if matches!(node.kind, Kind::ExpressionStatement | Kind::Throw) {
        let child = node.first_child.ok_or(Fault::InvalidState)?;
        if node.kind == Kind::Throw {
            pass.push(dst, Task::Throw(child))?;
        } else if pass.in_function() {
            return pass.push(dst, Task::Discard(child));
        }
        return pass.push(dst, Task::Node(child));
    }
    if matches!(
        node.kind,
        Kind::If
            | Kind::With
            | Kind::While
            | Kind::DoWhile
            | Kind::For
            | Kind::ForIn
            | Kind::ForOf
            | Kind::ForAwaitOf
            | Kind::Label
            | Kind::Break
            | Kind::Continue
            | Kind::Switch
    ) {
        return jillclimb_lower_stmt::start(pass, dst, node);
    }
    if matches!(
        node.kind,
        Kind::Member | Kind::Call | Kind::New | Kind::Chain | Kind::Template | Kind::TaggedTemplate
    ) || (node.kind == Kind::Unary && pass.token(node)? == "delete")
    {
        return jillclimb_lower_member::start(pass, dst, node);
    }
    jillclimb_lower_expr::start(pass, dst, node)
}
