//! Core 3.0 validation with explicit operand and control stacks.
#![no_std]
#![forbid(unsafe_code)]

#[expect(
    clippy::inline_modules,
    reason = "only the stack can stamp and select a validation operand"
)]
mod operands {
    use core::num::NonZeroU32;

    use super::{Error, Funding, HeapType, Meter, Positioned, Slot, StackRows, Storage, ValType};

    macro_rules! operand_types {
        ($($number:ident = $scalar:literal),+; $($heap:ident = $reference:literal),+) => {
            const fn operand_parts(slot: Slot) -> (u32, u32) {
                match slot {
                    Slot::Unknown => (0, UNKNOWN),
                    Slot::Reference => (0, REFERENCE),
                    $(Slot::Value(ValType::$number) => (0, $scalar),)+
                    Slot::Value(ValType::Ref(ty)) => {
                        let flags = if ty.nullable { Placed::NULLABLE } else { 0 };
                        match ty.heap {
                            HeapType::Type(i) => (flags | Placed::TYPED, i),
                            $(HeapType::$heap => (flags, $reference),)+
                        }
                    }
                }
            }

            const fn operand_type(payload: u32, nullable: bool) -> Result<Slot, Error> {
                match payload {
                    UNKNOWN => Ok(Slot::Unknown),
                    REFERENCE => Ok(Slot::Reference),
                    $($scalar => Ok(Slot::Value(ValType::$number)),)+
                    $($reference =>
                        Ok(Slot::Value(ValType::reference(nullable, HeapType::$heap))),)+
                    _ => Err(Error::Capacity),
                }
            }
        };
    }

    const UNKNOWN: u32 = 0;
    const REFERENCE: u32 = 1;
    const _: [(); size_of::<Slot>()] = [(); size_of::<Option<Placed>>()];

    // A reused writable loan can permute other live cells without
    // changing the address or extent. Check the position before
    // admitting the selected operand, including non-popping reads.
    pub struct Stack<'h, H: Storage> {
        cells: StackRows<'h, H, Placed>,
    }

    impl<'h, H: Storage> Stack<'h, H> {
        pub(super) fn new(meter: &Meter<'h, H, impl Funding>) -> Result<Self, Error> {
            Ok(Self {
                cells: StackRows::new(meter)?,
            })
        }
        pub(super) const fn len(&self) -> usize {
            self.cells.rows.len()
        }
        pub(super) const fn truncate(&mut self, n: usize) -> Result<(), Error> {
            self.cells.rows.truncate(n)
        }
        pub(super) async fn push(
            &mut self,
            meter: &mut Meter<'_, H, impl Funding>,
            slot: Slot,
        ) -> Result<(), Error> {
            let height = self.len();
            let placed = Placed::new(slot, height)?;
            self.cells.push(meter, placed).await
        }
        pub(super) fn release(self) -> Result<(), Error> {
            self.cells.rows.release()
        }
        pub(super) fn pop(&mut self) -> Result<Slot, Error> {
            self.cells
                .rows
                .pop()?
                .ok_or(Error::Capacity)?
                .at(self.len())
        }
        pub(super) fn get(&self, height: usize) -> Result<Slot, Error> {
            self.cells
                .rows
                .slice()?
                .get(height)
                .ok_or(Error::Invalid)?
                .ok_or(Error::Capacity)?
                .at(height)
        }
    }

    // Keep the validation scratch charge. A slice of twelve-byte cells
    // occupies at most isize::MAX bytes, leaving the top four position
    // bits free even on a 64-bit host. The payload is a concrete type
    // index or the code of a fieldless operand type.
    #[derive(Clone, Copy)]
    struct Placed {
        low: u32,
        high: NonZeroU32,
        payload: u32,
    }

    impl Placed {
        const TAG: u32 = u32::BITS - 2;
        const NULLABLE: u32 = 1 << Self::TAG;
        const TYPED: u32 = 2 << Self::TAG;
        const MASK: u32 = Self::NULLABLE - 1;

        fn new(slot: Slot, position: usize) -> Result<Self, Error> {
            let position = u64::try_from(position).map_err(|_| Error::Capacity)?;
            let high = u32::try_from(position >> u32::BITS).map_err(|_| Error::Capacity)?;
            if high > Self::MASK {
                return Err(Error::Capacity);
            }
            let (flags, payload) = operand_parts(slot);
            Ok(Self {
                low: u32::try_from(position & u64::from(u32::MAX)).map_err(|_| Error::Capacity)?,
                // Even the largest slice of these twelve-byte cells
                // leaves room for a vacancy without enlarging the stack.
                high: NonZeroU32::new(!(high | flags)).ok_or(Error::Capacity)?,
                payload,
            })
        }

        fn at(self, position: usize) -> Result<Slot, Error> {
            self.check(position)?;
            let nullable = !self.high.get() & Self::NULLABLE != 0;
            if !self.high.get() & Self::TYPED != 0 {
                return Ok(Slot::Value(ValType::reference(
                    nullable,
                    HeapType::Type(self.payload),
                )));
            }
            operand_type(self.payload, nullable)
        }
    }

    impl Positioned for Placed {
        fn check(self, position: usize) -> Result<(), Error> {
            let expected =
                (u64::from(!self.high.get() & Self::MASK) << u32::BITS) | u64::from(self.low);
            if usize::try_from(expected) != Ok(position) {
                return Err(Error::Capacity);
            }
            Ok(())
        }
    }

    operand_types!(
        I32 = 2, I64 = 3, F32 = 4, F64 = 5, V128 = 6;
        Func = 7, Extern = 8, Any = 9, Eq = 10, Struct = 11, Array = 12,
        I31 = 13, None = 14, NoExtern = 15, NoFunc = 16, Exn = 17, NoExn = 18
    );
}

use core::marker::PhantomData;
use core::num::NonZeroU32;
use core::pin::pin;

use willclimb_decode::Reader;
use willclimb_sections::{Funding, Image, Interning, Layout, Meter, Parsed, Rows};
use willclimb_storage::Storage;
use willclimb_types::{
    Access, Block, Bounds, Composite, Error, Field, Func, GlobalInit, GlobalRoots, HeapType,
    Immediate, Init, Instruction, Item, LimitKind, Local, MemArg, MemoryPages, Mode, NaturalAlign,
    Opcode, Packed, RefType, SegmentTarget, Span, TableElements, TableInit, V128_BYTES, ValType,
    check, get, index, indexed, opcode as op, size,
};
use willclimb_view::View;

const _: [(); size_of::<u32>()] = [(); size_of::<Option<Assignment>>()];
const SHUFFLE_INPUT_BYTES: usize = 2 * V128_BYTES;
const _: [(); size_of::<Label<'_>>()] = [(); size_of::<Option<Label<'_>>>()];

/// The immutable validated image and the allocation bounds derived from it.
/// Put the catalog slot alongside these fields to preserve the retained
/// module charge even when a host buffer requires extra alignment.
pub struct Validated<H: Storage, S = core::convert::Infallible> {
    image: Image<H>,
    sizes: Extents,
    slot: Option<S>,
}

impl<H: Storage, S> Validated<H, S> {
    pub async fn read(
        mut meter: Meter<'_, H, impl Funding>,
        parts: &[&[u8]],
        layout: &Layout,
    ) -> Result<Self, Error> {
        let mut parsed = pin!(Parsed::read(&mut meter, parts, layout)).await?;
        let sizes = pin!(validate(&mut meter, &mut parsed)).await?;
        // A grant can suspend or change the host's limits or storage. No
        // grant can follow the image and limit checks made by the caller.
        meter.finish().await?;
        Ok(Self {
            image: parsed.finish(),
            sizes,
            slot: None,
        })
    }

    pub fn assign_slot(&mut self, slot: S) {
        self.slot = Some(slot);
    }

    pub const fn slot(&self) -> Option<&S> {
        self.slot.as_ref()
    }

    pub const fn image(&self) -> &Image<H> {
        &self.image
    }

    pub fn checked_view(&self) -> Option<View<'_>> {
        self.image.checked_view()
    }

    pub const fn sizes(&self) -> &Extents {
        &self.sizes
    }
}

/// Per-definition maxima collected during validation. Sharing a module with
/// another store then needs no second walk to check that host's bounds.
#[derive(Default)]
pub struct Extents {
    pub subtype_depth: usize,
    pub struct_fields: usize,
    pub parameters: usize,
    pub results: usize,
    pub locals: usize,
    pub segment_elements: usize,
    pub declared_memory_pages: u64,
    pub initial_memory_pages: u64,
    pub initial_table_elements: u64,
    pub memories: Definitions<MemoryPages>,
    pub tables: Definitions<TableElements>,
}

/// Imports alias existing storage. Summarize only definitions, in the
/// same units as the bounds, to check single and combined allocations.
pub struct Definitions<K> {
    total: u64,
    largest: u64,
    kind: PhantomData<K>,
}

