//! Flat guest operand, label and activation stacks. Guest calls never recurse.
#![no_std]
#![forbid(unsafe_code)]

use climb_credit::Resource;
use willclimb_decode::{Reader, decode};
use willclimb_memory::zero;
use willclimb_task::{
    EmptyBuffers, Error, Frames, Host, Labels, Operands, Selector, Task, Transfer, add, ix, sub,
};
use willclimb_types::{Block, EMPTY_BLOCK_TYPE, Func, Immediate, Instruction, opcode as op};
use willclimb_value::ExceptionId;
use willclimb_view::View;

pub use willclimb_task::Frame;

const EMPTY_BLOCK_BYTES: usize = 2;

pub struct Stack<H: Host> {
    values: Operands<H>,
    frames: Frames<H>,
    labels: Labels<H, Label>,
}

impl<H: Host> Stack<H> {
    pub fn new(host: &H) -> Self {
        Self::empty(&EmptyBuffers::new(host))
    }

    pub fn empty(source: &EmptyBuffers<'_, H>) -> Self {
        Self {
            values: source.make(Operands::new),
            frames: source.make(Frames::new),
            labels: source.make(Labels::new),
        }
    }
    pub const fn values(&self) -> &willclimb_task::OperandView<H> {
        &self.values
    }
    pub const fn values_mut(&mut self) -> &mut willclimb_task::OperandView<H> {
        &mut self.values
    }
    pub fn clear(&mut self, task: &Task<'_, H>) -> Result<(), Error> {
        self.rewind(task, Boundary::EMPTY)?;
        Ok(())
    }
    /// Observe stops on both host loans before issuing an activation.
    pub fn frame(&self, task: &Task<'_, H>) -> Result<Frame, Error> {
        self.check_owner(task)?;
        let frame = self.frames.current();
        task.check()?;
        let frame = frame?;
        let label = self.labels.at(frame.labels);
        task.check()?;
        let label = label?;
        if let Destination::Return { depth, owner, .. } = label.branch
            && depth == self.frames.count()
            && owner == frame.owner
            && label.base == frame.base
        {
            Ok(frame)
        } else {
            Err(Error::InvalidState)
        }
    }
    pub fn jump(&mut self, task: &mut Task<'_, H>, pc: usize) -> Result<(), Error> {
        self.frames.cursor(task, self.frame(task)?)?.jump(pc)
    }

    // A function with no operands may still own live frames and labels.
    fn check_owner(&self, task: &Task<'_, H>) -> Result<(), Error> {
        self.frames.check_owner(task)?;
        self.labels.check_owner(task)?;
        self.values.check_owner(task)?;
        task.check()
    }

