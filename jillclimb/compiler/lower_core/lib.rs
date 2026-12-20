//! Metered task stack and bytecode emission shared by syntax-specific lowering.
#![no_std]

use core::convert::Infallible;
use core::slice::IterMut;

use jillclimb_bigint::Error as BigIntError;
use jillclimb_errors::BytecodeError;
use jillclimb_patches::{PendingWrites, RecordWrites, Site};
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_records::{Limbs, Text};
use jillclimb_sections::{CompileOptions, Goal, Layout, Sections};
use jillclimb_syntax::{Id, Kind, Node, Span};
use jillclimb_utf16::SourceText;

pub use jillclimb_patches::Forward;
pub use jillclimb_records::{
    BinaryOp, CallKind, Condition, Constant, ConstantId, Cursor, Declaration, Function, FunctionId,
    FunctionKind, ImportPhase, Instruction, MethodKind, ModuleEntry, ObjectCheck,
    PrivateMethodKind, Register, Target, UnaryOp,
};

/// Sizing and emission use checked writes to already reserved storage.
/// The signal supplies cancellation only. Neither pass can allocate or
/// finalize an executable, or select a host service.
pub trait Emitter:
    RecordWrites<Host: Cancellation> + PendingWrites<Error = Fault<Infallible>>
{
}

impl<W> Emitter for W where
    W: RecordWrites<Host: Cancellation> + PendingWrites<Error = Fault<Infallible>>
{
}

/// Normal completion, handler depth and abrupt exits must agree on the
/// scopes carried by a suspended operation.
pub trait Frame: Copy {
    fn scope_exit(self) -> Option<ScopeExit>;
}

/// Each language construct can extend the compiler's task stack with its own steps.
pub trait Slot<T>: Frame {
    fn make(dst: Register, step: T) -> Self;
    fn select(&mut self) -> Option<(Register, &mut T)>;
}

/// A single immutable host view for both lowering passes. The links form
/// one tree with contiguous subtrees in postorder. Grammar-specific roles
/// still have to be checked by the lowering steps.
#[derive(Clone, Copy)]
pub struct Postorder<'a> {
    root: &'a Node,
    children: &'a [Node],
    source: SourceText<'a>,
    options: CompileOptions,
}

impl<'a> Postorder<'a> {
    pub async fn read(
        host: &impl Cancellation,
        budget: &mut Budget,
        source: SourceText<'a>,
        options: CompileOptions,
        nodes: &'a [Node],
    ) -> Result<Self, Fault<Infallible>> {
        let (root, children) = nodes.split_last().ok_or(Fault::InvalidState)?;
        if !matches!(
            (root.kind, options.goal),
            (Kind::Script, Goal::Script | Goal::Eval) | (Kind::Module, Goal::Module)
        ) || root.parent.is_some()
            || root.next.is_some()
            || root.subtree_start != 0
        {
            return Err(Fault::InvalidState);
        }

        // Each first child starts at its parent's left edge. Siblings
        // tile the rest of that interval, ending just before the parent.
        // Leaves cover themselves, so the root covers every node once.
        for index in 0..nodes.len() {
            let node = nodes.get(index).ok_or(Fault::InvalidState)?;
            if index < children.len() {
                budget.guest_step(host).await.map_err(Stop::fault)?;
                budget
                    .spend(host, Resource::CompileWork, 1)
                    .map_err(Stop::fault)?;
                let parent = node.parent.ok_or(Fault::InvalidState)?.index();
                if parent <= index || parent >= nodes.len() {
                    return Err(Fault::InvalidState);
                }
                let end = index.checked_add(1).ok_or(Fault::Overflow)?;
                if let Some(next) = node.next {
                    let sibling = nodes.get(next.index()).ok_or(Fault::InvalidState)?;
                    if next.index() < end
                        || next.index() >= parent
                        || sibling.parent != node.parent
                        || usize::try_from(sibling.subtree_start).ok() != Some(end)
                    {
                        return Err(Fault::InvalidState);
                    }
                } else if end != parent {
                    return Err(Fault::InvalidState);
                }
            }
            if let Some(first) = node.first_child {
                let child = nodes.get(first.index()).ok_or(Fault::InvalidState)?;
                if first.index() >= index
                    || child.parent.map(Id::index) != Some(index)
                    || child.subtree_start != node.subtree_start
                {
                    return Err(Fault::InvalidState);
                }
            } else if usize::try_from(node.subtree_start).ok() != Some(index) {
                return Err(Fault::InvalidState);
            }
        }

        Ok(Self {
            root,
            children,
            source,
            options,
        })
    }