impl<K: LimitKind> Definitions<K> {
    fn include(&mut self, bounds: Bounds<K>) {
        // A saturated count cannot fit after conversion to bytes.
        self.total = self.total.saturating_add(bounds.minimum());
        self.largest = self.largest.max(bounds.minimum());
    }

    pub const fn total(&self) -> u64 {
        self.total
    }

    pub const fn largest(&self) -> u64 {
        self.largest
    }
}

impl<K> Default for Definitions<K> {
    fn default() -> Self {
        Self {
            total: 0,
            largest: 0,
            kind: PhantomData,
        }
    }
}

// Block signatures have either an inline result or a borrowed vector.
#[derive(Clone, Copy)]
enum Types<'a> {
    One(ValType),
    Many(&'a [ValType]),
}

impl Types<'_> {
    const fn slice(&self) -> &[ValType] {
        match self {
            Self::One(t) => core::slice::from_ref(t),
            Self::Many(ts) => ts,
        }
    }
}

// Only these arm rules survive past the opening instruction.
#[derive(Clone, Copy, PartialEq)]
enum Arm {
    Block,
    Loop,
    If,
    Catch,
}

enum NextArm<'a> {
    Else,
    Catch(&'a [ValType]),
}

trait Positioned: Copy + Send + Sync {
    fn check(self, position: usize) -> Result<(), Error>;
}

struct StackRows<'h, H: Storage, T: Positioned> {
    rows: Rows<'h, H, Option<T>>,
    initialized: usize,
}

impl<'h, H: Storage, T: Positioned> StackRows<'h, H, T> {
    fn new(meter: &Meter<'h, H, impl Funding>) -> Result<Self, Error> {
        Ok(Self {
            rows: Rows::new(meter)?,
            initialized: 0,
        })
    }

    async fn push(
        &mut self,
        meter: &mut Meter<'_, H, impl Funding>,
        placed: T,
    ) -> Result<(), Error> {
        let height = self.rows.len();
        placed.check(height)?;
        let reuse = height < self.initialized;
        // A popped stamp must be overwritten, never parked in a spare
        // cell and later replayed at the same height.
        self.rows
            .place(meter, move |old| {
                match (reuse, old) {
                    (true, Some(previous)) => previous.check(height)?,
                    (false, None) => {}
                    _ => return Err(Error::Capacity),
                }
                Ok(placed)
            })
            .await?;
        self.initialized = self.initialized.max(self.rows.len());
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Label<'a> {
    arm: Arm,
    // There cannot be more nested labels than bytes in the function.
    depth: u32,
    inputs: &'a [ValType],
    outputs: Types<'a>,
    height: usize,
    initialized: usize,
    dead: bool,
}

impl Positioned for Label<'_> {
    fn check(self, position: usize) -> Result<(), Error> {
        if size(self.depth)? != position {
            return Err(Error::Capacity);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Value(ValType),
    Unknown,
    // Polymorphic ref.as_non_null still produces a reference, even if
    // the instruction has no input on the unreachable stack.
    Reference,
}

enum LocalAccess {
    Get,
    Set(Assignment),
    Tee(Assignment),
}

// A first assignment must stay in its source order, because leaving
// a block forgets exactly the assignments introduced inside it. Its
// byte offset within the function fits the original local-index charge.
#[derive(Clone, Copy)]
struct Assignment(NonZeroU32);

impl Assignment {
    const LOW_BITS: u32 = 0x7f;

    fn new(base: usize, at: usize) -> Result<Self, Error> {
        // Both local.set and local.tee have a single-byte opcode.
        let immediate = at
            .checked_sub(base)
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::Capacity)?;
        NonZeroU32::new(index(immediate)?)
            .map(Self)
            .ok_or(Error::Capacity)
    }

    fn ordered(active: &[Option<Self>]) -> Result<(), Error> {
        let mut previous = 0;
        for row in active {
            let offset = row.ok_or(Error::Capacity)?.0.get();
            if offset <= previous {
                return Err(Error::Capacity);
            }
            previous = offset;
        }
        Ok(())
    }

    fn sets(self, expression: &[u8], local: u32) -> Result<bool, Error> {
        let offset = size(self.0.get())?;
        let first = u32::from(*expression.get(offset).ok_or(Error::Capacity)?);
        if first <= Self::LOW_BITS {
            return Ok(first == local);
        }
        if (first ^ local) & Self::LOW_BITS != 0 {
            return Ok(false);
        }
        // The immediate has at most five bytes. Honor padded encodings.
        Ok(Reader::at(expression, offset)?.u32()? == local)
    }
}

struct Validator<'a, 'h, 'm, H: Storage, F> {
    meter: &'m mut Meter<'h, H, F>,
    view: View<'a>,
    openers: core::slice::Iter<'a, (usize, willclimb_types::Control)>,
    stack: operands::Stack<'h, H>,
    labels: StackRows<'h, H, Label<'a>>,
    initialized: Rows<'h, H, Option<Assignment>>,
    params: &'a [ValType],
    locals: &'a [Local],
    results: &'a [ValType],
}

