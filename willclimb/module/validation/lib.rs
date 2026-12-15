//! Core 3.0 validation with explicit operand and control stacks.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_decode::Reader;
use willclimb_sections::{Array, Funding, Image, Meter};
use willclimb_storage::Storage;
use willclimb_types::{
    Block, Bounds, Composite, Error, Field, Func, HeapType, Immediate, Init, Instruction, Item,
    Local, MemArg, Mode, Packed, RefType, Span, ValType, check, get, index, size,
};
use willclimb_view::View;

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
    // Imports alias existing storage. Keep totals for definitions so that
    // instantiation can check its byte counts without a second module walk.
    // A saturated count cannot fit once converted to pages or value slots.
    pub defined_pages: u64,
    pub defined_elements: u64,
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

#[derive(Clone, Copy)]
struct Label<'a> {
    op: u32,
    inputs: &'a [ValType],
    outputs: Types<'a>,
    height: usize,
    initialized: usize,
    dead: bool,
}

#[derive(Clone, Copy)]
enum Slot {
    Value(ValType),
    Unknown,
    // Polymorphic ref.as_non_null still produces a reference, even if
    // the instruction has no input on the unreachable stack.
    Reference,
}

struct Validator<'a, 'h, 'm, H: Storage, F> {
    meter: &'m mut Meter<'h, H, F>,
    view: View<'a>,
    stack: Array<H, Slot>,
    labels: Array<H, Label<'a>>,
    initialized: Array<H, u32>,
    params: &'a [ValType],
    locals: &'a [Local],
    results: &'a [ValType],
}