    pub const fn source(self) -> SourceText<'a> {
        self.source
    }

    pub const fn options(self) -> CompileOptions {
        self.options
    }
}

/// Location of one explicit call, construction or throw in a compiled program.
#[derive(Clone, Copy, Debug, Default)]
pub struct SourceSite {
    /// Ordinal in the program's instruction stream.
    pub instruction: u32,
    /// Zero-based UTF-8 byte offset in the original source.
    pub offset: u32,
}

struct Sites<'a> {
    slots: IterMut<'a, SourceSite>,
    needed: &'a mut usize,
}

/// The sizing pass performs the same traversal as emission, without a builder.
pub struct Pass<'a, W: Emitter, F: Slot<Task>> {
    host: &'a W::Host,
    budget: &'a mut Budget,
    tree: Postorder<'a>,
    remaining: usize,
    frames: &'a mut [F],
    depth: usize,
    layout: Layout,
    sections: Sections,
    completed: u32,
    function_registers: Option<u32>,
    active_cursors: u32,
    reserved_cursors: u32,
    builder: Option<&'a mut W>,
    sites: Option<Sites<'a>>,
}

impl<'a, W: Emitter, F: Slot<Task>> Pass<'a, W, F> {
    pub fn new(
        host: &'a W::Host,
        budget: &'a mut Budget,
        tree: Postorder<'a>,
        frames: &'a mut [F],
        builder: Option<&'a mut W>,
    ) -> Self {
        Self {
            host,
            budget,
            tree,
            remaining: tree.children.len(),
            frames,
            depth: 0,
            sections: Sections::default(),
            completed: 0,
            function_registers: None,
            active_cursors: 0,
            reserved_cursors: 0,
            layout: Layout {
                registers: 1,
                ..Layout::default()
            },
            builder,
            sites: None,
        }
    }

    pub fn with_sites(
        mut self,
        slots: Option<&'a mut [SourceSite]>,
        needed: &'a mut usize,
    ) -> Self {
        self.sites = slots.map(|slots| Sites {
            slots: slots.iter_mut(),
            needed,
        });
        self
    }

    const fn finish(self) -> Result<(Layout, Sections), Fault<Infallible>> {
        if self.remaining != 0 || self.depth != 0 || self.completed != self.sections.functions {
            return Err(Fault::InvalidState);
        }
        Ok((self.layout, self.sections))
    }

    pub const fn sizing(&self) -> bool {
        self.builder.is_none()
    }

    /// A statement's normal completion can be returned by a script or eval.
    /// A function returns only via an explicit return or its implicit epilogue.
    pub const fn in_function(&self) -> bool {
        self.function_registers.is_some()
    }

    pub fn charge(&mut self, amount: usize) -> Result<(), Fault<Infallible>> {
        self.budget
            .spend(self.host, Resource::CompileWork, amount)
            .map_err(Stop::fault)
    }