impl<'a, 'h, 'm, H, F> Validator<'a, 'h, 'm, H, F>
where
    H: Storage,
    F: Funding,
{
    fn new(meter: &'m mut Meter<'h, H, F>, view: &View<'a>) -> Result<Self, Error> {
        Ok(Self {
            view: *view,
            openers: view.controls.iter(),
            stack: operands::Stack::new(meter)?,
            labels: StackRows::new(meter)?,
            initialized: Rows::new(meter)?,
            meter,
            params: &[],
            locals: &[],
            results: &[],
        })
    }

    async fn declarations(&mut self, sizes: &mut Extents) -> Result<(), Error> {
        let v = self.view;
        for &tag in v.tags {
            check(v.signature(tag)?.1.is_empty())?;
        }
        for (slot, f) in indexed(v.funcs) {
            f.check_slot(slot)?;
            let (params, _) = v.signature(f.ty())?;
            sizes.locals = sizes.locals.max(params.len());
        }
        let mut imported_memories = 0usize;
        let mut imported_tables = 0usize;
        let mut imported_globals = 0usize;
        for import in v.imports {
            self.meter.charge(1).await?;
            let count = match import.item {
                Item::Memory(_) => &mut imported_memories,
                Item::Table(_) => &mut imported_tables,
                Item::Global(slot) => {
                    get(v.globals, slot)?.check_import(slot)?;
                    &mut imported_globals
                }
                Item::Func(_) | Item::Tag(_) => continue,
            };
            *count = count.checked_add(1).ok_or(Error::Capacity)?;
        }
        for (i, memory) in indexed(v.memories) {
            memory.check_slot(index(i)?)?;
            if let Some(witness) = memory.export()
                && v.exports.get(witness).ok_or(Error::Capacity)?.item != Item::Memory(index(i)?)
            {
                return Err(Error::Capacity);
            }
            let b = memory.bounds();
            sizes.initial_memory_pages = sizes.initial_memory_pages.max(b.minimum());
            sizes.declared_memory_pages = sizes
                .declared_memory_pages
                .max(b.maximum().unwrap_or_else(|| b.minimum()));
            if i >= imported_memories {
                sizes.memories.include(b);
            }
        }
        let mut table_roots = GlobalRoots::default();
        let mut previous_table = 0;
        for (i, t) in indexed(v.tables) {
            let offset = t.init.offset();
            if offset <= previous_table
                || offset >= v.bytes.len()
                || matches!(t.init, TableInit::Import(_)) != (i < imported_tables)
            {
                return Err(Error::Capacity);
            }
            previous_table = offset;
            if let Some(witness) = t.export()
                && v.exports.get(witness).ok_or(Error::Capacity)?.item != Item::Table(index(i)?)
            {
                return Err(Error::Capacity);
            }
            check_value(ValType::Ref(t.ty), v.types.len())?;
            sizes.initial_table_elements = sizes.initial_table_elements.max(t.bounds.minimum());
            if i >= imported_tables {
                sizes.tables.include(t.bounds);
            }
            match t.init {
                TableInit::Import(_) => {}
                TableInit::Null(_) => check(t.ty.nullable)?,
                TableInit::Expr(pc) => {
                    pin!(self.expression(
                        pc,
                        Types::One(ValType::Ref(t.ty)),
                        Some(imported_globals),
                        Some(&mut table_roots)
                    ))
                    .await?;
                }
            }
        }
        // Imported globals precede the source-ordered definitions.
        let mut roots = GlobalRoots::default();
        for (idx, g) in indexed(v.globals) {
            let pc = g.init().map(GlobalInit::pc);
            if pc.is_none() != (idx < imported_globals) {
                return Err(Error::Capacity);
            }
            if let Some(witness) = g.export()
                && v.exports.get(witness).ok_or(Error::Capacity)?.item != Item::Global(index(idx)?)
            {
                return Err(Error::Capacity);
            }
            check_value(g.ty(), v.types.len())?;
            if let Some(pc) = pc {
                pin!(self.expression(pc, Types::One(g.ty()), Some(idx), Some(&mut roots))).await?;
                if !g.mutable() && !g.agrees(&roots) {
                    return Err(Error::Capacity);
                }
            }
        }
        for d in v.data {
            if let Mode::Active(target) = d.mode {
                pin!(self.check_target(
                    target,
                    get(v.memories, target.index())?.bounds().address(),
                    v.globals.len()
                ))
                .await?;
            }
        }
        let mut element_roots = GlobalRoots::default();
        for e in v.elements {
            sizes.segment_elements = sizes.segment_elements.max(e.items.len);
            let ty = ValType::Ref(e.ty);
            check_value(ty, v.types.len())?;
            if let Mode::Active(target) = e.mode() {
                let table = get(v.tables, target.index())?;
                self.sub(ty, ValType::Ref(table.ty)).await?;
                pin!(self.check_target(target, table.bounds.address(), v.globals.len())).await?;
            }
            for &item in v.items(e.items)? {
                let offset = item.offset();
                match item.function_index() {
                    None => {
                        pin!(self.expression(
                            offset,
                            Types::One(ty),
                            Some(v.globals.len()),
                            Some(&mut element_roots)
                        ))
                        .await?;
                        if item != Init::expression(offset, &roots, &table_roots, &element_roots)? {
                            return Err(Error::Capacity);
                        }
                    }
                    Some(i) => {
                        self.sub(
                            ValType::reference(false, HeapType::Type(get(v.funcs, i)?.ty())),
                            ty,
                        )
                        .await?
                    }
                }
            }
        }
        if let Some(i) = v.start {
            let (p, r) = v.signature(get(v.funcs, i)?.ty())?;
            check(p.is_empty() && r.is_empty())?;
        }
        // A loan can exchange two declarations while exposing an alias,
        // then restore their order. The witness must reach the last alias.
        for (n, e) in indexed(v.exports) {
            match e.item {
                Item::Func(i) => {
                    get(v.funcs, i)?;
                }
                Item::Table(i) => {
                    if get(v.tables, i)?.export().is_none_or(|last| last < n) {
                        return Err(Error::Capacity);
                    }
                }
                Item::Global(i) => {
                    if get(v.globals, i)?.export().is_none_or(|last| last < n) {
                        return Err(Error::Capacity);
                    }
                }
                Item::Memory(i) => {
                    if get(v.memories, i)?.export().is_none_or(|last| last < n) {
                        return Err(Error::Capacity);
                    }
                }
                Item::Tag(i) => {
                    get(v.tags, i)?;
                }
            }
            let name = e.name.slice(v.bytes)?;
            for other in v.exports.get(..n).ok_or(Error::Capacity)? {
                self.meter.charge(1).await?;
                if name.len() == other.name.len {
                    self.meter.charge(name.len()).await?;
                    check(name != other.name.slice(v.bytes)?)?;
                }
            }
        }
        Ok(())
    }

    async fn function(
        &mut self,
        f: Func,
        sizes: &mut Extents,
        bodies: &mut Reader<'_>,
    ) -> Result<(), Error> {
        let Some((pc, declarations)) = f.body() else {
            return Ok(());
        };
        (self.params, self.results) = self.view.signature(f.ty())?;
        self.locals = self.view.locals(declarations)?;
        // The same extent can hide a permutation within or between bodies.
        // Check compressed runs without expanding them or rescanning opcodes.
        let mut body = bodies.section().map_err(|_| Error::Capacity)?;
        if body.length() != Ok(self.locals.len()) {
            return Err(Error::Capacity);
        }
        let mut locals = self.params.len();
        for l in self.locals {
            if self.meter.host().cancelled() {
                return Err(Error::Cancelled);
            }
            if body.u32() != Ok(l.count) || body.valtype() != Ok(l.ty) {
                return Err(Error::Capacity);
            }
            check_value(l.ty, self.view.types.len())?;
            locals = locals.checked_add(size(l.count)?).ok_or(Error::Capacity)?;
        }
        if body.position() != pc {
            return Err(Error::Capacity);
        }
        sizes.locals = sizes.locals.max(locals);
        pin!(self.expression(pc, Types::Many(self.results), None, None)).await?;
        Ok(())
    }

    async fn check_target(
        &mut self,
        target: SegmentTarget,
        ty: ValType,
        globals: usize,
    ) -> Result<(), Error> {
        let mut roots = GlobalRoots::default();
        pin!(self.expression(
            target.offset(),
            Types::One(ty),
            Some(globals),
            Some(&mut roots)
        ))
        .await?;
        if !target.agrees(&roots) {
            return Err(Error::Capacity);
        }
        Ok(())
    }

    async fn expression(
        &mut self,
        pc: usize,
        result: Types<'a>,
        constant: Option<usize>,
        mut roots: Option<&mut GlobalRoots>,
    ) -> Result<(), Error> {
        let root = Label {
            arm: Arm::Block,
            depth: 0,
            inputs: &[],
            outputs: result,
            height: 0,
            initialized: 0,
            dead: false,
        };
        self.labels.push(self.meter, root).await?;
        let mut r = Reader::at(self.view.bytes, pc)?;
        while !self.labels.rows.is_empty() {
            self.meter.charge(1).await?;
            let at = r.position();
            let instr = r.instruction()?;
            if let Some(n) = constant {
                if instr.op != op::END
                    && let Some(roots) = &mut roots
                {
                    roots.instruction(&instr, self.view.globals, pc, at)?;
                }
                match (instr.op, instr.arg) {
                    (
                        op::END
                        | op::I32_CONST
                        | op::I64_CONST
                        | op::F32_CONST
                        | op::F64_CONST
                        | op::V128_CONST
                        | op::I32_ADD
                        | op::I32_SUB
                        | op::I32_MUL
                        | op::I64_ADD
                        | op::I64_SUB
                        | op::I64_MUL
                        | op::REF_NULL
                        | op::REF_FUNC
                        | op::STRUCT_NEW
                        | op::STRUCT_NEW_DEFAULT
                        | op::ARRAY_NEW
                        | op::ARRAY_NEW_DEFAULT
                        | op::ARRAY_NEW_FIXED
                        | op::ANY_CONVERT_EXTERN
                        | op::EXTERN_CONVERT_ANY
                        | op::REF_I31,
                        _,
                    ) => {}
                    (op::GLOBAL_GET, Immediate::U32(i)) => {
                        check(size(i)? < n && !get(self.view.globals, i)?.mutable())?;
                    }
                    _ => return Err(Error::Invalid),
                }
            }
            // Patching an end or catch requires a writable host borrow.
            // A previous row can move while the extent remains unchanged.
            // Binary search at execution relies on this exact opener order.
            if matches!(
                instr.op,
                op::BLOCK | op::LOOP | op::IF | op::TRY | op::CATCH | op::CATCH_ALL | op::TRY_TABLE
            ) && self.openers.next().map(|(pc, _)| *pc) != Some(at)
            {
                return Err(Error::Capacity);
            }
            if let (op::LOCAL_GET | op::LOCAL_SET | op::LOCAL_TEE, Immediate::U32(local)) =
                (instr.op, instr.arg)
            {
                let access = match instr.op {
                    op::LOCAL_SET => LocalAccess::Set(Assignment::new(pc, at)?),
                    op::LOCAL_TEE => LocalAccess::Tee(Assignment::new(pc, at)?),
                    _ => LocalAccess::Get,
                };
                pin!(self.access_local(pc, access, local)).await?;
            } else {
                pin!(self.instruction(instr)).await?;
            }
        }
        Ok(())
    }

    async fn sub(&mut self, actual: ValType, required: ValType) -> Result<(), Error> {
        subtype(self.meter, &self.view, actual, required).await
    }
    async fn compatible(&mut self, s: Slot, required: ValType) -> Result<(), Error> {
        match s {
            Slot::Unknown => Ok(()),
            Slot::Reference => check(matches!(required, ValType::Ref(_))),
            Slot::Value(t) => self.sub(t, required).await,
        }
    }
    fn top(&self) -> Result<Label<'a>, Error> {
        self.enclosing(0)
    }
    fn enclosing(&self, index: u32) -> Result<Label<'a>, Error> {
        let labels = self.labels.rows.slice()?;
        let i = labels
            .len()
            .checked_sub(size(index)?)
            .and_then(|i| i.checked_sub(1))
            .ok_or(Error::Invalid)?;
        let label = labels
            .get(i)
            .ok_or(Error::Invalid)?
            .ok_or(Error::Capacity)?;
        label.check(i)?;
        Ok(label)
    }
    fn label(&self, index: u32) -> Result<Types<'a>, Error> {
        let label = self.enclosing(index)?;
        Ok(if label.arm == Arm::Loop {
            Types::Many(label.inputs)
        } else {
            label.outputs
        })
    }
    async fn push(&mut self, ty: ValType) -> Result<(), Error> {
        self.stack.push(self.meter, Slot::Value(ty)).await
    }
    async fn push_all(&mut self, types: &[ValType]) -> Result<(), Error> {
        for &t in types {
            self.push(t).await?;
        }
        Ok(())
    }
    async fn pop(&mut self) -> Result<Slot, Error> {
        self.meter.charge(1).await?;
        let label = self.top()?;
        if self.stack.len() == label.height {
            check(label.dead)?;
            return Ok(Slot::Unknown);
        }
        self.stack.pop()
    }
    async fn need(&mut self, ty: ValType) -> Result<(), Error> {
        let actual = self.pop().await?;
        self.compatible(actual, ty).await
    }
    async fn need_all(&mut self, types: &[ValType]) -> Result<(), Error> {
        for &t in types.iter().rev() {
            self.need(t).await?;
        }
        Ok(())
    }
    async fn apply(&mut self, inputs: &[ValType], result: ValType) -> Result<(), Error> {
        self.need_all(inputs).await?;
        self.push(result).await
    }
    fn diverge(&mut self) -> Result<(), Error> {
        let (l, outer) = self
            .labels
            .rows
            .edit()?
            .split_last_mut()
            .ok_or(Error::Invalid)?;
        let l = l.as_mut().ok_or(Error::Capacity)?;
        l.check(outer.len())?;
        self.stack.truncate(l.height)?;
        l.dead = true;
        Ok(())
    }
    async fn block(&mut self, arm: Arm, bt: Block) -> Result<(), Error> {
        if arm == Arm::If {
            self.need(ValType::I32).await?;
        }
        let (inputs, outputs): (&[ValType], Types<'_>) = match bt {
            Block::Type(i) => {
                let (p, r) = self.view.signature(i)?;
                (p, Types::Many(r))
            }
            Block::Empty => (&[], Types::Many(&[])),
            Block::Value(t) => {
                check_value(t, self.view.types.len())?;
                (&[], Types::One(t))
            }
        };
        self.need_all(inputs).await?;
        let label = Label {
            arm,
            depth: index(self.labels.rows.len())?,
            inputs,
            outputs,
            height: self.stack.len(),
            initialized: self.initialized.len(),
            dead: false,
        };
        self.labels.push(self.meter, label).await?;
        self.push_all(inputs).await
    }
    async fn finish(&mut self, next: Option<NextArm<'a>>) -> Result<(), Error> {
        let l = self.top()?;
        self.need_all(l.outputs.slice()).await?;
        check(self.stack.len() == l.height)?;
        if self.initialized.len() > l.initialized {
            // A discarded assignment must never enter the next scope.
            // The writable loan can reorder the retained prefix too.
            let active = self.initialized.edit()?;
            Assignment::ordered(active)?;
            active
                .get_mut(l.initialized..)
                .ok_or(Error::Capacity)?
                .fill(None);
        }
        self.initialized.truncate(l.initialized)?;
        self.labels.rows.pop()?;
        if let Some(next) = next {
            let (arm, inputs) = match next {
                NextArm::Else => (Arm::Block, l.inputs),
                NextArm::Catch(types) => (Arm::Catch, types),
            };
            self.labels
                .push(
                    self.meter,
                    Label {
                        arm,
                        dead: false,
                        ..l
                    },
                )
                .await?;
            return self.push_all(inputs).await;
        }
        if l.arm == Arm::If {
            // An omitted else arm passes through the block inputs.
            sub_list(self.meter, &self.view, l.inputs, l.outputs.slice()).await?;
        }
        if !self.labels.rows.is_empty() {
            self.push_all(l.outputs.slice()).await?;
        }
        Ok(())
    }
    async fn catches(&mut self, pc: usize, count: u32) -> Result<(), Error> {
        let mut r = Reader::at(self.view.bytes, pc)?;
        for _ in 0..count {
            self.meter.charge(1).await?;
            let c = r.catch()?;
            let ts = self.label(c.target)?;
            let target = if c.reference {
                let (&last, rest) = ts.slice().split_last().ok_or(Error::Invalid)?;
                self.sub(ValType::reference(false, HeapType::Exn), last)
                    .await?;
                rest
            } else {
                ts.slice()
            };
            let args = if let Some(t) = c.tag {
                self.view.signature(get(self.view.tags, t)?)?.0
            } else {
                &[]
            };
            sub_list(self.meter, &self.view, args, target).await?;
        }
        Ok(())
    }
    async fn branch_table(&mut self, pc: usize, count: u32) -> Result<(), Error> {
        self.need(ValType::I32).await?;
        let mut r = Reader::at(self.view.bytes, pc)?;
        let top = self.top()?;
        let mut arity = None;
        for _ in 0..count {
            self.meter.charge(1).await?;
            let ts = self.label(r.u32()?)?;
            check(*arity.get_or_insert_with(|| ts.slice().len()) == ts.slice().len())?;
            let mut height = self.stack.len();
            for &ty in ts.slice().iter().rev() {
                self.meter.charge(1).await?;
                if height == top.height {
                    check(top.dead)?;
                    break;
                }
                height = height.checked_sub(1).ok_or(Error::Invalid)?;
                self.compatible(self.stack.get(height)?, ty).await?;
            }
        }
        self.diverge()
    }

    async fn call(&mut self, op: Opcode, arg: Immediate) -> Result<(), Error> {
        let ty = match (op, arg) {
            (op::CALL | op::RETURN_CALL, Immediate::U32(i)) => get(self.view.funcs, i)?.ty(),
            (op::CALL_INDIRECT | op::RETURN_CALL_INDIRECT, Immediate::Pair(ty, i)) => {
                let t = get(self.view.tables, i)?;
                self.sub(ValType::Ref(t.ty), ValType::reference(true, HeapType::Func))
                    .await?;
                self.need(t.bounds.address()).await?;
                ty
            }
            (op::CALL_REF | op::RETURN_CALL_REF, Immediate::U32(ty)) => {
                self.need(ValType::reference(true, HeapType::Type(ty)))
                    .await?;
                ty
            }
            _ => return Err(Error::Invalid),
        };
        let (params, results) = self.view.signature(ty)?;
        self.need_all(params).await?;
        if matches!(
            op,
            op::RETURN_CALL | op::RETURN_CALL_INDIRECT | op::RETURN_CALL_REF
        ) {
            sub_list(self.meter, &self.view, results, self.results).await?;
            self.diverge()
        } else {
            self.push_all(results).await
        }
    }
    async fn select(&mut self) -> Result<(), Error> {
        self.need(ValType::I32).await?;
        let b = self.pop().await?;
        let a = self.pop().await?;
        match (a, b) {
            (Slot::Reference | Slot::Value(ValType::Ref(_)), _)
            | (_, Slot::Reference | Slot::Value(ValType::Ref(_))) => Err(Error::Invalid),
            (Slot::Unknown, b) => self.stack.push(self.meter, b).await,
            (Slot::Value(t), b) => {
                self.compatible(b, t).await?;
                self.push(t).await
            }
        }
    }
    async fn local(&mut self, i: u32, base: usize) -> Result<(ValType, bool), Error> {
        let mut n = size(i)?;
        if let Some(&t) = self.params.get(n) {
            return Ok((t, true));
        }
        n = n.checked_sub(self.params.len()).ok_or(Error::Invalid)?;
        for l in self.locals {
            self.meter.charge(1).await?;
            let Some(next) = n.checked_sub(size(l.count)?) else {
                if l.ty.defaultable() {
                    return Ok((l.ty, true));
                }
                self.meter.charge(self.initialized.len()).await?;
                let expression = self.view.bytes.get(base..).ok_or(Error::Capacity)?;
                for &set in self.initialized.slice()? {
                    if set.ok_or(Error::Capacity)?.sets(expression, i)? {
                        return Ok((l.ty, true));
                    }
                }
                return Ok((l.ty, false));
            };
            n = next;
        }
        Err(Error::Invalid)
    }
    async fn access_local(
        &mut self,
        base: usize,
        access: LocalAccess,
        i: u32,
    ) -> Result<(), Error> {
        let (ty, set) = self.local(i, base).await?;
        if let LocalAccess::Set(assignment) | LocalAccess::Tee(assignment) = access {
            self.need(ty).await?;
            if !set {
                self.initialized
                    .place(self.meter, |old| match old {
                        Some(_) => Err(Error::Capacity),
                        None => Ok(assignment),
                    })
                    .await?;
                // The lookup already charged each older assignment. Check
                // their order after acquiring the writable loan, before a
                // block can discard the evidence by truncating the suffix.
                Assignment::ordered(self.initialized.slice()?)?;
            }
        } else {
            check(set)?;
        }
        if !matches!(access, LocalAccess::Set(_)) {
            self.push(ty).await?;
        }
        Ok(())
    }
    async fn non_null(&mut self) -> Result<Slot, Error> {
        match self.pop().await? {
            Slot::Unknown | Slot::Reference => Ok(Slot::Reference),
            Slot::Value(ValType::Ref(t)) => Ok(Slot::Value(ValType::reference(false, t.heap))),
            Slot::Value(_) => Err(Error::Invalid),
        }
    }
    async fn branch_ref(&mut self, op: Opcode, i: u32) -> Result<(), Error> {
        let args = self.label(i)?;
        let val = self.non_null().await?;
        if op == op::BR_ON_NULL {
            self.need_all(args.slice()).await?;
            self.push_all(args.slice()).await?;
            self.stack.push(self.meter, val).await
        } else {
            let (&last, args) = args.slice().split_last().ok_or(Error::Invalid)?;
            self.compatible(val, last).await?;
            self.need_all(args).await?;
            self.push_all(args).await
        }
    }
    async fn branch_cast(
        &mut self,
        op: Opcode,
        target: u32,
        from: RefType,
        to: RefType,
    ) -> Result<(), Error> {
        let args = self.label(target)?;
        let (&last, args) = args.slice().split_last().ok_or(Error::Invalid)?;
        let diff = ValType::reference(from.nullable && !to.nullable, from.heap);
        let source = ValType::Ref(from);
        let dest = ValType::Ref(to);
        check_value(source, self.view.types.len())?;
        check_value(dest, self.view.types.len())?;
        self.sub(dest, source).await?;
        let (taken, next) = if op == op::BR_ON_CAST {
            (dest, diff)
        } else {
            (diff, dest)
        };
        self.sub(taken, last).await?;
        self.need(source).await?;
        self.need_all(args).await?;
        self.push_all(args).await?;
        self.push(next).await
    }

    async fn control(&mut self, i: Instruction) -> Result<(), Error> {
        let op = i.op;
        let view = self.view;
        match (op, i.arg) {
            (op::UNREACHABLE, _) => self.diverge(),
            (op::NOP, _) => Ok(()),
            (op::BLOCK | op::LOOP | op::IF | op::TRY, Immediate::Block(bt)) => {
                let arm = match op {
                    op::IF => Arm::If,
                    op::LOOP => Arm::Loop,
                    _ => Arm::Block,
                };
                self.block(arm, bt).await
            }
            (op::ELSE, _) => self.finish(Some(NextArm::Else)).await,
            (op::CATCH, Immediate::U32(tag)) => {
                self.finish(Some(NextArm::Catch(
                    view.signature(get(view.tags, tag)?)?.0,
                )))
                .await
            }
            (op::RETHROW, Immediate::U32(depth)) => {
                check(self.enclosing(depth)?.arm == Arm::Catch)?;
                self.diverge()
            }
            (op::END, _) => self.finish(None).await,
            (op::DELEGATE, Immediate::U32(depth)) => {
                self.finish(None).await?;
                self.enclosing(depth)?;
                Ok(())
            }
            (op::CATCH_ALL, _) => self.finish(Some(NextArm::Catch(&[]))).await,
            (op::THROW, Immediate::U32(tag)) => {
                self.need_all(view.signature(get(view.tags, tag)?)?.0)
                    .await?;
                self.diverge()
            }
            (op::THROW_REF, _) => {
                self.need(ValType::reference(true, HeapType::Exn)).await?;
                self.diverge()
            }
            (op::BR, Immediate::U32(i)) => {
                self.need_all(self.label(i)?.slice()).await?;
                self.diverge()
            }
            (op::BR_IF, Immediate::U32(i)) => {
                self.need(ValType::I32).await?;
                let args = self.label(i)?;
                self.need_all(args.slice()).await?;
                self.push_all(args.slice()).await
            }
            (op::BR_TABLE, Immediate::List { start, count }) => {
                self.branch_table(start, count).await
            }
            (op::RETURN, _) => {
                self.need_all(self.results).await?;
                self.diverge()
            }
            _ => Err(Error::Invalid),
        }
    }

    // Keep category dispatch out of the larger operand-checking frame.
    async fn instruction(&mut self, i: Instruction) -> Result<(), Error> {
        let op = i.op;
        match (op, i.arg) {
            _ if op.between(op::UNREACHABLE, op::RETURN)
                || matches!(op, op::DELEGATE | op::CATCH_ALL) =>
            {
                pin!(self.control(i)).await
            }
            (_, arg) if op.between(op::CALL, op::RETURN_CALL_REF) => pin!(self.call(op, arg)).await,
            (_, Immediate::Mem(arg, access)) => pin!(self.memory(access, arg)).await,
            _ if op.between(op::I32_CONST, op::I64_EXTEND32_S)
                || op.between(op::I32_TRUNC_SAT_F32_S, op::I64_TRUNC_SAT_F64_U) =>
            {
                pin!(self.number(op)).await
            }
            (_, arg) if op.between(op::STRUCT_NEW, op::I31_GET_U) => pin!(self.gc(op, arg)).await,
            (_, Immediate::None)
                if op.between(op::I8X16_SWIZZLE, op::F64X2_SPLAT)
                    || op.between(op::I8X16_EQ, op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S) =>
            {
                pin!(self.vector(op)).await
            }
            _ => pin!(self.operand(i)).await,
        }
    }

    async fn operand(&mut self, i: Instruction) -> Result<(), Error> {
        let op = i.op;
        let view = self.view;
        match (op, i.arg) {
            (op::DROP, _) => {
                self.pop().await?;
                Ok(())
            }
            (op::SELECT, _) => pin!(self.select()).await,
            (op::TYPED_SELECT, Immediate::List { start, count }) => {
                check(count == 1)?;
                let t = Reader::at(view.bytes, start)?.valtype()?;
                check_value(t, view.types.len())?;
                pin!(self.apply(&[t, t, ValType::I32], t)).await
            }
            (op::TRY_TABLE, Immediate::Try(bt, pc, n)) => {
                pin!(self.catches(pc, n)).await?;
                pin!(self.block(Arm::Block, bt)).await
            }
            (op::GLOBAL_GET, Immediate::U32(i)) => self.push(get(view.globals, i)?.ty()).await,
            (op::GLOBAL_SET, Immediate::U32(i)) => {
                let g = get(view.globals, i)?;
                check(g.mutable())?;
                self.need(g.ty()).await
            }
            (
                op::TABLE_GET | op::TABLE_SET | op::TABLE_GROW | op::TABLE_SIZE | op::TABLE_FILL,
                Immediate::U32(i),
            ) => {
                let t = get(view.tables, i)?;
                let addr = t.bounds.address();
                let e = ValType::Ref(t.ty);
                match op {
                    op::TABLE_GET => pin!(self.apply(&[addr], e)).await,
                    op::TABLE_SET => pin!(self.need_all(&[addr, e])).await,
                    op::TABLE_GROW => pin!(self.apply(&[e, addr], addr)).await,
                    op::TABLE_SIZE => self.push(addr).await,
                    _ => pin!(self.need_all(&[addr, e, addr])).await,
                }
            }
            (op::ATOMIC_FENCE, _) => Ok(()),
            (_, Immediate::Notify(arg)) => {
                let addr = self.memory_address(arg)?;
                pin!(self.apply(&[addr, ValType::I32], ValType::I32)).await
            }
            (op::MEMORY_SIZE | op::MEMORY_GROW | op::MEMORY_FILL, Immediate::U32(i)) => {
                let addr = get(view.memories, i)?.bounds().address();
                match op {
                    op::MEMORY_SIZE => self.push(addr).await,
                    op::MEMORY_GROW => pin!(self.apply(&[addr], addr)).await,
                    _ => pin!(self.need_all(&[addr, ValType::I32, addr])).await,
                }
            }
            (op::REF_NULL, Immediate::Heap(h)) => {
                let t = ValType::reference(true, h);
                check_value(t, view.types.len())?;
                self.push(t).await
            }
            (op::REF_IS_NULL, _) => {
                self.non_null().await?;
                self.push(ValType::I32).await
            }
            (op::REF_FUNC, Immediate::U32(idx)) => {
                let func = get(view.funcs, idx)?;
                check(func.declared())?;
                self.push(ValType::reference(false, HeapType::Type(func.ty())))
                    .await
            }
            (op::REF_EQ, _) => {
                pin!(self.apply(&[ValType::reference(true, HeapType::Eq); 2], ValType::I32)).await
            }
            (op::REF_AS_NON_NULL, _) => {
                let s = self.non_null().await?;
                self.stack.push(self.meter, s).await
            }
            (op::BR_ON_NULL | op::BR_ON_NON_NULL, Immediate::U32(idx)) => {
                pin!(self.branch_ref(op, idx)).await
            }
            (op::MEMORY_INIT | op::TABLE_INIT, Immediate::Pair(src, dst)) => {
                let addr = if op == op::MEMORY_INIT {
                    get(view.data, src)?;
                    get(view.memories, dst)?.bounds().address()
                } else {
                    let t = get(view.tables, dst)?;
                    self.sub(
                        ValType::Ref(get(view.elements, src)?.ty),
                        ValType::Ref(t.ty),
                    )
                    .await?;
                    t.bounds.address()
                };
                pin!(self.need_all(&[addr, ValType::I32, ValType::I32])).await
            }
            (op::DATA_DROP, Immediate::U32(i)) => {
                get(view.data, i)?;
                Ok(())
            }
            (op::ELEM_DROP, Immediate::U32(i)) => {
                get(view.elements, i)?;
                Ok(())
            }
            (op::MEMORY_COPY | op::TABLE_COPY, Immediate::Pair(dst, src)) => {
                let (addr, source) = if op == op::MEMORY_COPY {
                    (
                        get(view.memories, dst)?.bounds().address(),
                        get(view.memories, src)?.bounds().address(),
                    )
                } else {
                    let t = get(view.tables, dst)?;
                    let s = get(view.tables, src)?;
                    self.sub(ValType::Ref(s.ty), ValType::Ref(t.ty)).await?;
                    (t.bounds.address(), s.bounds.address())
                };
                pin!(self.need_all(&[
                    addr,
                    source,
                    if addr == ValType::I64 {
                        source
                    } else {
                        ValType::I32
                    },
                ]))
                .await
            }
            (op::V128_CONST, Immediate::V128(_)) => self.push(ValType::V128).await,
            (op::I8X16_SHUFFLE, Immediate::V128(mask)) => {
                check(mask.iter().all(|&i| usize::from(i) < SHUFFLE_INPUT_BYTES))?;
                pin!(self.apply(&[ValType::V128; 2], ValType::V128)).await
            }
            (_, Immediate::U32(i)) => {
                let op::Operand::Lane(operation) = op.operand() else {
                    return Err(Error::Invalid);
                };
                pin!(self.lane(operation, i)).await
            }
            _ => Err(Error::Invalid),
        }
    }

    fn structure(&self, i: u32) -> Result<&'a [Field], Error> {
        let Composite::Struct(fields) = get(self.view.types, i)?.kind else {
            return Err(Error::Invalid);
        };
        self.view.fields(fields)
    }
    fn array(&self, i: u32) -> Result<Field, Error> {
        let Composite::Array(f) = get(self.view.types, i)?.kind else {
            return Err(Error::Invalid);
        };
        Ok(f)
    }
    // Pin the nested operand checks and borrow the current module directly.
    // Moving their intermediate futures inflates the native validation stack.
    async fn gc(&mut self, op: Opcode, arg: Immediate) -> Result<(), Error> {
        let i32t = ValType::I32;
        let object = |i| ValType::reference(true, HeapType::Type(i));
        let new = |i| ValType::reference(false, HeapType::Type(i));
        match (op, arg) {
            (op::STRUCT_NEW | op::STRUCT_NEW_DEFAULT, Immediate::U32(i)) => {
                for f in self.structure(i)?.iter().rev() {
                    self.meter.charge(1).await?;
                    if op == op::STRUCT_NEW {
                        pin!(self.need(f.ty.unpack())).await?;
                    } else {
                        check(f.ty.unpack().defaultable())?;
                    }
                }
                self.push(new(i)).await
            }
            (
                op::STRUCT_GET | op::STRUCT_GET_S | op::STRUCT_GET_U | op::STRUCT_SET,
                Immediate::Pair(i, idx),
            ) => {
                let field = get(self.structure(i)?, idx)?;
                if op == op::STRUCT_SET {
                    check(field.mutable)?;
                    pin!(self.need_all(&[object(i), field.ty.unpack()])).await
                } else {
                    check((op == op::STRUCT_GET) == matches!(field.ty, Packed::Value(_)))?;
                    pin!(self.apply(&[object(i)], field.ty.unpack())).await
                }
            }
            (op::ARRAY_NEW | op::ARRAY_NEW_DEFAULT, Immediate::U32(i)) => {
                let t = self.array(i)?.ty.unpack();
                pin!(self.need(i32t)).await?;
                if op == op::ARRAY_NEW {
                    pin!(self.need(t)).await?;
                } else {
                    check(t.defaultable())?;
                }
                self.push(new(i)).await
            }
            (op::ARRAY_NEW_FIXED, Immediate::Pair(i, n)) => {
                let t = self.array(i)?.ty.unpack();
                for _ in 0..n {
                    let label = self.top()?;
                    if self.stack.len() == label.height && label.dead {
                        break;
                    }
                    pin!(self.need(t)).await?;
                }
                self.push(new(i)).await
            }
            (
                op::ARRAY_NEW_DATA | op::ARRAY_NEW_ELEM | op::ARRAY_INIT_DATA | op::ARRAY_INIT_ELEM,
                Immediate::Pair(i, segment),
            ) => {
                let f = self.array(i)?;
                let ty = f.ty.unpack();
                if matches!(op, op::ARRAY_NEW_DATA | op::ARRAY_INIT_DATA) {
                    get(self.view.data, segment)?;
                    check(!matches!(ty, ValType::Ref(_)))?;
                } else {
                    pin!(self.sub(ValType::Ref(get(self.view.elements, segment)?.ty), ty)).await?;
                }
                if matches!(op, op::ARRAY_INIT_DATA | op::ARRAY_INIT_ELEM) {
                    check(f.mutable)?;
                    pin!(self.need_all(&[object(i), i32t, i32t, i32t])).await
                } else {
                    pin!(self.apply(&[i32t, i32t], new(i))).await
                }
            }
            (op::ARRAY_GET | op::ARRAY_GET_S | op::ARRAY_GET_U, Immediate::U32(i)) => {
                let f = self.array(i)?;
                check((op == op::ARRAY_GET) == matches!(f.ty, Packed::Value(_)))?;
                pin!(self.apply(&[object(i), i32t], f.ty.unpack())).await
            }
            (op::ARRAY_SET | op::ARRAY_FILL, Immediate::U32(i)) => {
                let f = self.array(i)?;
                check(f.mutable)?;
                if op == op::ARRAY_FILL {
                    pin!(self.need(i32t)).await?;
                }
                pin!(self.need_all(&[object(i), i32t, f.ty.unpack()])).await
            }
            (op::ARRAY_LEN, _) => {
                pin!(self.apply(&[ValType::reference(true, HeapType::Array)], i32t)).await
            }
            (op::ARRAY_COPY, Immediate::Pair(i, j)) => {
                let dest = self.array(i)?;
                let src = self.array(j)?;
                check(dest.mutable)?;
                packed_sub(self.meter, &self.view, src.ty, dest.ty).await?;
                pin!(self.need_all(&[object(i), i32t, object(j), i32t, i32t])).await
            }
            (
                op::REF_TEST_NON_NULL
                | op::REF_TEST_NULLABLE
                | op::REF_CAST_NON_NULL
                | op::REF_CAST_NULLABLE,
                Immediate::Heap(h),
            ) => {
                pin!(self.need(ValType::reference(true, self.view.top(h)?))).await?;
                self.push(
                    if matches!(op, op::REF_TEST_NON_NULL | op::REF_TEST_NULLABLE) {
                        i32t
                    } else {
                        ValType::reference(op == op::REF_CAST_NULLABLE, h)
                    },
                )
                .await
            }
            (_, Immediate::Cast { target, from, to }) => {
                pin!(self.branch_cast(op, target, from, to)).await
            }
            (op::ANY_CONVERT_EXTERN | op::EXTERN_CONVERT_ANY, _) => {
                let (source, target) = if op == op::ANY_CONVERT_EXTERN {
                    (HeapType::Extern, HeapType::Any)
                } else {
                    (HeapType::Any, HeapType::Extern)
                };
                let arg = self.pop().await?;
                pin!(self.compatible(arg, ValType::reference(true, source))).await?;
                let nullable = matches!(arg,Slot::Value(ValType::Ref(t)) if t.nullable);
                self.push(ValType::reference(nullable, target)).await
            }
            (op::REF_I31, _) => {
                pin!(self.apply(&[i32t], ValType::reference(false, HeapType::I31))).await
            }
            (op::I31_GET_S | op::I31_GET_U, _) => {
                pin!(self.apply(&[ValType::reference(true, HeapType::I31)], i32t)).await
            }
            _ => Err(Error::Invalid),
        }
    }

    fn memory_address(&self, arg: MemArg) -> Result<ValType, Error> {
        let m = get(self.view.memories, arg.memory)?.bounds();
        let addr = m.address();
        check(m.wide() || u32::try_from(arg.offset).is_ok())?;
        Ok(addr)
    }

    async fn memory(&mut self, access: Access, arg: MemArg) -> Result<(), Error> {
        let addr = self.memory_address(arg)?;
        match access {
            Access::Atomic(atomic) => {
                use willclimb_types::{Atomic, AtomicKind};
                let width = atomic.width();
                let ty = width.ty();
                match atomic {
                    Atomic::Wait32 | Atomic::Wait64 => {
                        self.apply(&[addr, ty, ValType::I64], ValType::I32).await
                    }
                    Atomic::Integer(AtomicKind::Load, _) => self.apply(&[addr], ty).await,
                    Atomic::Integer(AtomicKind::Store, _) => self.need_all(&[addr, ty]).await,
                    Atomic::Integer(AtomicKind::CompareExchange, _) => {
                        self.apply(&[addr, ty, ty], ty).await
                    }
                    Atomic::Integer(AtomicKind::Update(_), _) => self.apply(&[addr, ty], ty).await,
                }
            }
            Access::Load(op) => self.apply(&[addr], op.shape().0).await,
            Access::Store(op) => self.need_all(&[addr, op.shape().0]).await,
            Access::LoadLane(_) => self.apply(&[addr, ValType::V128], ValType::V128).await,
            Access::StoreLane(_) => self.need_all(&[addr, ValType::V128]).await,
        }
    }

    async fn number(&mut self, op: Opcode) -> Result<(), Error> {
        use willclimb_types::ValType::{F32, F64, I32, I64};
        let (arg, out) = match op {
            op::I32_CONST => return self.push(I32).await,
            op::I64_CONST => return self.push(I64).await,
            op::F32_CONST => return self.push(F32).await,
            op::F64_CONST => return self.push(F64).await,
            _ if op.between(op::I32_EQ, op::I32_GE_U) || op.between(op::I32_ADD, op::I32_ROTR) => {
                return self.apply(&[I32; 2], I32).await;
            }
            _ if op.between(op::I64_EQ, op::I64_GE_U) => return self.apply(&[I64; 2], I32).await,
            _ if op.between(op::F32_EQ, op::F32_GE) => return self.apply(&[F32; 2], I32).await,
            _ if op.between(op::F64_EQ, op::F64_GE) => return self.apply(&[F64; 2], I32).await,
            _ if op.between(op::I64_ADD, op::I64_ROTR) => return self.apply(&[I64; 2], I64).await,
            _ if op.between(op::F32_ADD, op::F32_COPYSIGN) => {
                return self.apply(&[F32; 2], F32).await;
            }
            _ if op.between(op::F64_ADD, op::F64_COPYSIGN) => {
                return self.apply(&[F64; 2], F64).await;
            }
            op::I32_EQZ
            | op::I32_CLZ
            | op::I32_CTZ
            | op::I32_POPCNT
            | op::I32_EXTEND8_S
            | op::I32_EXTEND16_S => (I32, I32),
            op::I64_CLZ
            | op::I64_CTZ
            | op::I64_POPCNT
            | op::I64_EXTEND8_S
            | op::I64_EXTEND16_S
            | op::I64_EXTEND32_S => (I64, I64),
            _ if op.between(op::F32_ABS, op::F32_SQRT) => (F32, F32),
            _ if op.between(op::F64_ABS, op::F64_SQRT) => (F64, F64),
            op::I64_EQZ | op::I32_WRAP_I64 => (I64, I32),
            op::I32_TRUNC_F32_S
            | op::I32_TRUNC_F32_U
            | op::I32_REINTERPRET_F32
            | op::I32_TRUNC_SAT_F32_S
            | op::I32_TRUNC_SAT_F32_U => (F32, I32),
            op::I32_TRUNC_F64_S
            | op::I32_TRUNC_F64_U
            | op::I32_TRUNC_SAT_F64_S
            | op::I32_TRUNC_SAT_F64_U => (F64, I32),
            op::I64_EXTEND_I32_S | op::I64_EXTEND_I32_U => (I32, I64),
            op::I64_TRUNC_F32_S
            | op::I64_TRUNC_F32_U
            | op::I64_TRUNC_SAT_F32_S
            | op::I64_TRUNC_SAT_F32_U => (F32, I64),
            op::I64_TRUNC_F64_S
            | op::I64_TRUNC_F64_U
            | op::I64_REINTERPRET_F64
            | op::I64_TRUNC_SAT_F64_S
            | op::I64_TRUNC_SAT_F64_U => (F64, I64),
            op::F32_CONVERT_I32_S | op::F32_CONVERT_I32_U | op::F32_REINTERPRET_I32 => (I32, F32),
            op::F32_CONVERT_I64_S | op::F32_CONVERT_I64_U => (I64, F32),
            op::F32_DEMOTE_F64 => (F64, F32),
            op::F64_CONVERT_I32_S | op::F64_CONVERT_I32_U => (I32, F64),
            op::F64_CONVERT_I64_S | op::F64_CONVERT_I64_U | op::F64_REINTERPRET_I64 => (I64, F64),
            op::F64_PROMOTE_F32 => (F32, F64),
            _ => return Err(Error::Invalid),
        };
        self.apply(&[arg], out).await
    }

    async fn lane(&mut self, operation: op::LaneOp, i: u32) -> Result<(), Error> {
        use op::{LaneOp, LaneShape};
        use willclimb_types::ValType::{F32, F64, I32, I64, V128};
        let (width, scalar) = match operation.shape() {
            LaneShape::I8 => (NaturalAlign::Bits8, I32),
            LaneShape::I16 => (NaturalAlign::Bits16, I32),
            LaneShape::I32 => (NaturalAlign::Bits32, I32),
            LaneShape::I64 => (NaturalAlign::Bits64, I64),
            LaneShape::F32 => (NaturalAlign::Bits32, F32),
            LaneShape::F64 => (NaturalAlign::Bits64, F64),
        };
        check(size(i)? < width.lanes()?)?;
        match operation {
            LaneOp::Replace(_) => self.apply(&[V128, scalar], V128).await,
            LaneOp::Extract(_) | LaneOp::ExtractI8Unsigned | LaneOp::ExtractI16Unsigned => {
                self.apply(&[V128], scalar).await
            }
        }
    }

    async fn vector(&mut self, op: Opcode) -> Result<(), Error> {
        use willclimb_types::ValType::{F32, F64, I32, I64, V128};
        match op {
            op::I8X16_SPLAT | op::I16X8_SPLAT | op::I32X4_SPLAT => self.apply(&[I32], V128).await,
            op::I64X2_SPLAT => self.apply(&[I64], V128).await,
            op::F32X4_SPLAT => self.apply(&[F32], V128).await,
            op::F64X2_SPLAT => self.apply(&[F64], V128).await,
            op::V128_ANY_TRUE
            | op::I8X16_ALL_TRUE
            | op::I8X16_BITMASK
            | op::I16X8_ALL_TRUE
            | op::I16X8_BITMASK
            | op::I32X4_ALL_TRUE
            | op::I32X4_BITMASK
            | op::I64X2_ALL_TRUE
            | op::I64X2_BITMASK => self.apply(&[V128], I32).await,
            op::V128_BITSELECT
            | op::F32X4_RELAXED_MADD
            | op::F32X4_RELAXED_NMADD
            | op::F64X2_RELAXED_MADD
            | op::F64X2_RELAXED_NMADD
            | op::I8X16_RELAXED_LANESELECT
            | op::I16X8_RELAXED_LANESELECT
            | op::I32X4_RELAXED_LANESELECT
            | op::I64X2_RELAXED_LANESELECT
            | op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S => self.apply(&[V128; 3], V128).await,
            op::I8X16_SHL
            | op::I8X16_SHR_S
            | op::I8X16_SHR_U
            | op::I16X8_SHL
            | op::I16X8_SHR_S
            | op::I16X8_SHR_U
            | op::I32X4_SHL
            | op::I32X4_SHR_S
            | op::I32X4_SHR_U
            | op::I64X2_SHL
            | op::I64X2_SHR_S
            | op::I64X2_SHR_U => self.apply(&[V128, I32], V128).await,
            op::V128_NOT
            | op::F32X4_DEMOTE_F64X2_ZERO
            | op::F64X2_PROMOTE_LOW_F32X4
            | op::I8X16_ABS
            | op::I8X16_NEG
            | op::I8X16_POPCNT
            | op::F32X4_CEIL
            | op::F32X4_FLOOR
            | op::F32X4_TRUNC
            | op::F32X4_NEAREST
            | op::F64X2_CEIL
            | op::F64X2_FLOOR
            | op::F64X2_TRUNC
            | op::I16X8_EXTADD_PAIRWISE_I8X16_S
            | op::I16X8_EXTADD_PAIRWISE_I8X16_U
            | op::I32X4_EXTADD_PAIRWISE_I16X8_S
            | op::I32X4_EXTADD_PAIRWISE_I16X8_U
            | op::I16X8_ABS
            | op::I16X8_NEG
            | op::I16X8_EXTEND_LOW_I8X16_S
            | op::I16X8_EXTEND_HIGH_I8X16_S
            | op::I16X8_EXTEND_LOW_I8X16_U
            | op::I16X8_EXTEND_HIGH_I8X16_U
            | op::F64X2_NEAREST
            | op::I32X4_ABS
            | op::I32X4_NEG
            | op::I32X4_EXTEND_LOW_I16X8_S
            | op::I32X4_EXTEND_HIGH_I16X8_S
            | op::I32X4_EXTEND_LOW_I16X8_U
            | op::I32X4_EXTEND_HIGH_I16X8_U
            | op::I64X2_ABS
            | op::I64X2_NEG
            | op::I64X2_EXTEND_LOW_I32X4_S
            | op::I64X2_EXTEND_HIGH_I32X4_S
            | op::I64X2_EXTEND_LOW_I32X4_U
            | op::I64X2_EXTEND_HIGH_I32X4_U
            | op::F32X4_ABS
            | op::F32X4_NEG
            | op::F32X4_SQRT
            | op::F64X2_ABS
            | op::F64X2_NEG
            | op::F64X2_SQRT
            | op::I32X4_TRUNC_SAT_F32X4_S
            | op::I32X4_TRUNC_SAT_F32X4_U
            | op::F32X4_CONVERT_I32X4_S
            | op::F32X4_CONVERT_I32X4_U
            | op::I32X4_TRUNC_SAT_F64X2_S_ZERO
            | op::I32X4_TRUNC_SAT_F64X2_U_ZERO
            | op::F64X2_CONVERT_LOW_I32X4_S
            | op::F64X2_CONVERT_LOW_I32X4_U
            | op::I32X4_RELAXED_TRUNC_F32X4_S
            | op::I32X4_RELAXED_TRUNC_F32X4_U
            | op::I32X4_RELAXED_TRUNC_F64X2_S_ZERO
            | op::I32X4_RELAXED_TRUNC_F64X2_U_ZERO => self.apply(&[V128], V128).await,
            _ => self.apply(&[V128; 2], V128).await,
        }
    }
}

