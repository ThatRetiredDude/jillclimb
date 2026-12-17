//! Core 3.0 validation with explicit operand and control stacks.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_decode::Reader;
use willclimb_sections::{Array, Funding, Image, Meter};
use willclimb_storage::Storage;
use willclimb_types::{
    Access, Block, Bounds, Composite, Error, Field, Func, HeapType, Immediate, Init, Instruction,
    Item, Local, MAX_MEMORY32_PAGES, MemArg, Mode, NaturalAlign, Opcode, PAGE_BYTES, Packed,
    RefType, Span, V128_BYTES, ValType, check, get, index, opcode as op, size,
};
use willclimb_view::View;

const MAX_MEMORY64_PAGES: u64 = 1 << (u64::BITS - PAGE_BYTES.trailing_zeros());
const SHUFFLE_INPUT_BYTES: usize = 2 * V128_BYTES;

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
    op: Opcode,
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
            limits(
                b,
                if b.wide {
                    MAX_MEMORY64_PAGES
                } else {
                    MAX_MEMORY32_PAGES
                },
            )?;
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
            op: op::BLOCK,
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
        Ok(if label.op == op::LOOP {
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
    async fn block(&mut self, op: Opcode, bt: Block) -> Result<(), Error> {
        if op == op::IF {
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
    async fn finish(&mut self, arm: Option<(Opcode, &'a [ValType])>) -> Result<(), Error> {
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
        if l.op == op::IF {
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

    async fn call(&mut self, op: Opcode, arg: Immediate) -> Result<(), Error> {
        let ty = match (op, arg) {
            (op::CALL | op::RETURN_CALL, Immediate::U32(i)) => get(self.view.funcs, i)?.ty,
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
                self.block(op, bt).await
            }
            (op::ELSE, _) => self.finish(Some((op, self.top()?.inputs))).await,
            (op::CATCH, Immediate::U32(tag)) => {
                self.finish(Some((op, view.signature(get(view.tags, tag)?)?.0)))
                    .await
            }
            (op::RETHROW, Immediate::U32(depth)) => {
                check(matches!(
                    self.enclosing(depth)?.op,
                    op::CATCH | op::CATCH_ALL
                ))?;
                self.diverge()
            }
            (op::END, _) => self.finish(None).await,
            (op::DELEGATE, Immediate::U32(depth)) => {
                self.finish(None).await?;
                self.enclosing(depth)?;
                Ok(())
            }
            (op::CATCH_ALL, _) => self.finish(Some((op, &[]))).await,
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

    async fn instruction(&mut self, i: Instruction) -> Result<(), Error> {
        let op = i.op;
        let view = self.view;
        match (op, i.arg) {
            _ if op.between(op::UNREACHABLE, op::RETURN)
                || matches!(op, op::DELEGATE | op::CATCH_ALL) =>
            {
                self.control(i).await
            }
            (_, arg) if op.between(op::CALL, op::RETURN_CALL_REF) => self.call(op, arg).await,
            (op::DROP, _) => {
                self.pop().await?;
                Ok(())
            }
            (op::SELECT, _) => self.select().await,
            (op::TYPED_SELECT, Immediate::List { start, count }) => {
                check(count == 1)?;
                let t = Reader::new(view.bytes, start).valtype()?;
                check_value(t, view.types.len())?;
                self.apply(&[t, t, ValType::I32], t).await
            }
            (op::TRY_TABLE, Immediate::Try(bt, pc, n)) => {
                self.catches(pc, n).await?;
                self.block(op, bt).await
            }
            (op::LOCAL_GET | op::LOCAL_SET | op::LOCAL_TEE, Immediate::U32(i)) => {
                let (t, set) = self.local(i).await?;
                if op == op::LOCAL_GET {
                    check(set)?;
                } else {
                    self.need(t).await?;
                    if !set {
                        self.initialized.push(self.meter, i).await?;
                    }
                }
                if op != op::LOCAL_SET {
                    self.push(t).await?;
                }
                Ok(())
            }
            (op::GLOBAL_GET, Immediate::U32(i)) => self.push(get(view.globals, i)?.ty).await,
            (op::GLOBAL_SET, Immediate::U32(i)) => {
                let g = get(view.globals, i)?;
                check(g.mutable)?;
                self.need(g.ty).await
            }
            (
                op::TABLE_GET | op::TABLE_SET | op::TABLE_GROW | op::TABLE_SIZE | op::TABLE_FILL,
                Immediate::U32(i),
            ) => {
                let t = get(view.tables, i)?;
                let addr = t.bounds.address();
                let e = ValType::Ref(t.ty);
                match op {
                    op::TABLE_GET => self.apply(&[addr], e).await,
                    op::TABLE_SET => self.need_all(&[addr, e]).await,
                    op::TABLE_GROW => self.apply(&[e, addr], addr).await,
                    op::TABLE_SIZE => self.push(addr).await,
                    _ => self.need_all(&[addr, e, addr]).await,
                }
            }
            (op::ATOMIC_FENCE, _) => Ok(()),
            (_, Immediate::Mem(arg)) => self.memory(op, arg).await,
            (op::MEMORY_SIZE | op::MEMORY_GROW | op::MEMORY_FILL, Immediate::U32(i)) => {
                let addr = get(view.memories, i)?.address();
                match op {
                    op::MEMORY_SIZE => self.push(addr).await,
                    op::MEMORY_GROW => self.apply(&[addr], addr).await,
                    _ => self.need_all(&[addr, ValType::I32, addr]).await,
                }
            }
            _ if op.between(op::I32_CONST, op::I64_EXTEND32_S)
                || op.between(op::I32_TRUNC_SAT_F32_S, op::I64_TRUNC_SAT_F64_U) =>
            {
                self.number(op).await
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
                check(func.declared)?;
                self.push(ValType::reference(false, HeapType::Type(func.ty)))
                    .await
            }
            (op::REF_EQ, _) => {
                self.apply(&[ValType::reference(true, HeapType::Eq); 2], ValType::I32)
                    .await
            }
            (op::REF_AS_NON_NULL, _) => {
                let s = self.non_null().await?;
                self.stack.push(self.meter, s).await
            }
            (op::BR_ON_NULL | op::BR_ON_NON_NULL, Immediate::U32(idx)) => {
                self.branch_ref(op, idx).await
            }
            (_, arg) if op.between(op::STRUCT_NEW, op::I31_GET_U) => self.gc(op, arg).await,
            (op::MEMORY_INIT | op::TABLE_INIT, Immediate::Pair(src, dst)) => {
                let addr = if op == op::MEMORY_INIT {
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
            (op::DATA_DROP, Immediate::U32(i)) => {
                get(view.data, i)?;
                Ok(())
            }
            (op::ELEM_DROP, Immediate::U32(i)) => {
                get(view.elements, i)?;
                Ok(())
            }
            (op::MEMORY_COPY | op::TABLE_COPY, Immediate::Pair(dst, src)) => {
                let (addr, src_bounds) = if op == op::MEMORY_COPY {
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
            (op::V128_CONST, Immediate::V128(_)) => self.push(ValType::V128).await,
            (op::I8X16_SHUFFLE, Immediate::V128(mask)) => {
                check(mask.iter().all(|&i| usize::from(i) < SHUFFLE_INPUT_BYTES))?;
                self.apply(&[ValType::V128; 2], ValType::V128).await
            }
            (_, Immediate::U32(i))
                if op.between(op::I8X16_EXTRACT_LANE_S, op::F64X2_REPLACE_LANE) =>
            {
                self.lane(op, i).await
            }
            (_, Immediate::None)
                if op.between(op::I8X16_SWIZZLE, op::F64X2_SPLAT)
                    || op.between(op::I8X16_EQ, op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S) =>
            {
                self.vector(op).await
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
    async fn gc(&mut self, op: Opcode, arg: Immediate) -> Result<(), Error> {
        let v = self.view;
        let i32t = ValType::I32;
        let object = |i| ValType::reference(true, HeapType::Type(i));
        let new = |i| ValType::reference(false, HeapType::Type(i));
        match (op, arg) {
            (op::STRUCT_NEW | op::STRUCT_NEW_DEFAULT, Immediate::U32(i)) => {
                for f in self.structure(i)?.iter().rev() {
                    self.meter.charge(1).await?;
                    if op == op::STRUCT_NEW {
                        self.need(f.ty.unpack()).await?;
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
                    self.need_all(&[object(i), field.ty.unpack()]).await
                } else {
                    check((op == op::STRUCT_GET) == matches!(field.ty, Packed::Value(_)))?;
                    self.apply(&[object(i)], field.ty.unpack()).await
                }
            }
            (op::ARRAY_NEW | op::ARRAY_NEW_DEFAULT, Immediate::U32(i)) => {
                let t = self.array(i)?.ty.unpack();
                self.need(i32t).await?;
                if op == op::ARRAY_NEW {
                    self.need(t).await?;
                } else {
                    check(t.defaultable())?;
                }
                self.push(new(i)).await
            }
            (op::ARRAY_NEW_FIXED, Immediate::Pair(i, n)) => {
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
            (
                op::ARRAY_NEW_DATA | op::ARRAY_NEW_ELEM | op::ARRAY_INIT_DATA | op::ARRAY_INIT_ELEM,
                Immediate::Pair(i, segment),
            ) => {
                let f = self.array(i)?;
                let ty = f.ty.unpack();
                if matches!(op, op::ARRAY_NEW_DATA | op::ARRAY_INIT_DATA) {
                    get(v.data, segment)?;
                    check(!matches!(ty, ValType::Ref(_)))?;
                } else {
                    self.sub(ValType::Ref(get(v.elements, segment)?.ty), ty)
                        .await?;
                }
                if matches!(op, op::ARRAY_INIT_DATA | op::ARRAY_INIT_ELEM) {
                    check(f.mutable)?;
                    self.need_all(&[object(i), i32t, i32t, i32t]).await
                } else {
                    self.apply(&[i32t, i32t], new(i)).await
                }
            }
            (op::ARRAY_GET | op::ARRAY_GET_S | op::ARRAY_GET_U, Immediate::U32(i)) => {
                let f = self.array(i)?;
                check((op == op::ARRAY_GET) == matches!(f.ty, Packed::Value(_)))?;
                self.apply(&[object(i), i32t], f.ty.unpack()).await
            }
            (op::ARRAY_SET | op::ARRAY_FILL, Immediate::U32(i)) => {
                let f = self.array(i)?;
                check(f.mutable)?;
                if op == op::ARRAY_FILL {
                    self.need(i32t).await?;
                }
                self.need_all(&[object(i), i32t, f.ty.unpack()]).await
            }
            (op::ARRAY_LEN, _) => {
                self.apply(&[ValType::reference(true, HeapType::Array)], i32t)
                    .await
            }
            (op::ARRAY_COPY, Immediate::Pair(i, j)) => {
                let dest = self.array(i)?;
                let src = self.array(j)?;
                check(dest.mutable)?;
                packed_sub(self.meter, &v, src.ty, dest.ty).await?;
                self.need_all(&[object(i), i32t, object(j), i32t, i32t])
                    .await
            }
            (
                op::REF_TEST_NON_NULL
                | op::REF_TEST_NULLABLE
                | op::REF_CAST_NON_NULL
                | op::REF_CAST_NULLABLE,
                Immediate::Heap(h),
            ) => {
                self.need(ValType::reference(true, v.top(h)?)).await?;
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
                self.branch_cast(op, target, from, to).await
            }
            (op::ANY_CONVERT_EXTERN | op::EXTERN_CONVERT_ANY, _) => {
                let (source, target) = if op == op::ANY_CONVERT_EXTERN {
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
            (op::REF_I31, _) => {
                self.apply(&[i32t], ValType::reference(false, HeapType::I31))
                    .await
            }
            (op::I31_GET_S | op::I31_GET_U, _) => {
                self.apply(&[ValType::reference(true, HeapType::I31)], i32t)
                    .await
            }
            _ => Err(Error::Invalid),
        }
    }

    async fn memory(&mut self, op: Opcode, arg: MemArg) -> Result<(), Error> {
        let m = get(self.view.memories, arg.memory)?;
        let addr = m.address();
        check(m.wide || u32::try_from(arg.offset).is_ok())?;
        if let Some(atomic) = willclimb_types::Atomic::decode(op) {
            use willclimb_types::AtomicKind;
            check(arg.align == atomic.align.exponent())?;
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
        let (access, natural) = Access::decode(op)?;
        check(arg.align <= natural.exponent())?;
        if matches!(access, Access::LoadLane | Access::StoreLane) {
            check(usize::from(arg.lane) < natural.lanes()?)?;
        }
        match access {
            Access::Load(ty) => self.apply(&[addr], ty).await,
            Access::Store(ty) => self.need_all(&[addr, ty]).await,
            Access::LoadLane => self.apply(&[addr, ValType::V128], ValType::V128).await,
            Access::StoreLane => self.need_all(&[addr, ValType::V128]).await,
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

    async fn lane(&mut self, op: Opcode, i: u32) -> Result<(), Error> {
        use willclimb_types::ValType::{F32, F64, I32, I64, V128};
        let (width, scalar) = match op {
            op::I8X16_EXTRACT_LANE_S | op::I8X16_EXTRACT_LANE_U | op::I8X16_REPLACE_LANE => {
                (NaturalAlign::Bits8, I32)
            }
            op::I16X8_EXTRACT_LANE_S | op::I16X8_EXTRACT_LANE_U | op::I16X8_REPLACE_LANE => {
                (NaturalAlign::Bits16, I32)
            }
            op::I32X4_EXTRACT_LANE | op::I32X4_REPLACE_LANE => (NaturalAlign::Bits32, I32),
            op::I64X2_EXTRACT_LANE | op::I64X2_REPLACE_LANE => (NaturalAlign::Bits64, I64),
            op::F32X4_EXTRACT_LANE | op::F32X4_REPLACE_LANE => (NaturalAlign::Bits32, F32),
            op::F64X2_EXTRACT_LANE | op::F64X2_REPLACE_LANE => (NaturalAlign::Bits64, F64),
            _ => return Err(Error::Invalid),
        };
        check(size(i)? < width.lanes()?)?;
        if matches!(
            op,
            op::I8X16_REPLACE_LANE
                | op::I16X8_REPLACE_LANE
                | op::I32X4_REPLACE_LANE
                | op::I64X2_REPLACE_LANE
                | op::F32X4_REPLACE_LANE
                | op::F64X2_REPLACE_LANE
        ) {
            self.apply(&[V128, scalar], V128).await
        } else {
            self.apply(&[V128], scalar).await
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