    pub const fn root(&self) -> &'a Node {
        self.tree.root
    }

    pub fn node(&self, id: Id) -> Result<Node, Fault<Infallible>> {
        self.tree
            .children
            .get(id.index())
            .copied()
            .ok_or(Fault::InvalidState)
    }

    pub fn regexp_literal(
        &self,
        node: Node,
    ) -> Result<jillclimb_regexp_text::Literal<'a>, Fault<Infallible>> {
        jillclimb_regexp_text::Literal::read(self.source_token(node)?).ok_or(Fault::InvalidState)
    }

    fn source_token(&self, node: Node) -> Result<SourceText<'a>, Fault<Infallible>> {
        Ok(self.tree.source.encoding.text(self.token(node)?))
    }

    pub fn token(&self, node: Node) -> Result<&'a str, Fault<Infallible>> {
        node.token
            .text(self.tree.source.spelling)
            .ok_or(Fault::InvalidState)
    }

    /// Consume a node. The node count bounds traversal even with unlimited quotas.
    pub fn take(&mut self, id: Id) -> Result<Node, Fault<Infallible>> {
        self.remaining = self.remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
        let node = self.node(id)?;
        self.charge(self.token(node)?.len())?;
        Ok(node)
    }

    /// Parentheses preserve references. Leave the enclosed node unconsumed.
    pub fn ungroup(&mut self, mut id: Id) -> Result<Id, Fault<Infallible>> {
        while self.node(id)?.kind == Kind::Group {
            self.charge(1)?;
            id = self.take(id)?.first_child.ok_or(Fault::InvalidState)?;
        }
        Ok(id)
    }

    /// Inspect a labelled statement during declaration instantiation.
    /// The statement compiler consumes the labels later.
    pub fn unlabel(&mut self, mut node: Node) -> Result<Node, Fault<Infallible>> {
        while node.kind == Kind::Label {
            self.charge(1)?;
            let label = self.node(node.first_child.ok_or(Fault::InvalidState)?)?;
            node = self.node(label.next.ok_or(Fault::InvalidState)?)?;
        }
        Ok(node)
    }

    pub fn push<T>(&mut self, dst: Register, step: T) -> Result<(), Fault<Infallible>>
    where
        F: Slot<T>,
    {
        let queue = usize::try_from(self.sections.functions).map_err(|_| Fault::Overflow)?;
        if self.depth.checked_add(queue).ok_or(Fault::Overflow)? >= self.frames.len() {
            return Err(Fault::InvalidState);
        }
        let slot = self.frames.get_mut(self.depth).ok_or(Fault::InvalidState)?;
        *slot = F::make(dst, step);
        self.depth = self.depth.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    /// Only the driver can pop frames. A resumed operation may schedule
    /// more work, but cannot consume another operation's continuation.
    /// Checked by `//tests/suites/lower:postorder_clients`.
    pub async fn run(
        mut self,
        resume: impl Fn(&mut Self, F) -> Result<(), Fault<Infallible>>,
    ) -> Result<(Layout, Sections), Fault<Infallible>> {
        loop {
            self.budget
                .guest_step(self.host)
                .await
                .map_err(Stop::fault)?;
            let Some(frame) = self.pop()? else {
                return self.finish();
            };
            resume(&mut self, frame)?;
        }
    }

    fn pop(&mut self) -> Result<Option<F>, Fault<Infallible>> {
        let index = if let Some(top) = self.depth.checked_sub(1) {
            self.depth = top;
            top
        } else {
            if self.function_registers.is_some() || self.active_cursors != 0 {
                return Err(Fault::InvalidState);
            }
            if self.completed == self.sections.functions {
                return Ok(None);
            }
            self.function_registers = Some(1);
            self.reserved_cursors = 0;
            self.deferred_index(self.completed)?
        };
        self.charge(1)?;
        Ok(Some(*self.frames.get(index).ok_or(Fault::InvalidState)?))
    }

    /// Enqueue function bodies from the opposite end of the stack. Draining
    /// them in ID order after the current region keeps instruction ranges
    /// disjoint even for nested functions.
    pub fn defer<T>(&mut self, dst: Register, step: T) -> Result<FunctionId, Fault<Infallible>>
    where
        F: Slot<T>,
    {
        let id = self.sections.functions;
        let index = self.deferred_index(id)?;
        if index < self.depth {
            return Err(Fault::InvalidState);
        }
        let slot = self.frames.get_mut(index).ok_or(Fault::InvalidState)?;
        *slot = F::make(dst, step);
        self.sections.functions = id.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(FunctionId(id))
    }

    pub fn module_entry(&mut self, entry: ModuleEntry) -> Result<(), Fault<Infallible>> {
        self.charge(1)?;
        self.sections.module_entries = self
            .sections
            .module_entries
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if let Some(builder) = &mut self.builder {
            builder.write_module_entry(entry)?;
        }
        Ok(())
    }

    pub fn end_function(&mut self, mut function: Function) -> Result<(), Fault<Infallible>> {
        if self.depth != 0 {
            return Err(Fault::InvalidState);
        }
        function.registers = self.function_registers.take().ok_or(Fault::InvalidState)?;
        if let Some(builder) = &mut self.builder {
            builder.write_function(function)?;
        }
        self.completed = self.completed.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn deferred_index(&self, index: u32) -> Result<usize, Fault<Infallible>> {
        let id = usize::try_from(index).map_err(|_| Fault::Overflow)?;
        self.frames
            .len()
            .checked_sub(id)
            .and_then(|n| n.checked_sub(1))
            .ok_or(Fault::InvalidState)
    }

    pub const fn depth(&self) -> usize {
        self.depth
    }

    /// Issue the scope exit at the instruction which creates the environment.
    pub fn enter_scope(&mut self, entry: ScopeEntry) -> Result<ScopeExit, Fault<Infallible>> {
        self.emit(match entry {
            ScopeEntry::Lexical => Instruction::EnterScope,
            ScopeEntry::Catch => Instruction::EnterCatchScope,
            ScopeEntry::With(object) => Instruction::EnterWith { object },
            ScopeEntry::ParameterBody => Instruction::EnterBody {
                parameter_expressions: true,
            },
        })?;
        Ok(ScopeExit(()))
    }

    /// Each active lexical scope has one pending exit on the task stack.
    pub fn scopes(&mut self) -> Result<u32, Fault<Infallible>> {
        let mut scopes = 0u32;
        for index in 0..self.depth() {
            if self.frame(index)?.scope_exit().is_some() {
                scopes = scopes.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        Ok(scopes)
    }

    pub fn frame(&mut self, index: usize) -> Result<F, Fault<Infallible>> {
        self.charge(1)?;
        if index >= self.depth {
            return Err(Fault::InvalidState);
        }
        self.frames.get(index).copied().ok_or(Fault::InvalidState)
    }

    /// Expose only the step of this frame for editing. Neither the
    /// destination nor the frame kind can change. Work on a copy so the
    /// editor can emit instructions while it links a pending exit.
    pub fn edit<R>(
        &mut self,
        index: usize,
        apply: impl FnOnce(&mut Self, FrameEdit<'_, F>) -> Result<R, Fault<Infallible>>,
    ) -> Result<R, Fault<Infallible>> {
        let mut frame = self.frame(index)?;
        let result = apply(self, FrameEdit(&mut frame))?;
        *self.frames.get_mut(index).ok_or(Fault::InvalidState)? = frame;
        Ok(result)
    }

    /// Public registers grow up from zero. Private cursor indices grow
    /// down from the end of the frame, outside every expression's window.
    fn registers(&mut self) -> &mut u32 {
        self.function_registers
            .as_mut()
            .unwrap_or(&mut self.layout.registers)
    }

    /// An expression may clobber its destination and higher public registers.
    pub fn after(&mut self, dst: Register) -> Result<Register, Fault<Infallible>> {
        let reg = dst.0.checked_add(1).ok_or(Fault::Overflow)?;
        let count = reg
            .checked_add(1)
            .and_then(|n| n.checked_add(self.reserved_cursors))
            .ok_or(Fault::Overflow)?;
        let registers = self.registers();
        *registers = (*registers).max(count);
        Ok(Register(reg))
    }

    /// Enumerators and assignment references share the private frame suffix.
    pub fn begin_cursor(&mut self) -> Result<Cursor, Fault<Infallible>> {
        let cursor = Cursor(self.active_cursors);
        let end = self.active_cursors.checked_add(1).ok_or(Fault::Overflow)?;
        if end > self.reserved_cursors {
            let registers = self.registers();
            *registers = registers.checked_add(1).ok_or(Fault::Overflow)?;
            self.reserved_cursors = end;
        }
        self.active_cursors = end;
        Ok(cursor)
    }

    pub fn end_cursor(&mut self) -> Result<(), Fault<Infallible>> {
        self.active_cursors = self
            .active_cursors
            .checked_sub(1)
            .ok_or(Fault::InvalidState)?;
        Ok(())
    }

    /// Retain the original binding across getter calls, initializers and
    /// suspension. Its matching write ends the slot's compile-time lifetime.
    pub fn resolve(&mut self, name: ConstantId) -> Result<Cursor, Fault<Infallible>> {
        // Name and base occupy a verified pair. Neither slot aliases a
        // public register or an active enumeration.
        let dst = self.begin_cursor()?;
        self.begin_cursor()?;
        self.emit(Instruction::ResolveName { dst, name })?;
        Ok(dst)
    }

    /// A callee load can end the lifetime without emitting a write.
    pub fn end_reference(&mut self, reference: Cursor) -> Result<(), Fault<Infallible>> {
        if self.active_cursors.checked_sub(2) != Some(reference.0) {
            return Err(Fault::InvalidState);
        }
        self.active_cursors = reference.0;
        Ok(())
    }

    pub const fn current(&self) -> Target {
        Target(self.layout.instructions)
    }

    /// Strict programs already require strict reads at every site. Keeping
    /// their selectors zero preserves the packed identity of reloaded modules.
    pub const fn strict_read(&self, site: bool) -> bool {
        site && !self.tree.options.strict && !matches!(self.tree.options.goal, Goal::Module)
    }

    /// Append in instruction order so an embedder can look up a PC by binary
    /// search. Once the buffer fills, counting sites needs no syntax reads.
    pub fn emit_at(&mut self, id: Id, instruction: Instruction) -> Result<(), Fault<Infallible>> {
        let pc = self.emit(instruction)?;
        if let Some(sites) = &mut self.sites {
            *sites.needed = sites.needed.checked_add(1).ok_or(Fault::Overflow)?;
            let slot = sites.slots.next();
            self.charge(1)?;
            if let Some(slot) = slot {
                *slot = SourceSite {
                    instruction: pc.0,
                    offset: self.expression_site(id)?,
                };
            }
        }
        Ok(())
    }

    fn expression_site(&mut self, id: Id) -> Result<u32, Fault<Infallible>> {
        let node = self.node(id)?;
        if matches!(node.kind, Kind::Call | Kind::OptionalCall) {
            return Ok(node.token.start);
        }
        if !matches!(node.kind, Kind::TaggedTemplate | Kind::New) {
            return Ok(node.span.start);
        }
        let callee = self.node(node.first_child.ok_or(Fault::InvalidState)?)?;
        if node.kind == Kind::TaggedTemplate {
            let template = self.node(callee.next.ok_or(Fault::InvalidState)?)?;
            return Ok(template.span.start);
        }

        // A New node's token is the keyword. Its argument list, if present,
        // starts at the first token after the callee, past any comments.
        let start = callee.span.end;
        if start == node.span.end {
            return Ok(node.token.start);
        }
        let end = match callee.next {
            Some(arg) => self.node(arg)?.span.start,
            None => node.span.end,
        };
        let Some(gap) = (Span { start, end }).text(self.tree.source.spelling) else {
            return Ok(node.token.start);
        };
        self.charge(gap.len())?;
        if let Ok(token) = jillclimb_lexer::Lexer::new(gap, false).scan(jillclimb_lexer::Goal::Div)
            && token.raw == "("
            && let Ok(delta) = u32::try_from(token.start)
            && let Some(offset) = start.checked_add(delta)
        {
            return Ok(offset);
        }
        Ok(node.token.start)
    }

    pub fn emit(&mut self, instruction: Instruction) -> Result<Target, Fault<Infallible>> {
        if let Instruction::PutResolved { reference, .. } = instruction {
            self.end_reference(reference)?;
        }
        let target = self.current();
        self.layout.instructions = self
            .layout
            .instructions
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if let Some(builder) = &mut self.builder {
            builder.write_instruction(instruction)?;
        }
        Ok(target)
    }

    /// Sizing reserves the same ordinal but has no image to write.
    fn reserve(&mut self, edge: Forward) -> Result<Option<Site>, Fault<Infallible>> {
        let Some(next) = self.layout.instructions.checked_add(1) else {
            return Err(Fault::Overflow);
        };
        let site = match &mut self.builder {
            Some(builder) => Some(Site::open(*builder, edge)?),
            None => None,
        };
        self.layout.instructions = next;
        Ok(site)
    }

    pub fn forward(&mut self, edge: Forward) -> Result<Pending, Fault<Infallible>> {
        let site = self.reserve(edge)?;
        Ok(Pending { site, edge })
    }

    pub fn jump(&mut self) -> Result<Jump, Fault<Infallible>> {
        let target = self.current();
        let site = self.reserve(Forward::Jump)?;
        Ok(Jump { target, site })
    }

    pub fn exhausted(&mut self, test: Register) -> Result<Exhausted, Fault<Infallible>> {
        let site = self.reserve(Exhausted::branch(test))?;
        Ok(Exhausted { test, site })
    }

    pub fn handler(&mut self, dst: Register, scopes: u32) -> Result<Handler, Fault<Infallible>> {
        let site = self.reserve(Forward::Handler { dst, scopes })?;
        Ok(Handler { site, dst, scopes })
    }

    pub fn patch(&mut self, from: impl Into<Pending>, to: Target) -> Result<(), Fault<Infallible>> {
        let Pending { site, edge } = from.into();
        match (&mut self.builder, site) {
            (Some(builder), Some(site)) => builder.resolve(site, edge, to),
            (None, None) => Ok(()),
            (Some(_), None) | (None, Some(_)) => Err(Fault::Bytecode(BytecodeError::ForeignPatch)),
        }
    }

    pub fn constant(&mut self, value: Constant) -> Result<ConstantId, Fault<Infallible>> {
        let constant = ConstantId(self.layout.constants);
        self.layout.constants = self
            .layout
            .constants
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if let Some(builder) = &mut self.builder {
            builder.write_constant(value)?;
        }
        Ok(constant)
    }

    /// Keep the source encoding attached to both cooked and raw values.
    pub fn literal(
        &mut self,
        node: Node,
    ) -> Result<jillclimb_literal::Token<'a>, Fault<Infallible>> {
        let text = self.source_token(node)?;
        self.charge(text.spelling.len())?;
        jillclimb_literal::scan(text).map_err(|_| Fault::InvalidState)
    }

    /// Decode identifier or string escapes during compilation.
    pub fn name(&mut self, node: Node) -> Result<ConstantId, Fault<Infallible>> {
        let raw = self.token(node)?;
        if node.kind == Kind::TemplatePart || raw.starts_with(['\'', '"']) {
            let scanned = self.literal(node)?;
            return self.string(scanned.cooked().ok_or(Fault::InvalidState)?);
        }
        self.charge(raw.len())?;
        let units = jillclimb_lexer::identifier_chars(raw).flat_map(|ch| {
            let mut pair = [0; 2];
            let len = ch.encode_utf16(&mut pair).len();
            pair.into_iter().take(len)
        });
        self.string(units)
    }

    pub fn string(
        &mut self,
        units: impl Iterator<Item = u16>,
    ) -> Result<ConstantId, Fault<Infallible>> {
        let start = self.sections.text_units;
        for unit in units {
            self.charge(1)?;
            self.sections.text_units = self
                .sections
                .text_units
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            if let Some(builder) = &mut self.builder {
                builder.write_unit(unit)?;
            }
        }
        let len = self
            .sections
            .text_units
            .checked_sub(start)
            .ok_or(Fault::InvalidState)?;
        self.constant(Constant::String(Text { start, len }))
    }

    pub fn load(&mut self, dst: Register, value: Constant) -> Result<(), Fault<Infallible>> {
        let constant = self.constant(value)?;
        self.emit(Instruction::LoadConstant { dst, constant })?;
        Ok(())
    }

    /// Decode directly into the bytecode pool. Each limb occupies two units.
    /// The sizing pass reserves a bound, and only emission converts digits.
    pub fn bigint(&mut self, token: &str) -> Result<ConstantId, Fault<Infallible>> {
        let capacity = u32::try_from(jillclimb_bigint_convert::parse_capacity(token.len()))
            .map_err(|_| Fault::Overflow)?;
        let start = self.sections.text_units;
        let units = capacity.checked_mul(2).ok_or(Fault::Overflow)?;
        self.sections.text_units = start.checked_add(units).ok_or(Fault::Overflow)?;
        let limbs = if let Some(builder) = &mut self.builder {
            let host = self.host;
            builder.write_limbs(host, self.budget, capacity, |bytes, mut work| {
                let mut tick = || work.step();
                match jillclimb_bigint_convert::encode_literal(token.as_bytes(), bytes, &mut tick) {
                    Ok(len) => Ok(len),
                    Err(BigIntError::Interrupted(stop)) => Err(stop.fault()),
                    Err(BigIntError::SizeOverflow) => Err(Fault::Overflow),
                    Err(BigIntError::Capacity) => Err(Fault::Capacity),
                    Err(
                        BigIntError::ZeroDivisor
                        | BigIntError::NegativeExponent
                        | BigIntError::InvalidSyntax,
                    ) => Err(Fault::InvalidState),
                }
            })?
        } else {
            Limbs { start, len: 0 }
        };
        self.constant(Constant::BigInt(limbs))
    }
}

/// Mutable access to a suspended operation, preserving its stack slot.
pub struct FrameEdit<'a, F>(&'a mut F);

impl<F: Frame> FrameEdit<'_, F> {
    pub fn scope_exit(&self) -> Option<ScopeExit> {
        self.0.scope_exit()
    }

    pub fn step<T>(&mut self) -> Option<(Register, &mut T)>
    where
        F: Slot<T>,
    {
        self.0.select()
    }
}

/// A site on the private lowering stack. Each pass starts at depth zero
/// and owns a single exclusive view of the stack until all steps complete.
#[derive(Clone, Copy, Debug)]
pub struct Pending {
    site: Option<Site>,
    edge: Forward,
}

/// A loop or finalizer uses its jump as a known destination in both passes.
#[derive(Clone, Copy, Debug)]
pub struct Jump {
    target: Target,
    site: Option<Site>,
}

impl Jump {
    pub const fn target(self) -> Target {
        self.target
    }
}

impl From<Jump> for Pending {
    fn from(jump: Jump) -> Self {
        Self {
            site: jump.site,
            edge: Forward::Jump,
        }
    }
}

/// A successful iterator step with a truthy done property bypasses close.
/// Retain only its test and patch site on the lowering stack.
#[derive(Clone, Copy, Debug)]
pub struct Exhausted {
    test: Register,
    site: Option<Site>,
}

impl Exhausted {
    const fn branch(test: Register) -> Forward {
        Forward::Branch {
            test,
            when: Condition::Truthy,
        }
    }
}

impl From<Exhausted> for Pending {
    fn from(done: Exhausted) -> Self {
        Self {
            site: done.site,
            edge: Exhausted::branch(done.test),
        }
    }
}

/// Destructuring also uses the handler's destination as a scratch register.
#[derive(Clone, Copy, Debug)]
pub struct Handler {
    site: Option<Site>,
    dst: Register,
    scopes: u32,
}

impl Handler {
    pub const fn dst(self) -> Register {
        self.dst
    }
}

impl From<Handler> for Pending {
    fn from(handler: Handler) -> Self {
        Self {
            site: handler.site,
            edge: Forward::Handler {
                dst: handler.dst,
                scopes: handler.scopes,
            },
        }
    }
}

#[derive(Clone, Copy)]
pub enum Task {
    Finish,
    Node(Id),
    /// Evaluate all effects of the expression without requiring its result.
    Discard(Id),
    FunctionBody(Id, bool),
    Named(Id, ConstantId),
    Computed(Id, Register),
    Pattern(Id, PatternMode),
    Return,
    /// Current item and the first resource declaration still to be reached.
    Statements(Id, Option<Id>),
    Leave(ScopeExit),
    Throw(Id),
    Emit(Instruction),
    Patch(Pending),
}

/// Destructuring either initializes a lexical binding or writes a reference.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum PatternMode {
    Initialize,
    Assign,
}

#[derive(Clone, Copy)]
pub enum ScopeEntry {
    Lexical,
    Catch,
    With(Register),
    ParameterBody,
}

/// A scope can have several abrupt exits in addition to its normal exit.
#[derive(Clone, Copy)]
#[must_use]
pub struct ScopeExit(());

impl ScopeExit {
    pub fn emit<W, F>(self, pass: &mut Pass<'_, W, F>) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        pass.emit(Instruction::LeaveScope)?;
        Ok(())
    }
}
