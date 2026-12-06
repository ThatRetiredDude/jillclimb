//! Nonrecursive lowering from a flat syntax tree to a verified program.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{
    Builder, CodeHost, CompileOptions, Constant, Goal, Instruction, Layout, Program, Register,
};
use lower_core::{Pass, Slot, Task};
use policy::{Budget, Fault};
use syntax::{Kind, Node};

/// Keep the host stack opaque while each lowering crate owns its steps.
macro_rules! steps {
    ($( $kind:ident($step:ty) ),+ $(,)?) => {
        #[derive(Clone,Copy)]
        enum Step {
            $( $kind($step), )+
        }

        $(
            impl Slot<$step> for LowerFrame {
                fn make(dst:Register, step:$step) -> Self {
                    Self {dst,step:Step::$kind(step)}
                }
                fn extract(self)->Option<(Register,$step)> {
                    if let Step::$kind(step) = self.step {
                        Some((self.dst,step))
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
pub trait LowerHost: CodeHost {
    type LowerFrames: AsRef<[LowerFrame]> + AsMut<[LowerFrame]>;

    fn lower_frames(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::LowerFrames, Self::Error>>;
}

/// One suspended operation on the lowering stack.
#[derive(Clone, Copy)]
pub struct LowerFrame {
    dst: Register,
    step: Step,
}

impl Default for LowerFrame {
    fn default() -> Self {
        Self::make(COMPLETION, Task::Finish)
    }
}

steps! {
    Core(Task),
    Expression(lower_expr::Step),
    Statement(lower_stmt::Step),
}

/// Lower the parser's postorder tree. The program retains no syntax nodes.
pub async fn lower<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    options: CompileOptions,
    nodes: &[Node],
) -> Result<Program<H::BytecodeBuffer>, Fault<H::Error>>
where
    H: LowerHost,
{
    let (root, children) = nodes.split_last().ok_or(Fault::InvalidState)?;
    if !matches!(
        (root.kind, options.goal),
        (Kind::Script, Goal::Script) | (Kind::Module, Goal::Module)
    ) {
        return Err(Fault::InvalidState);
    }
    // Each suspended operation represents a distinct node in the tree.
    let slots = nodes.len();
    let (mut frames, mut memory) = budget
        .storage(host, slots, || host.lower_frames(slots))
        .await?;

    let layout = run(
        Pass::new(host, &mut memory, source, children, frames.as_mut(), None),
        root,
    )?;
    let (mut builder, mut code) = Builder::new(host, &mut memory, source, options, layout).await?;
    run(
        Pass::new(
            host,
            &mut code,
            source,
            children,
            frames.as_mut(),
            Some(&mut builder),
        ),
        root,
    )?;
    let program = builder.finish(host, &mut code)?;
    code.keep();
    Ok(program)
}

fn run<H>(mut pass: Pass<'_, H, LowerFrame>, root: &Node) -> Result<Layout, Fault<H::Error>>
where
    H: LowerHost,
{
    pass.push(COMPLETION, Task::Finish)?;
    if let Some(first) = root.first_child {
        pass.push(COMPLETION, Task::Statements(first))?;
    }
    while let Some(LowerFrame { dst, step }) = pass.pop()? {
        match step {
            Step::Statement(step) => lower_stmt::resume(&mut pass, dst, step)?,
            Step::Expression(step) => lower_expr::resume(&mut pass, dst, step)?,
            Step::Core(task) => match task {
                Task::Finish => {
                    if root.kind == Kind::Module {
                        pass.load(dst, Constant::Undefined)?;
                    }
                    pass.emit(Instruction::Return { src: dst })?;
                }
                Task::Statements(id) => {
                    if let Some(next) = pass.node(id)?.next {
                        pass.push(dst, Task::Statements(next))?;
                    }
                    pass.push(dst, Task::Node(id))?;
                }
                Task::Node(id) => {
                    let node = pass.take(id)?;
                    visit(&mut pass, dst, node)?;
                }
                Task::Patch(branch) => pass.patch(branch, pass.current())?,
                Task::Emit(instruction) => {
                    pass.emit(instruction)?;
                }
            },
        }
    }
    pass.finish()
}

fn visit<H>(
    pass: &mut Pass<'_, H, LowerFrame>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<H::Error>>
where
    H: LowerHost,
{
    if node.kind == Kind::Block {
        if let Some(id) = node.first_child {
            pass.push(dst, Task::Statements(id))?;
        }
        return Ok(());
    }
    if matches!(node.kind, Kind::Empty | Kind::Debugger) {
        return Ok(());
    }
    if matches!(node.kind, Kind::ExpressionStatement | Kind::Throw) {
        let child = node.first_child.ok_or(Fault::InvalidState)?;
        if node.kind == Kind::Throw {
            pass.push(dst, Task::Emit(Instruction::Throw { src: dst }))?;
        }
        return pass.push(dst, Task::Node(child));
    }
    if matches!(
        node.kind,
        Kind::If
            | Kind::While
            | Kind::DoWhile
            | Kind::For
            | Kind::Label
            | Kind::Break
            | Kind::Continue
            | Kind::Switch
    ) {
        return lower_stmt::start(pass, dst, node);
    }
    lower_expr::start(pass, dst, node)
}