async fn validate<H>(
    meter: &mut Meter<'_, H, impl Funding>,
    parsed: &mut Parsed<'_, H>,
) -> Result<Extents, Error>
where
    H: Storage,
{
    let mut sizes = Extents::default();
    let mut start = 0;
    let (mut intern, mut bodies) = parsed.intern(meter.host())?;
    while let Some(t) = intern.view().types.get(start) {
        let group = t.group;
        if group.start != start || group.len == 0 {
            return Err(Error::Capacity);
        }
        types(meter, &mut intern, group, &mut sizes).await?;
        start = group.end()?;
    }
    let view = intern.view();
    if view.types.len() != start {
        return Err(Error::Capacity);
    }
    let mut validator = Validator::new(meter, &view)?;
    // Keep the declaration and initializer frame off the worker stack
    // while validating function bodies on the same scratch and meter.
    pin!(validator.declarations(&mut sizes)).await?;
    for &f in view.funcs {
        pin!(validator.function(f, &mut sizes, &mut bodies)).await?;
    }
    if !bodies.done() || validator.openers.next().is_some() {
        return Err(Error::Capacity);
    }
    validator.stack.release()?;
    validator.labels.rows.release()?;
    validator.initialized.release()?;
    Ok(sizes)
}

/// Recursive groups are closed over earlier groups and their own binders.
/// Intern the group before comparing any of its members to supertypes.
async fn types<H>(
    meter: &mut Meter<'_, H, impl Funding>,
    intern: &mut Interning<'_>,
    group: Span,
    sizes: &mut Extents,
) -> Result<(), Error>
where
    H: Storage,
{
    let end = group.end()?;
    for i in group.start..end {
        meter.charge(1).await?;
        let v = intern.view();
        let t = v.types.get(i).ok_or(Error::Invalid)?;
        // Until interning, the canonical index is the declaration's own
        // ordinal. A swap inside one recursion group preserves its span.
        if t.canonical != index(i)? || t.group != group || t.depth != 1 {
            return Err(Error::Capacity);
        }
        // A member column can preserve its extent and enclosing declaration
        // while exchanging two compatible fields, parameters or results.
        let mut members = Reader::at(v.bytes, t.members).map_err(|_| Error::Capacity)?;
        match t.kind {
            Composite::Array(f) => {
                if members.field() != Ok(f) {
                    return Err(Error::Capacity);
                }
                check_value(f.ty.unpack(), end)?;
            }
            Composite::Struct(fields) => {
                sizes.struct_fields = sizes.struct_fields.max(fields.len);
                if members.length() != Ok(fields.len) {
                    return Err(Error::Capacity);
                }
                for f in v.fields(fields)? {
                    if members.field() != Ok(*f) {
                        return Err(Error::Capacity);
                    }
                    check_value(f.ty.unpack(), end)?;
                }
            }
            Composite::Func { params, results } => {
                sizes.parameters = sizes.parameters.max(params.len);
                sizes.results = sizes.results.max(results.len);
                for part in [params, results] {
                    if members.length() != Ok(part.len) {
                        return Err(Error::Capacity);
                    }
                    for &ty in v.values(part)? {
                        if members.valtype() != Ok(ty) {
                            return Err(Error::Capacity);
                        }
                        check_value(ty, end)?;
                    }
                }
            }
        }
        if let Some(p) = t.inheritance.parent() {
            check(size(p)? < i)?;
            let parent = get(v.types, p)?;
            check(!parent.inheritance.is_final())?;
            // Parent depth counts the root, so it equals the child's edge count.
            sizes.subtype_depth = sizes.subtype_depth.max(size(parent.depth)?);
            let depth = parent.depth.checked_add(1).ok_or(Error::Capacity)?;
            intern.depth(i, depth)?;
        }
    }
    let mut prior = 0;
    while prior < group.start {
        let v = intern.view();
        let prev = v.types.get(prior).ok_or(Error::Invalid)?.group;
        meter.charge(v.group_cost(group)?).await?;
        if v.group_matches(group, v, prev, |i, j| v.equivalent(i, j))? {
            for (i, j) in (group.start..end).zip(prev.start..prev.end()?) {
                intern.equivalent(i, j)?;
            }
            break;
        }
        prior = prev.end()?;
    }
    let v = intern.view();
    for t in group.slice(v.types)? {
        if let Some(i) = t.inheritance.parent() {
            composite_sub(meter, &v, t.kind, get(v.types, i)?.kind).await?;
        }
    }
    Ok(())
}