impl<'a, 'h, 'm, H, F> Validator<'a, 'h, 'm, H, F>
where
    H: Storage,
    F: Funding,
{
    fn new(meter: &'m mut Meter<'h, H, F>, view: &View<'a>) -> Self {
        let host = meter.host;
        Self {
            meter,
            view: *view,
            stack: Array::new(host),
            labels: Array::new(host),
            initialized: Array::new(host),
            params: &[],
            locals: &[],
            results: &[],
        }
    }

    async fn module(&mut self, sizes: &mut Extents) -> Result<(), Error> {
        let v = self.view;
        for &tag in v.tags {
            check(v.signature(tag)?.1.is_empty())?;
        }
        for f in v.funcs {
            let (params, _) = v.signature(f.ty)?;
            sizes.locals = sizes.locals.max(params.len());
        }
        let mut imported_memories = 0usize;
        let mut imported_tables = 0usize;
        for import in v.imports {
            self.meter.charge(1).await?;
            let count = match import.item {
                Item::Memory(_) => &mut imported_memories,
                Item::Table(_) => &mut imported_tables,
                Item::Func(_) | Item::Tag(_) | Item::Global(_) => continue,
            };
            *count = count.checked_add(1).ok_or(Error::Capacity)?;
        }
        for (i, &b) in v.memories.iter().enumerate() {
            limits(b, if b.wide { 1 << 48 } else { 1 << 16 })?;
            sizes.initial_memory_pages = sizes.initial_memory_pages.max(b.min);
            sizes.declared_memory_pages = sizes.declared_memory_pages.max(b.max.unwrap_or(b.min));
            if i >= imported_memories {
                sizes.defined_pages = sizes.defined_pages.saturating_add(b.min);
            }
        }
        let imported_globals = v.globals.iter().take_while(|g| g.init.is_none()).count();
        for (i, t) in v.tables.iter().enumerate() {
            check_value(ValType::Ref(t.ty), v.types.len())?;
            limits(
                t.bounds,
                if t.bounds.wide {
                    u64::MAX
                } else {
                    u64::from(u32::MAX)
                },
            )?;
            sizes.initial_table_elements = sizes.initial_table_elements.max(t.bounds.min);
            if i >= imported_tables {
                sizes.defined_elements = sizes.defined_elements.saturating_add(t.bounds.min);
            }
            if let Some(pc) = t.init {
                self.constant(pc, ValType::Ref(t.ty), imported_globals)
                    .await?;
            } else {
                check(i < imported_tables || t.ty.nullable)?;
            }
        }
        for (idx, g) in v.globals.iter().enumerate() {
            check_value(g.ty, v.types.len())?;
            if let Some(pc) = g.init {
                self.constant(pc, g.ty, idx).await?;
            }
        }
        for d in v.data {
            if let Mode::Active { index, offset } = d.mode {
                self.constant(offset, get(v.memories, index)?.address(), v.globals.len())
                    .await?;
            }
        }
        for e in v.elements {
            sizes.segment_elements = sizes.segment_elements.max(e.items.len);
            let ty = ValType::Ref(e.ty);
            check_value(ty, v.types.len())?;
            if let Mode::Active { index, offset } = e.mode {
                let table = get(v.tables, index)?;
                self.sub(ty, ValType::Ref(table.ty)).await?;
                self.constant(offset, table.bounds.address(), v.globals.len())
                    .await?;
            }
            for &item in v.items(e.items)? {
                match item {
                    Init::Expr(pc) => self.constant(pc, ty, v.globals.len()).await?,
                    Init::Func(i) => {
                        self.sub(
                            ValType::reference(false, HeapType::Type(get(v.funcs, i)?.ty)),
                            ty,
                        )
                        .await?
                    }
                }
            }
        }
        if let Some(i) = v.start {
            let (p, r) = v.signature(get(v.funcs, i)?.ty)?;
            check(p.is_empty() && r.is_empty())?;
        }
        for (n, e) in v.exports.iter().enumerate() {
            match e.item {
                Item::Func(i) => {
                    get(v.funcs, i)?;
                }
                Item::Table(i) => {
                    get(v.tables, i)?;
                }
                Item::Global(i) => {
                    get(v.globals, i)?;
                }
                Item::Memory(i) => {
                    get(v.memories, i)?;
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
        for &f in v.funcs {
            if let Some(pc) = f.body {
                self.function(f, pc, sizes).await?;
            }
        }
        Ok(())
    }

    async fn function(&mut self, f: Func, pc: usize, sizes: &mut Extents) -> Result<(), Error> {
        (self.params, self.results) = self.view.signature(f.ty)?;
        self.locals = self.view.locals(f.locals)?;
        let mut locals = self.params.len();
        for l in self.locals {
            check_value(l.ty, self.view.types.len())?;
            locals = locals.checked_add(size(l.count)?).ok_or(Error::Capacity)?;
        }
        sizes.locals = sizes.locals.max(locals);
        self.expression(pc, Types::Many(self.results), None).await
    }

    async fn constant(&mut self, pc: usize, ty: ValType, globals: usize) -> Result<(), Error> {
        self.expression(pc, Types::One(ty), Some(globals)).await
    }

    async fn expression(
        &mut self,
        pc: usize,
        result: Types<'a>,
        constant: Option<usize>,
    ) -> Result<(), Error> {
        let root = Label {
            op: 2,
            inputs: &[],
            outputs: result,
            height: 0,
            initialized: 0,
            dead: false,
        };
        self.labels.push(self.meter, root).await?;
        let mut r = Reader::new(self.view.bytes, pc);
        while !self.labels.slice().is_empty() {
            self.meter.charge(1).await?;
            let instr = r.instruction()?;
            if let Some(n) = constant {
                match (instr.op, instr.arg) {
                    (
                        0x0b
                        | 0x41..=0x44
                        | 0xfd0c
                        | 0x6a..=0x6c
                        | 0x7c..=0x7e
                        | 0xd0
                        | 0xd2
                        | 0xfb00
                        | 0xfb01
                        | 0xfb06..=0xfb08
                        | 0xfb1a..=0xfb1c,
                        _,
                    ) => {}
                    (0x23, Immediate::U32(i)) => {
                        check(size(i)? < n && !get(self.view.globals, i)?.mutable)?;
                    }
                    _ => return Err(Error::Invalid),
                }
            }
            self.instruction(instr).await?;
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
        self.labels.slice().last().copied().ok_or(Error::Invalid)
    }
    fn enclosing(&self, index: u32) -> Result<Label<'a>, Error> {
        let labels = self.labels.slice();
        let i = labels
            .len()
            .checked_sub(size(index)?)
            .and_then(|i| i.checked_sub(1))
            .ok_or(Error::Invalid)?;
        labels.get(i).copied().ok_or(Error::Invalid)
    }
    fn label(&self, index: u32) -> Result<Types<'a>, Error> {
        let label = self.enclosing(index)?;
        Ok(if label.op == 3 {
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
        if self.stack.slice().len() == label.height {
            check(label.dead)?;
            return Ok(Slot::Unknown);
        }
        self.stack.pop().ok_or(Error::Invalid)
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
        let l = self.labels.edit().last_mut().ok_or(Error::Invalid)?;
        self.stack.truncate(l.height);
        l.dead = true;
        Ok(())
    }
    async fn block(&mut self, op: u32, bt: Block) -> Result<(), Error> {
        if op == 4 {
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
            op,
            inputs,
            outputs,
            height: self.stack.slice().len(),
            initialized: self.initialized.slice().len(),
            dead: false,
        };
        self.labels.push(self.meter, label).await?;
        self.push_all(inputs).await
    }
    async fn finish(&mut self, arm: Option<(u32, &'a [ValType])>) -> Result<(), Error> {
        let l = self.top()?;
        self.need_all(l.outputs.slice()).await?;
        check(self.stack.slice().len() == l.height)?;
        self.initialized.truncate(l.initialized);
        self.labels.pop().ok_or(Error::Invalid)?;
        if let Some((op, inputs)) = arm {
            self.labels
                .push(
                    self.meter,
                    Label {
                        op,
                        dead: false,
                        ..l
                    },
                )
                .await?;
            return self.push_all(inputs).await;
        }
        if l.op == 4 {
            // An omitted else arm passes through the block inputs.
            sub_list(self.meter, &self.view, l.inputs, l.outputs.slice()).await?;
        }
        if !self.labels.slice().is_empty() {
            self.push_all(l.outputs.slice()).await?;
        }
        Ok(())
    }
    async fn catches(&mut self, pc: usize, count: u32) -> Result<(), Error> {
        let mut r = Reader::new(self.view.bytes, pc);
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
        let mut r = Reader::new(self.view.bytes, pc);
        let top = self.top()?;
        let mut arity = None;
        for _ in 0..count {
            self.meter.charge(1).await?;
            let ts = self.label(r.u32()?)?;
            check(*arity.get_or_insert_with(|| ts.slice().len()) == ts.slice().len())?;
            let mut height = self.stack.slice().len();
            for &ty in ts.slice().iter().rev() {
                self.meter.charge(1).await?;
                if height == top.height {
                    check(top.dead)?;
                    break;
                }
                height = height.checked_sub(1).ok_or(Error::Invalid)?;
                self.compatible(*self.stack.slice().get(height).ok_or(Error::Invalid)?, ty)
                    .await?;
            }
        }
        self.diverge()
    }

    async fn call(&mut self, op: u32, arg: Immediate) -> Result<(), Error> {
        let ty = match (op, arg) {
            (0x10 | 0x12, Immediate::U32(i)) => get(self.view.funcs, i)?.ty,
            (0x11 | 0x13, Immediate::Pair(ty, i)) => {
                let t = get(self.view.tables, i)?;
                self.sub(ValType::Ref(t.ty), ValType::reference(true, HeapType::Func))
                    .await?;
                self.need(t.bounds.address()).await?;
                ty
            }
            (0x14 | 0x15, Immediate::U32(ty)) => {
                self.need(ValType::reference(true, HeapType::Type(ty)))
                    .await?;
                ty
            }
            _ => return Err(Error::Invalid),
        };
        let (params, results) = self.view.signature(ty)?;
        self.need_all(params).await?;
        if matches!(op, 0x12 | 0x13 | 0x15) {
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
    async fn local(&mut self, i: u32) -> Result<(ValType, bool), Error> {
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
                self.meter.charge(self.initialized.slice().len()).await?;
                return Ok((l.ty, self.initialized.slice().contains(&i)));
            };
            n = next;
        }
        Err(Error::Invalid)
    }
    async fn non_null(&mut self) -> Result<Slot, Error> {
        match self.pop().await? {
            Slot::Unknown | Slot::Reference => Ok(Slot::Reference),
            Slot::Value(ValType::Ref(t)) => Ok(Slot::Value(ValType::reference(false, t.heap))),
            Slot::Value(_) => Err(Error::Invalid),
        }
    }
    async fn branch_ref(&mut self, op: u32, i: u32) -> Result<(), Error> {
        let args = self.label(i)?;
        let val = self.non_null().await?;
        if op == 0xd5 {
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
        op: u32,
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
        let (taken, next) = if op == 0xfb18 {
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
            (0, _) => self.diverge(),
            (1, _) => Ok(()),
            (2..=4 | 6, Immediate::Block(bt)) => self.block(op, bt).await,
            (5, _) => self.finish(Some((op, self.top()?.inputs))).await,
            (7, Immediate::U32(tag)) => {
                self.finish(Some((op, view.signature(get(view.tags, tag)?)?.0)))
                    .await
            }
            (9, Immediate::U32(depth)) => {
                check(matches!(self.enclosing(depth)?.op, 7 | 0x19))?;
                self.diverge()
            }
            (0x0b, _) => self.finish(None).await,
            (0x18, Immediate::U32(depth)) => {
                self.finish(None).await?;
                self.enclosing(depth)?;
                Ok(())
            }
            (0x19, _) => self.finish(Some((op, &[]))).await,
            (8, Immediate::U32(tag)) => {
                self.need_all(view.signature(get(view.tags, tag)?)?.0)
                    .await?;
                self.diverge()
            }
            (0x0a, _) => {
                self.need(ValType::reference(true, HeapType::Exn)).await?;
                self.diverge()
            }
            (0x0c, Immediate::U32(i)) => {
                self.need_all(self.label(i)?.slice()).await?;
                self.diverge()
            }
            (0x0d, Immediate::U32(i)) => {
                self.need(ValType::I32).await?;
                let args = self.label(i)?;
                self.need_all(args.slice()).await?;
                self.push_all(args.slice()).await
            }
            (0x0e, Immediate::List { start, count }) => self.branch_table(start, count).await,
            (0x0f, _) => {
                self.need_all(self.results).await?;
                self.diverge()
            }
            _ => Err(Error::Invalid),
        }
    }

    async fn instruction(&mut self, i: Instruction) -> Result<(), Error> {
        let op = i.op;
        let view = self.view;
        match (op, i.arg) {
            (0..=0x0f | 0x18 | 0x19, _) => self.control(i).await,
            (0x10..=0x15, arg) => self.call(op, arg).await,
            (0x1a, _) => {
                self.pop().await?;
                Ok(())
            }
            (0x1b, _) => self.select().await,
            (0x1c, Immediate::List { start, count }) => {
                check(count == 1)?;
                let t = Reader::new(view.bytes, start).valtype()?;
                check_value(t, view.types.len())?;
                self.apply(&[t, t, ValType::I32], t).await
            }
            (0x1f, Immediate::Try(bt, pc, n)) => {
                self.catches(pc, n).await?;
                self.block(op, bt).await
            }
            (0x20..=0x22, Immediate::U32(i)) => {
                let (t, set) = self.local(i).await?;
                if op == 0x20 {
                    check(set)?;
                } else {
                    self.need(t).await?;
                    if !set {
                        self.initialized.push(self.meter, i).await?;
                    }
                }
                if op != 0x21 {
                    self.push(t).await?;
                }
                Ok(())
            }
            (0x23, Immediate::U32(i)) => self.push(get(view.globals, i)?.ty).await,
            (0x24, Immediate::U32(i)) => {
                let g = get(view.globals, i)?;
                check(g.mutable)?;
                self.need(g.ty).await
            }
            (0x25 | 0x26 | 0xfc0f..=0xfc11, Immediate::U32(i)) => {
                let t = get(view.tables, i)?;
                let addr = t.bounds.address();
                let e = ValType::Ref(t.ty);
                match op {
                    0x25 => self.apply(&[addr], e).await,
                    0x26 => self.need_all(&[addr, e]).await,
                    0xfc0f => self.apply(&[e, addr], addr).await,
                    0xfc10 => self.push(addr).await,
                    _ => self.need_all(&[addr, e, addr]).await,
                }
            }
            (0xff03, _) => Ok(()),
            (_, Immediate::Mem(arg)) => self.memory(op, arg).await,
            (0x3f | 0x40 | 0xfc0b, Immediate::U32(i)) => {
                let addr = get(view.memories, i)?.address();
                match op {
                    0x3f => self.push(addr).await,
                    0x40 => self.apply(&[addr], addr).await,
                    _ => self.need_all(&[addr, ValType::I32, addr]).await,
                }
            }
            (0x41..=0xc4 | 0xfc00..=0xfc07, _) => self.number(op).await,
            (0xd0, Immediate::Heap(h)) => {
                let t = ValType::reference(true, h);
                check_value(t, view.types.len())?;
                self.push(t).await
            }
            (0xd1, _) => {
                self.non_null().await?;
                self.push(ValType::I32).await
            }
            (0xd2, Immediate::U32(idx)) => {
                let func = get(view.funcs, idx)?;
                check(func.declared)?;
                self.push(ValType::reference(false, HeapType::Type(func.ty)))
                    .await
            }
            (0xd3, _) => {
                self.apply(&[ValType::reference(true, HeapType::Eq); 2], ValType::I32)
                    .await
            }
            (0xd4, _) => {
                let s = self.non_null().await?;
                self.stack.push(self.meter, s).await
            }
            (0xd5 | 0xd6, Immediate::U32(idx)) => self.branch_ref(op, idx).await,
            (0xfb00..=0xfb1e, arg) => self.gc(op, arg).await,
            (0xfc08 | 0xfc0c, Immediate::Pair(src, dst)) => {
                let addr = if op == 0xfc08 {
                    get(view.data, src)?;
                    get(view.memories, dst)?.address()
                } else {
                    let t = get(view.tables, dst)?;
                    self.sub(
                        ValType::Ref(get(view.elements, src)?.ty),
                        ValType::Ref(t.ty),
                    )
                    .await?;
                    t.bounds.address()
                };
                self.need_all(&[addr, ValType::I32, ValType::I32]).await
            }
            (0xfc09, Immediate::U32(i)) => {
                get(view.data, i)?;
                Ok(())
            }
            (0xfc0d, Immediate::U32(i)) => {
                get(view.elements, i)?;
                Ok(())
            }
            (0xfc0a | 0xfc0e, Immediate::Pair(dst, src)) => {
                let (addr, src_bounds) = if op == 0xfc0a {
                    (get(view.memories, dst)?, get(view.memories, src)?)
                } else {
                    let t = get(view.tables, dst)?;
                    let s = get(view.tables, src)?;
                    self.sub(ValType::Ref(s.ty), ValType::Ref(t.ty)).await?;
                    (t.bounds, s.bounds)
                };
                self.need_all(&[
                    addr.address(),
                    src_bounds.address(),
                    if addr.wide {
                        src_bounds.address()
                    } else {
                        ValType::I32
                    },
                ])
                .await
            }
            (0xfd0c, Immediate::V128(_)) => self.push(ValType::V128).await,
            (0xfd0d, Immediate::V128(mask)) => {
                check(mask.iter().all(|&i| i < 32))?;
                self.apply(&[ValType::V128; 2], ValType::V128).await
            }
            (0xfd15..=0xfd22, Immediate::U32(i)) => self.lane(op, i).await,
            (0xfd0e..=0xfd14 | 0xfd23..=0xfe13, Immediate::None) => self.vector(op).await,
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
    async fn gc(&mut self, op: u32, arg: Immediate) -> Result<(), Error> {
        let v = self.view;
        let i32t = ValType::I32;
        let object = |i| ValType::reference(true, HeapType::Type(i));
        let new = |i| ValType::reference(false, HeapType::Type(i));
        match (op, arg) {
            (0xfb00 | 0xfb01, Immediate::U32(i)) => {
                for f in self.structure(i)?.iter().rev() {
                    self.meter.charge(1).await?;
                    if op == 0xfb00 {
                        self.need(f.ty.unpack()).await?;
                    } else {
                        check(f.ty.unpack().defaultable())?;
                    }
                }
                self.push(new(i)).await
            }
            (0xfb02..=0xfb05, Immediate::Pair(i, idx)) => {
                let field = get(self.structure(i)?, idx)?;
                if op == 0xfb05 {
                    check(field.mutable)?;
                    self.need_all(&[object(i), field.ty.unpack()]).await
                } else {
                    check((op == 0xfb02) == matches!(field.ty, Packed::Value(_)))?;
                    self.apply(&[object(i)], field.ty.unpack()).await
                }
            }
            (0xfb06 | 0xfb07, Immediate::U32(i)) => {
                let t = self.array(i)?.ty.unpack();
                self.need(i32t).await?;
                if op == 0xfb06 {
                    self.need(t).await?;
                } else {
                    check(t.defaultable())?;
                }
                self.push(new(i)).await
            }
            (0xfb08, Immediate::Pair(i, n)) => {
                let t = self.array(i)?.ty.unpack();
                for _ in 0..n {
                    let label = self.top()?;
                    if self.stack.slice().len() == label.height && label.dead {
                        break;
                    }
                    self.need(t).await?;
                }
                self.push(new(i)).await
            }
            (0xfb09 | 0xfb0a | 0xfb12 | 0xfb13, Immediate::Pair(i, segment)) => {
                let f = self.array(i)?;
                let ty = f.ty.unpack();
                if matches!(op, 0xfb09 | 0xfb12) {
                    get(v.data, segment)?;
                    check(!matches!(ty, ValType::Ref(_)))?;
                } else {
                    self.sub(ValType::Ref(get(v.elements, segment)?.ty), ty)
                        .await?;
                }
                if op >= 0xfb12 {
                    check(f.mutable)?;
                    self.need_all(&[object(i), i32t, i32t, i32t]).await
                } else {
                    self.apply(&[i32t, i32t], new(i)).await
                }
            }
            (0xfb0b..=0xfb0d, Immediate::U32(i)) => {
                let f = self.array(i)?;
                check((op == 0xfb0b) == matches!(f.ty, Packed::Value(_)))?;
                self.apply(&[object(i), i32t], f.ty.unpack()).await
            }
            (0xfb0e | 0xfb10, Immediate::U32(i)) => {
                let f = self.array(i)?;
                check(f.mutable)?;
                if op == 0xfb10 {
                    self.need(i32t).await?;
                }
                self.need_all(&[object(i), i32t, f.ty.unpack()]).await
            }
            (0xfb0f, _) => {
                self.apply(&[ValType::reference(true, HeapType::Array)], i32t)
                    .await
            }
            (0xfb11, Immediate::Pair(i, j)) => {
                let dest = self.array(i)?;
                let src = self.array(j)?;
                check(dest.mutable)?;
                packed_sub(self.meter, &v, src.ty, dest.ty).await?;
                self.need_all(&[object(i), i32t, object(j), i32t, i32t])
                    .await
            }
            (0xfb14..=0xfb17, Immediate::Heap(h)) => {
                self.need(ValType::reference(true, v.top(h)?)).await?;
                self.push(if op < 0xfb16 {
                    i32t
                } else {
                    ValType::reference(op == 0xfb17, h)
                })
                .await
            }
            (_, Immediate::Cast { target, from, to }) => {
                self.branch_cast(op, target, from, to).await
            }
            (0xfb1a | 0xfb1b, _) => {
                let (source, target) = if op == 0xfb1a {
                    (HeapType::Extern, HeapType::Any)
                } else {
                    (HeapType::Any, HeapType::Extern)
                };
                let arg = self.pop().await?;
                self.compatible(arg, ValType::reference(true, source))
                    .await?;
                let nullable = matches!(arg,Slot::Value(ValType::Ref(t)) if t.nullable);
                self.push(ValType::reference(nullable, target)).await
            }
            (0xfb1c, _) => {
                self.apply(&[i32t], ValType::reference(false, HeapType::I31))
                    .await
            }
            (0xfb1d | 0xfb1e, _) => {
                self.apply(&[ValType::reference(true, HeapType::I31)], i32t)
                    .await
            }
            _ => Err(Error::Invalid),
        }
    }

    async fn memory(&mut self, op: u32, arg: MemArg) -> Result<(), Error> {
        let m = get(self.view.memories, arg.memory)?;
        let addr = m.address();
        check(m.wide || u32::try_from(arg.offset).is_ok())?;
        if let Some(atomic) = willclimb_types::Atomic::decode(op) {
            use willclimb_types::AtomicKind;
            check(arg.align == atomic.align)?;
            let ty = atomic.ty;
            return match atomic.kind {
                AtomicKind::Wait => self.apply(&[addr, ty, ValType::I64], ValType::I32).await,
                AtomicKind::Load => self.apply(&[addr], ty).await,
                AtomicKind::Store => self.need_all(&[addr, ty]).await,
                AtomicKind::CompareExchange => self.apply(&[addr, ty, ty], ty).await,
                AtomicKind::Notify
                | AtomicKind::Add
                | AtomicKind::Sub
                | AtomicKind::And
                | AtomicKind::Or
                | AtomicKind::Xor
                | AtomicKind::Exchange => self.apply(&[addr, ty], ty).await,
            };
        }
        let natural = match op {
            0x2c | 0x2d | 0x30 | 0x31 | 0x3a | 0x3c | 0xfd07 | 0xfd54 | 0xfd58 => 0,
            0x2e | 0x2f | 0x32 | 0x33 | 0x3b | 0x3d | 0xfd08 | 0xfd55 | 0xfd59 => 1,
            0x28 | 0x2a | 0x34 | 0x35 | 0x36 | 0x38 | 0x3e | 0xfd09 | 0xfd56 | 0xfd5a | 0xfd5c => 2,
            0x29 | 0x2b | 0x37 | 0x39 | 0xfd01..=0xfd06 | 0xfd0a | 0xfd57 | 0xfd5b | 0xfd5d => 3,
            0xfd00 | 0xfd0b => 4,
            _ => return Err(Error::Invalid),
        };
        check(arg.align <= natural)?;
        if matches!(op, 0xfd54..=0xfd5b) {
            check(arg.lane < 16u8.checked_shr(natural).ok_or(Error::Invalid)?)?;
        }
        let ty = match op {
            0x28 | 0x2c..=0x2f | 0x36 | 0x3a | 0x3b => ValType::I32,
            0x29 | 0x30..=0x35 | 0x37 | 0x3c..=0x3e => ValType::I64,
            0x2a | 0x38 => ValType::F32,
            0x2b | 0x39 => ValType::F64,
            _ => ValType::V128,
        };
        match op {
            0x36..=0x3e | 0xfd0b | 0xfd58..=0xfd5b => self.need_all(&[addr, ty]).await,
            0xfd54..=0xfd57 => self.apply(&[addr, ty], ty).await,
            _ => self.apply(&[addr], ty).await,
        }
    }

    async fn number(&mut self, op: u32) -> Result<(), Error> {
        use willclimb_types::ValType::{F32, F64, I32, I64};
        let (arg, out) = match op {
            0x41 => return self.push(I32).await,
            0x42 => return self.push(I64).await,
            0x43 => return self.push(F32).await,
            0x44 => return self.push(F64).await,
            0x46..=0x4f | 0x6a..=0x78 => return self.apply(&[I32; 2], I32).await,
            0x51..=0x5a => return self.apply(&[I64; 2], I32).await,
            0x5b..=0x60 => return self.apply(&[F32; 2], I32).await,
            0x61..=0x66 => return self.apply(&[F64; 2], I32).await,
            0x7c..=0x8a => return self.apply(&[I64; 2], I64).await,
            0x92..=0x98 => return self.apply(&[F32; 2], F32).await,
            0xa0..=0xa6 => return self.apply(&[F64; 2], F64).await,
            0x45 | 0x67..=0x69 | 0xc0 | 0xc1 => (I32, I32),
            0x79..=0x7b | 0xc2..=0xc4 => (I64, I64),
            0x8b..=0x91 => (F32, F32),
            0x99..=0x9f => (F64, F64),
            0x50 | 0xa7 => (I64, I32),
            0xa8 | 0xa9 | 0xbc | 0xfc00 | 0xfc01 => (F32, I32),
            0xaa | 0xab | 0xfc02 | 0xfc03 => (F64, I32),
            0xac | 0xad => (I32, I64),
            0xae | 0xaf | 0xfc04 | 0xfc05 => (F32, I64),
            0xb0 | 0xb1 | 0xbd | 0xfc06 | 0xfc07 => (F64, I64),
            0xb2 | 0xb3 | 0xbe => (I32, F32),
            0xb4 | 0xb5 => (I64, F32),
            0xb6 => (F64, F32),
            0xb7 | 0xb8 => (I32, F64),
            0xb9 | 0xba | 0xbf => (I64, F64),
            0xbb => (F32, F64),
            _ => return Err(Error::Invalid),
        };
        self.apply(&[arg], out).await
    }

    async fn lane(&mut self, op: u32, i: u32) -> Result<(), Error> {
        use willclimb_types::ValType::{F32, F64, I32, I64, V128};
        let (lanes, scalar) = match op {
            0xfd15..=0xfd17 => (16, I32),
            0xfd18..=0xfd1a => (8, I32),
            0xfd1b | 0xfd1c => (4, I32),
            0xfd1d | 0xfd1e => (2, I64),
            0xfd1f | 0xfd20 => (4, F32),
            _ => (2, F64),
        };
        check(i < lanes)?;
        if matches!(op, 0xfd17 | 0xfd1a | 0xfd1c | 0xfd1e | 0xfd20 | 0xfd22) {
            self.apply(&[V128, scalar], V128).await
        } else {
            self.apply(&[V128], scalar).await
        }
    }

    async fn vector(&mut self, op: u32) -> Result<(), Error> {
        use willclimb_types::ValType::{F32, F64, I32, I64, V128};
        match op {
            0xfd0f..=0xfd11 => self.apply(&[I32], V128).await,
            0xfd12 => self.apply(&[I64], V128).await,
            0xfd13 => self.apply(&[F32], V128).await,
            0xfd14 => self.apply(&[F64], V128).await,
            0xfd53 | 0xfd63 | 0xfd64 | 0xfd83 | 0xfd84 | 0xfda3 | 0xfda4 | 0xfdc3 | 0xfdc4 => {
                self.apply(&[V128], I32).await
            }
            0xfd52 | 0xfe05..=0xfe0c | 0xfe13 => self.apply(&[V128; 3], V128).await,
            0xfd6b..=0xfd6d | 0xfd8b..=0xfd8d | 0xfdab..=0xfdad | 0xfdcb..=0xfdcd => {
                self.apply(&[V128, I32], V128).await
            }
            0xfd4d
            | 0xfd5e..=0xfd62
            | 0xfd67..=0xfd6a
            | 0xfd74
            | 0xfd75
            | 0xfd7a
            | 0xfd7c..=0xfd81
            | 0xfd87..=0xfd8a
            | 0xfd94
            | 0xfda0
            | 0xfda1
            | 0xfda7..=0xfdaa
            | 0xfdc0
            | 0xfdc1
            | 0xfdc7..=0xfdca
            | 0xfde0
            | 0xfde1
            | 0xfde3
            | 0xfdec
            | 0xfded
            | 0xfdef
            | 0xfdf8..=0xfdff
            | 0xfe01..=0xfe04 => self.apply(&[V128], V128).await,
            _ => self.apply(&[V128; 2], V128).await,
        }
    }
}

pub async fn validate<H>(
    meter: &mut Meter<'_, H, impl Funding>,
    image: &mut Image<H>,
) -> Result<Extents, Error>
where
    H: Storage,
{
    check(!image.multiple_supers)?;
    let mut sizes = Extents::default();
    let mut start = 0;
    while let Some(t) = image.types.slice().get(start) {
        let group = t.group;
        check(group.start == start && group.len != 0)?;
        types(meter, image, group, &mut sizes).await?;
        start = group.end()?;
    }
    Validator::new(meter, &image.view())
        .module(&mut sizes)
        .await?;
    Ok(sizes)
}

/// Recursive groups are closed over earlier groups and their own binders.
/// Intern the group before comparing any of its members to supertypes.
async fn types<H>(
    meter: &mut Meter<'_, H, impl Funding>,
    image: &mut Image<H>,
    group: Span,
    sizes: &mut Extents,
) -> Result<(), Error>
where
    H: Storage,
{
    let end = group.end()?;
    for i in group.start..end {
        meter.charge(1).await?;
        let v = image.view();
        let t = v.types.get(i).ok_or(Error::Invalid)?;
        match t.kind {
            Composite::Array(f) => check_value(f.ty.unpack(), end)?,
            Composite::Struct(fields) => {
                sizes.struct_fields = sizes.struct_fields.max(fields.len);
                for f in v.fields(fields)? {
                    check_value(f.ty.unpack(), end)?;
                }
            }
            Composite::Func { params, results } => {
                sizes.parameters = sizes.parameters.max(params.len);
                sizes.results = sizes.results.max(results.len);
                for &ty in v.values(params)?.iter().chain(v.values(results)?) {
                    check_value(ty, end)?;
                }
            }
        }
        if let Some(p) = t.supertype {
            check(size(p)? < i)?;
            let parent = get(v.types, p)?;
            check(!parent.final_)?;
            // Parent depth counts the root, so it equals the child's edge count.
            sizes.subtype_depth = sizes.subtype_depth.max(parent.depth);
            let depth = parent.depth.checked_add(1).ok_or(Error::Capacity)?;
            image.types.edit().get_mut(i).ok_or(Error::Capacity)?.depth = depth;
        }
    }
    let mut prior = 0;
    while prior < group.start {
        let v = image.view();
        let prev = v.types.get(prior).ok_or(Error::Invalid)?.group;
        meter.charge(v.group_cost(group)?).await?;
        if v.group_matches(group, v, prev, |i, j| v.equivalent(i, j))? {
            for (i, j) in (group.start..end).zip(prev.start..prev.end()?) {
                image
                    .types
                    .edit()
                    .get_mut(i)
                    .ok_or(Error::Capacity)?
                    .canonical = index(j)?;
            }
            break;
        }
        prior = prev.end()?;
    }
    let v = image.view();
    for t in group.slice(v.types)? {
        if let Some(i) = t.supertype {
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
        m.charge(get(v.types, i)?.depth).await?;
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

fn limits(b: Bounds, max: u64) -> Result<(), Error> {
    check(b.min <= max && b.max.is_none_or(|n| n <= max && b.min <= n))
}