    /// Keep only the results (or tail arguments) above the new base.
    pub fn keep(
        &mut self,
        task: &mut Task<'_, H>,
        base: usize,
        n: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.values.keep(task, base, n)
    }
    pub async fn tail(&mut self, task: &mut Task<'_, H>, n: usize) -> Result<(), Error> {
        let f = self.frame(task)?;
        // Like a return, keep the activation live through a possible fuel wait.
        self.values
            .keep_after(task, f.base, n, |transfer| {
                Branch::Return.finish(&mut self.frames, &mut self.labels, transfer, f)
            })
            .await
    }
    pub async fn call(
        &mut self,
        task: &mut Task<'_, H>,
        owner: usize,
        view: View<'_>,
        func: Func,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        let depth = add(self.frames.count(), 1)?;
        if task.bound(Resource::Frames, depth).is_err() {
            return Err(Error::Exhaustion);
        }
        let (params, results) = view.signature(func.ty())?;
        let base = sub(self.values.count(), params.len())?;
        let (pc, locals) = func.body().ok_or(Error::InvalidState)?;
        let frame = Frame {
            base,
            labels: self.labels.count(),
            owner,
            pc: core::num::NonZeroUsize::new(pc).ok_or(Error::InvalidState)?,
        };
        let mut entry = willclimb_task::Activation::new(
            task,
            &mut self.values,
            &mut self.labels,
            &mut self.frames,
        )?;
        for local in view.locals(locals)? {
            entry.locals(ix(local.count)?, zero(local.ty)).await?;
        }
        entry
            .enter(
                frame,
                Label {
                    base,
                    branch: Destination::Return {
                        arity: narrow(results.len())?,
                        owner,
                        depth,
                    },
                },
            )
            .await
    }
    /// Charge one live instruction and any variable-length control vector,
    /// then advance the frame. Consume openers and direct branches here so that
    /// neither their paid operands nor their labels can move to another stack.
    pub async fn advance<'v, 'a>(
        &mut self,
        task: &mut Task<'_, H>,
        lookup: impl FnOnce(usize) -> Result<&'v View<'a>, Error>,
    ) -> Result<Option<Fetched>, Error>
    where
        'a: 'v,
    {
        let frame = self.frame(task)?;
        let mut cursor = self.frames.cursor(task, frame)?;
        cursor.charge(1).await?;
        let owner = frame.owner;
        let view = lookup(owner)?;
        let bytes = view.bytes;
        // Charge variable-length immediates before scanning their vectors.
        let mut header = Reader::at(bytes, frame.pc.get())?;
        let opcode = op::single(header.byte()?);
        if matches!(opcode, Some(op::BR_TABLE | op::TRY_TABLE)) {
            if opcode == Some(op::TRY_TABLE) {
                header.block()?;
            }
            cursor
                .charge(ix(Reader::new(header.remaining()).u32()?)?)
                .await?;
        }
        let ins = decode(bytes, frame.pc.get())?;

        // A taken transfer never needs the fallthrough PC. Publishing it
        // early would skip this instruction if its result move is abandoned.
        let depth = match (ins.op, ins.arg) {
            (op::BR, Immediate::U32(idx)) => Some(ix(idx)?),
            (op::RETURN, _) => Some(sub(sub(self.labels.count(), 1)?, frame.labels)?),
            (op::ELSE | op::CATCH | op::CATCH_ALL, _) => Some(0),
            _ => None,
        };
        if let Some(depth) = depth {
            if self.frame(task)? != frame {
                return Err(Error::InvalidState);
            }
            self.branch_from(task, frame, depth).await?;
            return Ok(None);
        }
        let (block, kind) = match (ins.op, ins.arg) {
            (op::BLOCK, Immediate::Block(block)) => (block, Open::Block),
            (op::LOOP, Immediate::Block(block)) => (block, Open::Loop),
            (op::IF, Immediate::Block(block)) => (block, Open::If),
            (op::TRY, Immediate::Block(block)) => (block, Open::Legacy),
            (op::TRY_TABLE, Immediate::Try(block, ..)) => (block, Open::Table(header.position())),
            (op::END | op::DELEGATE, _) => {
                self.end(task, frame, ins.next).await?;
                return Ok(None);
            }
            (op::BR_ON_NULL | op::BR_ON_NON_NULL, Immediate::U32(depth)) => {
                if self.frame(task)? != frame {
                    return Err(Error::InvalidState);
                }
                let selector = self.values.reference_selector(task)?;
                if selector.is_null() == (ins.op == op::BR_ON_NULL) {
                    Branch::select(&mut self.frames, &mut self.labels, frame, selector, depth)
                        .await?;
                } else {
                    selector.fallthrough(&mut self.frames, frame, ins.next)?;
                }
                return Ok(None);
            }
            (op::BR_IF, Immediate::U32(depth)) => {
                if self.frame(task)? != frame {
                    return Err(Error::InvalidState);
                }
                let selector = self.values.selector(task)?;
                if selector.index() == 0 {
                    selector.fallthrough(&mut self.frames, frame, ins.next)?;
                } else {
                    Branch::select(&mut self.frames, &mut self.labels, frame, selector, depth)
                        .await?;
                }
                return Ok(None);
            }
            (op::BR_TABLE, Immediate::List { start, count }) => {
                if self.frame(task)? != frame {
                    return Err(Error::InvalidState);
                }
                let selector = self.values.selector(task)?;
                let mut list = Reader::at(bytes, start)?;
                for _ in 0..selector.index().min(count.saturating_sub(1)) {
                    list.u32()?;
                }
                Branch::select(
                    &mut self.frames,
                    &mut self.labels,
                    frame,
                    selector,
                    list.u32()?,
                )
                .await?;
                return Ok(None);
            }
            _ => {
                cursor.jump(ins.next)?;
                return Ok(Some(Fetched { frame, ins }));
            }
        };
        self.block(task, view, frame, ins.next, block, kind).await?;
        Ok(None)
    }