async fn composite_sub<H>(
    meter: &mut Meter<'_, H, impl Funding>,
    view: &View<'_>,
    child: Composite,
    parent: Composite,
) -> Result<(), Error>
where
    H: Storage,
{
    match (child, parent) {
        (Composite::Array(f), Composite::Array(g)) => field_sub(meter, view, f, g).await,
        (Composite::Struct(f), Composite::Struct(g)) => {
            check(f.len >= g.len)?;
            for (&x, &y) in view.fields(f)?.iter().zip(view.fields(g)?) {
                field_sub(meter, view, x, y).await?;
            }
            Ok(())
        }
        (
            Composite::Func {
                params: p,
                results: r,
            },
            Composite::Func {
                params: q,
                results: s,
            },
        ) => {
            sub_list(meter, view, view.values(q)?, view.values(p)?).await?;
            sub_list(meter, view, view.values(r)?, view.values(s)?).await
        }
        _ => Err(Error::Invalid),
    }
}

async fn field_sub<H>(
    m: &mut Meter<'_, H, impl Funding>,
    v: &View<'_>,
    a: Field,
    b: Field,
) -> Result<(), Error>
where
    H: Storage,
{
    check(a.mutable == b.mutable)?;
    packed_sub(m, v, a.ty, b.ty).await?;
    if a.mutable {
        packed_sub(m, v, b.ty, a.ty).await?;
    }
    Ok(())
}

