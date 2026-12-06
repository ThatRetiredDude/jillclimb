//! Metered task stack and bytecode emission shared by syntax-specific lowering.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{
    Builder, CodeHost, Constant, ConstantId, Instruction, Layout, Register, Target, Text,
};
use policy::{Budget, Fault, Resource};
use syntax::{Id, Kind, Node};

/// Each language construct can extend the compiler's task stack with its own steps.
pub trait Slot<T>: Copy {
    fn make(dst: Register, step: T) -> Self;
    fn extract(self) -> Option<(Register, T)>;
}

/// The sizing pass performs the same traversal as emission, without a builder.
pub struct Pass<'a, H: CodeHost, F: Slot<Task>> {
    host: &'a H,
    budget: &'a mut Budget,
    source: &'a str,
    nodes: &'a [Node],
    remaining: usize,
    frames: &'a mut [F],
    depth: usize,
    layout: Layout,
    units: u32,
    builder: Option<&'a mut Builder<H::BytecodeBuffer>>,
}

impl<'a, H: CodeHost, F: Slot<Task>> Pass<'a, H, F> {
    pub fn new(
        host: &'a H,
        budget: &'a mut Budget,
        source: &'a str,
        nodes: &'a [Node],
        frames: &'a mut [F],
        builder: Option<&'a mut Builder<H::BytecodeBuffer>>,
    ) -> Self {
        Self {
            host,
            budget,
            source,
            nodes,
            remaining: nodes.len(),
            frames,
            depth: 0,
            units: 0,
            layout: Layout {
                registers: 1,
                ..Layout::default()
            },
            builder,
        }
    }

    pub const fn finish(self) -> Result<(Layout, u32), Fault<H::Error>> {
        if self.remaining != 0 || self.depth != 0 {
            return Err(Fault::InvalidState);
        }
        Ok((self.layout, self.units))
    }

    pub const fn sizing(&self) -> bool {
        self.builder.is_none()
    }

    pub fn charge(&mut self, amount: usize) -> Result<(), Fault<H::Error>> {
        self.budget.charge(self.host, Resource::CompileWork, amount)
    }

    pub fn node(&self, id: Id) -> Result<Node, Fault<H::Error>> {
        let node = self
            .nodes
            .get(id.index())
            .copied()
            .ok_or(Fault::InvalidState)?;
        if node.first_child.is_some_and(|child| child >= id)
            || node.parent.is_some_and(|parent| parent <= id)
            || node.next.is_some_and(|next| next <= id)
        {
            return Err(Fault::InvalidState);
        }
        if let Some(child) = node.first_child {
            let child = self.nodes.get(child.index()).ok_or(Fault::InvalidState)?;
            if child.parent != Some(id) {
                return Err(Fault::InvalidState);
            }
        }
        if let Some(next) = node.next {
            let sibling = self.nodes.get(next.index()).ok_or(Fault::InvalidState)?;
            if sibling.parent != node.parent {
                return Err(Fault::InvalidState);
            }
        }
        Ok(node)
    }