    async fn block(
        &mut self,
        task: &mut Task<'_, H>,
        view: &View<'_>,
        frame: Frame,
        next: usize,
        block: Block,
        kind: Open,
    ) -> Result<(), Error> {
        if matches!(kind, Open::Block)
            && matches!(block, Block::Empty)
            && empty_block(view.bytes, next)
        {
            return self.empty_blocks(task, view, frame, next).await;
        }
        let control = view.control(frame.pc.get())?;
        let (params, results) = match block {
            Block::Empty => (0, 0),
            Block::Value(_) => (0, 1),
            Block::Type(i) => {
                let (p, r) = view.signature(i)?;
                (p.len(), r.len())
            }
        };
        let arity = narrow(results)?;
        let branch = match kind {
            Open::Loop => Destination::Loop(next, narrow(params)?),
            Open::Legacy => {
                let exit = add(control.end, 1)?;
                match control.otherwise {
                    Some(first) => Destination::Legacy { exit, first, arity },
                    None => Destination::Exit(exit, arity),
                }
            }
            Open::Table(start) => Destination::Table {
                exit: add(control.end, 1)?,
                start,
                arity,
            },
            Open::If | Open::Block => Destination::Exit(add(control.end, 1)?, arity),
        };
        let mut count = self.values.count();
        let alternate = if matches!(kind, Open::If) {
            count = sub(count, 1)?;
            let other = if let Some(alt) = control.otherwise {
                add(alt, 1)?
            } else {
                control.end
            };
            Some((&mut self.values, other))
        } else {
            None
        };
        let base = sub(count, params)?;
        self.frames
            .cursor(task, frame)?
            .open(&mut self.labels, Label { base, branch }, next, alternate)
            .await
    }
    // A dense switch lowers to a br_table nested inside consecutive
    // empty-typed blocks. Their records are consecutive in byte order.
    // The dispatcher has charged the first opener.
    async fn empty_blocks(
        &mut self,
        task: &mut Task<'_, H>,
        view: &View<'_>,
        mut frame: Frame,
        mut next: usize,
    ) -> Result<(), Error> {
        let pc = frame.pc.get();
        let first = view
            .controls
            .binary_search_by_key(&pc, |(at, _)| *at)
            .map_err(|_| Error::InvalidState)?;
        let controls = view.controls.get(first..).ok_or(Error::InvalidState)?;
        let base = self.values.count();
        for &(at, control) in controls {
            if at != pc {
                if at != next || !empty_block(view.bytes, at) {
                    break;
                }
                task.charge(1).await?;
                next = add(next, EMPTY_BLOCK_BYTES)?;
                frame.pc = core::num::NonZeroUsize::new(at).ok_or(Error::InvalidState)?;
            }
            let label = Label {
                base,
                branch: Destination::Exit(add(control.targets()?.end, 1)?, 0),
            };
            self.frames
                .cursor(task, frame)?
                .open(&mut self.labels, label, next, None)
                .await?;
        }
        Ok(())
    }

    /// Closing a block retires its label only on the checked jump.
    /// Closing a function instead takes its return without a fallthrough.
    async fn end(
        &mut self,
        task: &mut Task<'_, H>,
        frame: Frame,
        next: usize,
    ) -> Result<(), Error> {
        if self.frame(task)? != frame {
            return Err(Error::InvalidState);
        }
        let index = sub(self.labels.count(), 1)?;
        if frame.labels == index {
            self.branch_from(task, frame, 0).await
        } else {
            let cursor = self.frames.cursor(task, frame)?;
            cursor.close(&mut self.labels, index, next)
        }
    }

    pub async fn branch(&mut self, task: &mut Task<'_, H>, depth: usize) -> Result<(), Error> {
        self.branch_from(task, self.frame(task)?, depth).await
    }

    async fn branch_from(
        &mut self,
        task: &mut Task<'_, H>,
        frame: Frame,
        depth: usize,
    ) -> Result<(), Error> {
        let (index, label) = self.labels.target(depth)?;
        let (branch, arity) = label.resolve(index, frame)?;
        self.values
            .keep_after(task, label.base, ix(arity)?, |transfer| {
                branch.finish(&mut self.frames, &mut self.labels, transfer, frame)
            })
            .await
    }

    pub const fn frame_count(&self) -> usize {
        self.frames.count()
    }

    pub const fn label_count(&self) -> usize {
        self.labels.count()
    }

    pub const fn capacity(&self, kind: StackExtent) -> usize {
        match kind {
            StackExtent::Operands => self.values.capacity(),
            StackExtent::Frames => self.frames.capacity(),
            StackExtent::Labels => self.labels.capacity(),
        }
    }