async fn packed_sub<H>(
    m: &mut Meter<'_, H, impl Funding>,
    v: &View<'_>,
    a: Packed,
    b: Packed,
) -> Result<(), Error>
where
    H: Storage,
{
    if let (Packed::Value(x), Packed::Value(y)) = (a, b) {
        return subtype(m, v, x, y).await;
    }
    m.charge(1).await?;
    check(a == b)
}

async fn subtype<H>(
    m: &mut Meter<'_, H, impl Funding>,
    v: &View<'_>,
    a: ValType,
    b: ValType,
) -> Result<(), Error>
where
    H: Storage,
{
    if let ValType::Ref(RefType {
        heap: HeapType::Type(i),
        ..
    }) = a
    {
        m.charge(size(get(v.types, i)?.depth)?).await?;
    } else {
        m.charge(1).await?;
    }
    check(v.matches(a, b)?)
}

async fn sub_list<H>(
    m: &mut Meter<'_, H, impl Funding>,
    v: &View<'_>,
    a: &[ValType],
    b: &[ValType],
) -> Result<(), Error>
where
    H: Storage,
{
    check(a.len() == b.len())?;
    for (&x, &y) in a.iter().zip(b) {
        subtype(m, v, x, y).await?;
    }
    Ok(())
}

fn check_value(t: ValType, end: usize) -> Result<(), Error> {
    if let ValType::Ref(RefType {
        heap: HeapType::Type(i),
        ..
    }) = t
    {
        check(size(i)? < end)?;
    }
    Ok(())
}