    pub fn token(&self, node: Node) -> Result<&'a str, Fault<H::Error>> {
        node.token.text(self.source).ok_or(Fault::InvalidState)
    }

    /// Consume a node. The node count bounds traversal even with unlimited quotas.
    pub fn take(&mut self, id: Id) -> Result<Node, Fault<H::Error>> {
        self.remaining = self.remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
        let node = self.node(id)?;
        self.charge(self.token(node)?.len())?;
        Ok(node)
    }

    /// Parentheses preserve references. Leave the enclosed node unconsumed.
    pub fn ungroup(&mut self, mut id: Id) -> Result<Id, Fault<H::Error>> {
        while self.node(id)?.kind == Kind::Group {
            self.charge(1)?;
            id = self.take(id)?.first_child.ok_or(Fault::InvalidState)?;
        }
        Ok(id)
    }

    pub fn push<T>(&mut self, dst: Register, step: T) -> Result<(), Fault<H::Error>>
    where
        F: Slot<T>,
    {
        let slot = self.frames.get_mut(self.depth).ok_or(Fault::InvalidState)?;
        *slot = F::make(dst, step);
        self.depth = self.depth.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    pub fn pop(&mut self) -> Result<Option<F>, Fault<H::Error>> {
        let Some(top) = self.depth.checked_sub(1) else {
            return Ok(None);
        };
        self.charge(1)?;
        self.depth = top;
        Ok(Some(*self.frames.get(top).ok_or(Fault::InvalidState)?))
    }

    pub const fn depth(&self) -> usize {
        self.depth
    }

    pub fn frame<T>(&mut self, index: usize) -> Result<Option<(Register, T)>, Fault<H::Error>>
    where
        F: Slot<T>,
    {
        self.charge(1)?;
        if index >= self.depth {
            return Err(Fault::InvalidState);
        }
        Ok(self.frames.get(index).ok_or(Fault::InvalidState)?.extract())
    }

    /// Update a pending continuation, for example to link a finally exit.
    pub fn replace<T>(
        &mut self,
        index: usize,
        dst: Register,
        step: T,
    ) -> Result<(), Fault<H::Error>>
    where
        F: Slot<T>,
    {
        if index >= self.depth {
            return Err(Fault::InvalidState);
        }
        let slot = self.frames.get_mut(index).ok_or(Fault::InvalidState)?;
        *slot = F::make(dst, step);
        Ok(())
    }

    /// An expression may clobber its destination and any higher register.
    pub fn after(&mut self, dst: Register) -> Result<Register, Fault<H::Error>> {
        let reg = dst.0.checked_add(1).ok_or(Fault::Overflow)?;
        self.layout.registers = self
            .layout
            .registers
            .max(reg.checked_add(1).ok_or(Fault::Overflow)?);
        Ok(Register(reg))
    }

    pub const fn current(&self) -> Target {
        Target(self.layout.instructions)
    }

    pub fn emit(&mut self, instruction: Instruction) -> Result<Target, Fault<H::Error>> {
        let target = self.current();
        self.layout.instructions = self
            .layout
            .instructions
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if let Some(builder) = &mut self.builder {
            builder.emit(instruction).ok_or(Fault::InvalidState)?;
        }
        Ok(target)
    }

    /// Patch a branch to an already known instruction boundary.
    pub fn patch(&mut self, from: Target, to: Target) -> Result<(), Fault<H::Error>> {
        if let Some(builder) = &mut self.builder {
            builder.patch(from, to).ok_or(Fault::InvalidState)?;
        }
        Ok(())
    }

    pub fn constant(&mut self, value: Constant) -> Result<ConstantId, Fault<H::Error>> {
        let constant = ConstantId(self.layout.constants);
        self.layout.constants = self
            .layout
            .constants
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if let Some(builder) = &mut self.builder {
            builder.constant(value).ok_or(Fault::InvalidState)?;
        }
        Ok(constant)
    }

    /// Decode identifier escapes once during compilation.
    pub fn name(&mut self, node: Node) -> Result<ConstantId, Fault<H::Error>> {
        let raw = self.token(node)?;
        self.charge(raw.len())?;
        let units = lexer::identifier_chars(raw).flat_map(|ch| {
            let mut pair = [0; 2];
            let len = ch.encode_utf16(&mut pair).len();
            pair.into_iter().take(len)
        });
        self.string(units)
    }

    pub fn string(
        &mut self,
        units: impl Iterator<Item = u16>,
    ) -> Result<ConstantId, Fault<H::Error>> {
        let start = self.units;
        for unit in units {
            self.charge(1)?;
            self.units = self.units.checked_add(1).ok_or(Fault::Overflow)?;
            if let Some(builder) = &mut self.builder {
                builder.unit(unit).ok_or(Fault::InvalidState)?;
            }
        }
        let len = self.units.checked_sub(start).ok_or(Fault::InvalidState)?;
        self.constant(Constant::String(Text { start, len }))
    }

    pub fn load(&mut self, dst: Register, value: Constant) -> Result<(), Fault<H::Error>> {
        let constant = self.constant(value)?;
        self.emit(Instruction::LoadConstant { dst, constant })?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Task {
    Finish,
    Node(Id),
    Named(Id, ConstantId),
    Abrupt(Exit),
    Statements(Id),
    Emit(Instruction),
    Patch(Target),
}

#[derive(Clone, Copy)]
pub enum Exit {
    Jump { destination: usize, target: Target },
    Return,
}