    pub async fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
        kind: StackExtent,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        match kind {
            StackExtent::Operands => self.values.reserve(task, capacity).await,
            StackExtent::Frames => {
                let result = self.frames.reserve(task, capacity).await;
                self.values.bind_empty(&self.frames);
                result
            }
            StackExtent::Labels => {
                let result = self.labels.reserve(task, capacity).await;
                self.values.bind_empty(&self.labels);
                result
            }
        }
    }

    pub const fn boundary(&self) -> Boundary {
        Boundary {
            frames: self.frames.count(),
            labels: self.labels.count(),
            values: self.values.count(),
        }
    }

    pub fn rewind(&mut self, task: &Task<'_, H>, to: Boundary) -> Result<usize, Error> {
        self.values.rewind(
            task,
            to.values,
            (&mut self.frames, to.frames),
            (&mut self.labels, to.labels),
        )?;
        Ok(to.values)
    }

    /// Reserve callback results before discarding arguments or nested returns.
    /// The shortened boundary must never escape as another saved caller.
    pub async fn replace_arguments(
        &mut self,
        task: &mut Task<'_, H>,
        to: Boundary,
        start: usize,
        count: usize,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        if start > to.values || !self.boundary().contains(to) {
            return Err(Error::InvalidState);
        }
        self.values
            .replace_arguments(
                task,
                start,
                count,
                (&mut self.frames, to.frames),
                (&mut self.labels, to.labels),
            )
            .await
    }

    fn unwind_frame(&mut self, task: &Task<'_, H>) -> Result<(), Error> {
        let f = self.frame(task)?;
        self.frames
            .unwind(task, f, &mut self.labels, &mut self.values)
    }

    /// Pop exactly one label per metered unwind step. A return label
    /// retires its frame. Only a legacy try yields a replacement label.
    pub fn pop_handler<'s, 'h>(
        &'s mut self,
        task: &'s mut Task<'h, H>,
        id: ExceptionId,
    ) -> Result<Option<Handler<'s, 'h, H>>, Error> {
        self.check_owner(task)?;
        let (index, label) = self.labels.target(0)?;
        task.check()?;
        if matches!(label.branch, Destination::Return { .. }) {
            self.unwind_frame(task)?;
            return Ok(None);
        }
        self.labels.retire(task, index)?;
        task.check()?;
        Ok(match label.branch {
            Destination::Table { start, .. } => Some(Handler::Table(start)),
            Destination::Legacy { exit, first, arity } => Some(Handler::Legacy {
                first,
                caught: Caught {
                    task,
                    stack: self,
                    exit,
                    id,
                    base: label.base,
                    arity,
                },
            }),
            Destination::Caught { .. }
            | Destination::Exit(..)
            | Destination::Loop(..)
            | Destination::Return { .. } => None,
        })
    }

    /// Read the addressed catch without moving the point of unwinding.
    pub fn rethrow(&self, depth: usize) -> Result<ExceptionId, Error> {
        let (_, label) = self.labels.target(depth)?;
        match label.branch {
            Destination::Caught { id, .. } => Ok(id),
            Destination::Exit(..)
            | Destination::Loop(..)
            | Destination::Return { .. }
            | Destination::Table { .. }
            | Destination::Legacy { .. } => Err(Error::InvalidState),
        }
    }
}

/// Only a saved entry can supply all three limits to rewind a nested call.
#[derive(Clone, Copy)]
pub struct Boundary {
    frames: usize,
    labels: usize,
    values: usize,
}

impl Boundary {
    /// Top-level entry has no suspended caller to preserve.
    pub const EMPTY: Self = Self {
        frames: 0,
        labels: 0,
        values: 0,
    };

    pub const fn contains(self, caller: Self) -> bool {
        caller.values <= self.values && caller.frames <= self.frames && caller.labels <= self.labels
    }

    pub const fn values(self) -> usize {
        self.values
    }

    pub const fn frames(self) -> usize {
        self.frames
    }
}

/// The snapshot retains these capacities in order, starting with operands.
#[derive(Clone, Copy)]
pub enum StackExtent {
    Operands,
    Frames,
    Labels,
}

/// The paid instruction at the original frame position.
pub struct Fetched {
    frame: Frame,
    ins: Instruction,
}

impl Fetched {
    pub const fn frame(&self) -> Frame {
        self.frame
    }

    pub const fn instruction(&self) -> Instruction {
        self.ins
    }
}
enum Open {
    Block,
    Loop,
    If,
    Legacy,
    Table(usize),
}

/// A replacement label produced only by unwinding a legacy try. Consumed
/// once when entering its matching catch, dropped on delegation or mismatch.
pub struct Caught<'a, 'h, H: Host> {
    task: &'a mut Task<'h, H>,
    stack: &'a mut Stack<H>,
    exit: usize,
    id: ExceptionId,
    base: usize,
    arity: u32,
}

