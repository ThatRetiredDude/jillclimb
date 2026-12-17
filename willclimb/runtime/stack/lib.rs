//! Flat guest operand, label and activation stacks. Guest calls never recurse.
#![no_std]
#![forbid(unsafe_code)]

use climb_credit::Resource;
use willclimb_memory::zero;
use willclimb_task::{Error, Host, List, Task, add, ix, sub};
use willclimb_types::{Block, EMPTY_BLOCK_TYPE, Func, Immediate, Instruction, opcode as op};
use willclimb_value::Value;
use willclimb_view::View;

const EMPTY_BLOCK_BYTES: usize = 2;

pub struct Stack<H: Host> {
    pub values: List<H, Value>,
    pub frames: List<H, Frame>,
    pub labels: List<H, Label>,
}

impl<H: Host> Stack<H> {
    pub fn new(host: &H) -> Self {
        Self {
            values: List::new(host),
            frames: List::new(host),
            labels: List::new(host),
        }
    }
    pub fn clear(&mut self) {
        self.values.truncate(0);
        self.frames.truncate(0);
        self.labels.truncate(0);
    }
    pub fn frame(&self) -> Result<Frame, Error> {
        self.frames
            .read()
            .last()
            .copied()
            .ok_or(Error::InvalidState)
    }
    pub fn jump(&mut self, pc: usize) -> Result<(), Error> {
        self.frames
            .write()
            .last_mut()
            .ok_or(Error::InvalidState)?
            .pc = pc;
        Ok(())
    }

    /// Keep only the results (or tail arguments) above the new base.
    pub async fn keep(
        &mut self,
        task: &mut Task<'_, H>,
        base: usize,
        n: usize,
    ) -> Result<(), Error> {
        let start = sub(self.values.count(), n)?;
        if base > start {
            return Err(Error::InvalidState);
        }
        if base != start {
            task.charge(n).await?;
            for i in 0..n {
                let v = self.values.get(add(start, i)?)?;
                *self.values.edit(add(base, i)?)? = v;
            }
            self.values.truncate(add(base, n)?);
        }
        Ok(())
    }
    pub async fn tail(&mut self, task: &mut Task<'_, H>, n: usize) -> Result<(), Error> {
        let f = self.frames.pop()?;
        self.labels.truncate(f.labels);
        self.keep(task, f.base, n).await
    }
    pub async fn call(
        &mut self,
        task: &mut Task<'_, H>,
        owner: usize,
        view: View<'_>,
        func: Func,
    ) -> Result<(), Error> {
        if task
            .bound(Resource::Frames, add(self.frames.count(), 1)?)
            .is_err()
        {
            return Err(Error::Exhaustion);
        }
        let (params, results) = view.signature(func.ty)?;
        let base = sub(self.values.count(), params.len())?;
        let frame = Frame {
            base,
            labels: self.labels.count(),
            owner,
            pc: func.body.ok_or(Error::InvalidState)?,
        };
        for local in view.locals(func.locals)? {
            let n = ix(local.count)?;
            task.charge(add(n, 1)?).await?;
            self.values.fill(task, n, zero(local.ty)).await?;
        }
        self.labels
            .push(
                task,
                Label {
                    base,
                    arity: results.len(),
                    branch: Destination::Return,
                    handler: None,
                },
            )
            .await?;
        self.frames.push(task, frame).await
    }
    pub async fn block(
        &mut self,
        task: &mut Task<'_, H>,
        view: View<'_>,
        pc: usize,
        ins: Instruction,
    ) -> Result<(), Error> {
        if ins.op == op::BLOCK
            && matches!(ins.arg, Immediate::Block(Block::Empty))
            && empty_block(view.bytes, ins.next)
        {
            return self.empty_blocks(task, &view, pc, ins.next).await;
        }
        let control = view.control(pc)?;
        let (block, handler) = if let Immediate::Block(b) = ins.arg {
            let handler = if ins.op == op::TRY {
                control.otherwise.map(Handler::Legacy)
            } else {
                None
            };
            (b, handler)
        } else if let Immediate::Try(b, start, count) = ins.arg {
            (b, Some(Handler::Table(start, count)))
        } else {
            return Err(Error::InvalidState);
        };
        let (params, results) = match block {
            Block::Empty => (0, 0),
            Block::Value(_) => (0, 1),
            Block::Type(i) => {
                let (p, r) = view.signature(i)?;
                (p.len(), r.len())
            }
        };
        if ins.op == op::IF && self.values.pop()?.i32()? == 0 {
            let next = if let Some(alt) = control.otherwise {
                add(alt, 1)?
            } else {
                control.end
            };
            self.jump(next)?;
        }
        let (branch, arity) = if ins.op == op::LOOP {
            (Destination::Loop(ins.next), params)
        } else {
            (Destination::Exit(add(control.end, 1)?), results)
        };
        let base = sub(self.values.count(), params)?;
        self.labels
            .push(
                task,
                Label {
                    base,
                    branch,
                    arity,
                    handler,
                },
            )
            .await
    }
    // A dense switch lowers to a br_table nested inside consecutive
    // empty-typed blocks. Their records are consecutive in byte order.
    // The dispatcher has charged the first opener and advanced to next.
    async fn empty_blocks(
        &mut self,
        task: &mut Task<'_, H>,
        view: &View<'_>,
        pc: usize,
        mut next: usize,
    ) -> Result<(), Error> {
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
                self.jump(next)?;
            }
            if self.labels.count() == self.labels.capacity() {
                self.labels.room(task, 1).await?;
            }
            self.labels.put(Label {
                base,
                branch: Destination::Exit(add(control.end, 1)?),
                arity: 0,
                handler: None,
            })?;
        }
        Ok(())
    }

    pub async fn end(&mut self, task: &mut Task<'_, H>) -> Result<(), Error> {
        if self.frame()?.labels == sub(self.labels.count(), 1)? {
            self.branch(task, 0).await
        } else {
            self.labels.pop()?;
            Ok(())
        }
    }
    pub async fn branch(&mut self, task: &mut Task<'_, H>, depth: usize) -> Result<(), Error> {
        let target = sub(sub(self.labels.count(), 1)?, depth)?;
        let label = self.labels.get(target)?;
        self.keep(task, label.base, label.arity).await?;
        match label.branch {
            Destination::Exit(pc) => {
                self.labels.truncate(target);
                self.jump(pc)
            }
            Destination::Loop(pc) => {
                self.labels.truncate(add(target, 1)?);
                self.jump(pc)
            }
            Destination::Return => {
                self.labels.truncate(target);
                self.frames.pop()?;
                Ok(())
            }
        }
    }
}
#[derive(Clone, Copy)]
pub struct Frame {
    pub pc: usize,
    pub base: usize,
    pub labels: usize,
    pub owner: usize,
}
#[derive(Clone, Copy)]
pub struct Label {
    pub handler: Option<Handler>,
    pub base: usize,
    arity: usize,
    branch: Destination,
}
#[derive(Clone, Copy)]
pub enum Handler {
    Table(usize, u32),
    Legacy(usize),
    Caught(usize),
}
#[derive(Clone, Copy)]
enum Destination {
    Exit(usize),
    Loop(usize),
    Return,
}

fn empty_block(bytes: &[u8], pc: usize) -> bool {
    matches!(bytes.get(pc..), Some([byte, EMPTY_BLOCK_TYPE, ..]) if op::single(*byte) == Some(op::BLOCK))
}
