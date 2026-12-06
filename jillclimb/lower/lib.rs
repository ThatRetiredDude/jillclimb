//! Nonrecursive lowering from a flat syntax tree to a verified program.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{
    BinaryOp, Builder, CodeHost, CompileOptions, Constant, Goal, Instruction, Layout, Program,
    Register, UnaryOp,
};
use lower_core::{Pass, Slot, Task};
use policy::{Budget, Fault, Resource};
use syntax::{Kind, Node};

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
    step: Task,
}

impl Default for LowerFrame {
    fn default() -> Self {
        Self {
            dst: COMPLETION,
            step: Task::Finish,
        }
    }
}

impl Slot<Task> for LowerFrame {
    fn make(dst: Register, step: Task) -> Self {
        Self { dst, step }
    }
    fn extract(self) -> Option<(Register, Task)> {
        Some((self.dst, self.step))
    }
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
    let bytes = slots
        .checked_mul(size_of::<LowerFrame>())
        .ok_or(Fault::Overflow)?;
    let mut memory = budget.reserve(host, Resource::MemoryBytes, bytes)?;
    let mut frames = {
        let mut pending = memory.reserve(host, Resource::HostOperations, 1)?;
        let allocation = host.lower_frames(slots).await;
        pending.check(host)?;
        allocation.map_err(Fault::Host)?
    };
    if frames.as_ref().len() != slots || frames.as_mut().len() != slots {
        return Err(Fault::Capacity);
    }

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
            Task::Emit(instruction) => {
                pass.emit(instruction)?;
            }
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
    let token = pass.token(node)?;
    let first = || node.first_child.ok_or(Fault::InvalidState);
    if node.kind == Kind::Block {
        if let Some(id) = node.first_child {
            pass.push(dst, Task::Statements(id))?;
        }
        return Ok(());
    }
    if node.kind == Kind::Empty {
        return Ok(());
    }
    if matches!(node.kind, Kind::ExpressionStatement | Kind::Group) {
        return pass.push(dst, Task::Node(first()?));
    }
    if node.kind == Kind::Number {
        let value = if pass.sizing() {
            0.0
        } else {
            number(token.as_bytes(), || pass.charge(1))?
        };
        return pass.load(dst, Constant::Number(value));
    }
    if node.kind == Kind::Null {
        return pass.load(dst, Constant::Null);
    }
    if node.kind == Kind::Boolean {
        return match token {
            "true" => pass.load(dst, Constant::Boolean(true)),
            "false" => pass.load(dst, Constant::Boolean(false)),
            _ => Err(Fault::InvalidState),
        };
    }
    if node.kind == Kind::Unary {
        let op = match token {
            "+" => UnaryOp::Plus,
            "-" => UnaryOp::Minus,
            "!" => UnaryOp::Not,
            "~" => UnaryOp::BitNot,
            "void" => UnaryOp::Void,
            _ => return Err(Fault::Unsupported),
        };
        pass.push(dst, Task::Emit(Instruction::Unary { dst, op, src: dst }))?;
        return pass.push(dst, Task::Node(first()?));
    }
    if node.kind == Kind::Binary {
        let op = match token {
            "+" => BinaryOp::Add,
            "-" => BinaryOp::Subtract,
            "*" => BinaryOp::Multiply,
            "/" => BinaryOp::Divide,
            "%" => BinaryOp::Remainder,
            _ => return Err(Fault::Unsupported),
        };
        let left = first()?;
        let id = pass.node(left)?.next.ok_or(Fault::InvalidState)?;
        let right = pass.after(dst)?;
        pass.push(
            dst,
            Task::Emit(Instruction::Binary {
                dst,
                op,
                left: dst,
                right,
            }),
        )?;
        pass.push(right, Task::Node(id))?;
        return pass.push(dst, Task::Node(left));
    }
    // TODO(anp) lower additional syntax as its runtime operations land.
    Err(Fault::Unsupported)
}

/// The scanner validates separators and excludes legacy numerals in strict code.
fn number<E>(
    token: &[u8],
    mut charge: impl FnMut() -> Result<(), Fault<E>>,
) -> Result<f64, Fault<E>> {
    let (digits, radix) = match token {
        [b'0', b'x' | b'X', digits @ ..] => (digits, 16),
        [b'0', b'b' | b'B', digits @ ..] => (digits, 2),
        [b'0', b'o' | b'O', digits @ ..] => (digits, 8),
        [b'0', b'0'..=b'7', rest @ ..] => {
            let mut radix = 8;
            for digit in rest {
                charge()?;
                if !matches!(digit, b'0'..=b'7') {
                    radix = 10;
                    break;
                }
            }
            (token, radix)
        }
        _ => (token, 10),
    };
    number_parse::literal(digits, radix, charge)?.ok_or(Fault::InvalidState)
}