impl<H: Host> Caught<'_, '_, H> {
    /// Resolve a legacy tag under the payer of the popped handler.
    pub const fn task(&self) -> &Task<'_, H> {
        self.task
    }

    /// Inspect the next legacy arm on the same task that popped its handler.
    pub fn charge_arm(&mut self) -> impl Future<Output = Result<(), Error>> {
        self.task.charge(1)
    }

    /// Discard interrupted operands before the caller pushes the payload.
    pub fn enter(self) -> Result<(), Error> {
        self.task.check()?;
        self.stack.values.truncate(self.task, self.base)?;
        self.stack.labels.put_label(
            self.task,
            Label {
                base: self.base,
                branch: Destination::Caught {
                    arity: self.arity,
                    exit: self.exit,
                    id: self.id,
                },
            },
        )
    }

    /// Discard delegated labels from the same stack the handler left.
    pub fn delegate(self, depth: u32) -> Result<(), Error> {
        self.task.check()?;
        let limit = sub(self.stack.labels.count(), ix(depth)?)?;
        self.stack.labels.retire(self.task, limit)?;
        Ok(())
    }
}

/// Only a forward branch out of a try can have an exception handler.
#[derive(Clone, Copy)]
struct Label {
    base: usize,
    branch: Destination,
}

const _: [(); size_of::<Option<willclimb_task::Issued<Label>>>()] =
    [(); willclimb_task::Issued::<Label>::BYTES];

impl Label {
    /// A checked position must also belong to the current frame.
    fn resolve(self, index: usize, frame: Frame) -> Result<(Branch, u32), Error> {
        let (labels, pc, arity) = match self.branch {
            Destination::Return { arity, .. } => {
                if index != frame.labels || self.base != frame.base {
                    return Err(Error::InvalidState);
                }
                return Ok((Branch::Return, arity));
            }
            Destination::Exit(pc, arity)
            | Destination::Legacy {
                exit: pc, arity, ..
            }
            | Destination::Table {
                exit: pc, arity, ..
            }
            | Destination::Caught {
                exit: pc, arity, ..
            } => (index, pc, arity),
            Destination::Loop(pc, arity) => (add(index, 1)?, pc, arity),
        };
        if index <= frame.labels || self.base < frame.base {
            return Err(Error::InvalidState);
        }
        Ok((Branch::Jump { labels, pc }, arity))
    }
}

impl willclimb_task::BranchLabel for Label {}

enum Branch {
    Return,
    Jump { labels: usize, pc: usize },
}

impl Branch {
    async fn select<H, T>(
        frames: &mut Frames<H>,
        targets: &mut Labels<H, Label>,
        frame: Frame,
        selector: Selector<'_, '_, H, T>,
        depth: u32,
    ) -> Result<(), Error>
    where
        H: Host,
    {
        let (index, label) = targets.target(ix(depth)?)?;
        let (branch, arity) = label.resolve(index, frame)?;
        selector
            .keep_after(label.base, ix(arity)?, |transfer| {
                branch.finish(frames, targets, transfer, frame)
            })
            .await
    }

    fn finish<H>(
        self,
        frames: &mut Frames<H>,
        targets: &mut Labels<H, Label>,
        transfer: Transfer<'_, '_, H>,
        frame: Frame,
    ) -> Result<(), Error>
    where
        H: Host,
    {
        match self {
            Self::Jump { labels, pc } => transfer.jump(frames, frame, pc, targets, labels),
            Self::Return => transfer.leave(frames, frame, targets),
        }
    }
}

/// Wasm encodes signature lengths as u32. Keep the arity with the
/// destination and leave the catch count in the immutable instruction
/// to make room for the slot without increasing live bytes per label.
#[derive(Clone, Copy)]
enum Destination {
    Exit(usize, u32),
    Loop(usize, u32),
    Return {
        arity: u32,
        owner: usize,
        depth: usize,
    },
    Table {
        exit: usize,
        start: usize,
        arity: u32,
    },
    Legacy {
        exit: usize,
        first: usize,
        arity: u32,
    },
    Caught {
        exit: usize,
        id: ExceptionId,
        arity: u32,
    },
}

/// A legacy handler keeps its original branch destination and arity for
/// branches out of the catch, but cannot catch its own rethrows.
pub enum Handler<'a, 'h, H: Host> {
    Table(usize),
    Legacy {
        first: usize,
        caught: Caught<'a, 'h, H>,
    },
}

fn empty_block(bytes: &[u8], pc: usize) -> bool {
    matches!(bytes.get(pc..), Some([byte, EMPTY_BLOCK_TYPE, ..]) if op::single(*byte) == Some(op::BLOCK))
}

fn narrow(n: usize) -> Result<u32, Error> {
    u32::try_from(n).map_err(|_| Error::InvalidState)
}
