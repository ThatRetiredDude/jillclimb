//! Wasm store and inter-module links. A task borrows validated code from
//! its embedder, retains state between calls, and owns the store across awaits.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use climb_credit::{Policy, Resource};
use willclimb_aggregate::{Context, Heap, Object};
use willclimb_decode::{Reader, decode};
use willclimb_memory::{PAGE, access, address, range, size, zero};
use willclimb_module::Module;
use willclimb_numeric::numeric;
use willclimb_snapshot::{
    Checkpoint, Input, Output, Record, SNAPSHOT_VERSION, SnapshotReader, SnapshotWriter,
};
use willclimb_stack::Stack;
use willclimb_task::{Error, Host, List, Task, add, ix, mul, sub};
use willclimb_types::{
    Bounds, Composite, Global, HeapType, Immediate, Init, Instruction, Item, Mode, Packed, RefType,
    Span, ValType,
};
use willclimb_value::{Extern, Reference, Trap, Value};
use willclimb_view::View;

// The snapshot reader and writer must agree on the order of every list.
// Keep reusable capacity: losing it changes future grant requests.
macro_rules! capacities {
    ($($($path:ident).+),+ $(,)?) => {
        fn write_capacities(&self, out:&mut Output<'_,H,impl SnapshotWriter>) -> Result<(),Error> {
            $(out.count(self.$($path).+.capacity())?;)+
            Ok(())
        }
        async fn read_capacities(&mut self, input:&mut Input<'_,H,impl SnapshotReader>)->Result<(),Error>{
            $(self.$($path).+.reserve(&mut self.task,input.count()?).await?;)+
            Ok(())
        }
    };
}

/// Handles, including reference values, are local to their issuing store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Instance(usize);

pub struct Store<'a, H: Host> {
    task: Task<'a, H>,
    ready: bool,
    modules: List<H, Linked<'a>>,
    addresses: List<H, usize>,
    functions: List<H, Function>,
    globals: List<H, Variable>,
    memories: List<H, Memory<H>>,
    tables: List<H, Table<H>>,
    tags: List<H, Tag>,
    data: List<H, Span>,
    elements: List<H, Span>,
    items: List<H, Value>,
    identities: List<H, usize>,
    heap: Heap<H>,
    wrapped: List<H, Reference>,
    exceptions: List<H, Exception>,
    payloads: List<H, Value>,
    stack: Stack<H>,
}
impl<'a, H: Host> Store<'a, H> {
    pub fn new(host: &'a H, policy: Policy) -> Self {
        Self {
            task: Task::new(host, policy),
            ready: true,
            heap: Heap::new(host),
            stack: Stack::new(host),
            modules: List::new(host),
            addresses: List::new(host),
            functions: List::new(host),
            globals: List::new(host),
            memories: List::new(host),
            tables: List::new(host),
            tags: List::new(host),
            data: List::new(host),
            elements: List::new(host),
            items: List::new(host),
            identities: List::new(host),
            wrapped: List::new(host),
            exceptions: List::new(host),
            payloads: List::new(host),
        }
    }
    pub const fn spent(&self) -> usize {
        self.task.spent()
    }
    pub const fn live(&self) -> usize {
        self.task.live()
    }
    pub const fn policy(&self) -> &Policy {
        &self.task.policy
    }

    /// Capture one idle store. Authenticate the returned checkpoint and
    /// stream together. Code and host authority come from the restoring host.
    pub fn snapshot(&self, writer: &mut impl SnapshotWriter) -> Result<Checkpoint, Error> {
        self.check()?;
        let mut out = Output::new(&self.task, writer);
        out.count(ix(SNAPSHOT_VERSION)?)?;
        out.count(self.modules.count())?;
        self.write_capacities(&mut out)?;
        for owner in 0..self.modules.count() {
            self.write_instance(owner, &mut out)?;
        }
        out.count(self.heap.objects.count())?;
        for obj in self.heap.objects.read() {
            out.count(obj.owner)?;
            out.count(ix(obj.ty)?)?;
            out.count(obj.fields.len)?;
            out.values(obj.fields.slice(self.heap.cells.read())?)?;
        }
        out.count(self.wrapped.count())?;
        for r in self.wrapped.read() {
            out.put(Record::Value(Value::Ref(*r)))?;
        }
        out.count(self.exceptions.count())?;
        for ex in self.exceptions.read() {
            out.count(ex.tag)?;
            out.values(ex.payload.slice(self.payloads.read())?)?;
        }
        self.task.check()?;
        Ok(out.checkpoint)
    }

    fn write_instance(
        &self,
        owner: usize,
        out: &mut Output<'_, H, impl SnapshotWriter>,
    ) -> Result<(), Error> {
        let linked = self.modules.at(owner)?;
        let v = linked.view;
        out.put(Record::Bytes(v.bytes))?;
        let mut memories = 0;
        let mut tables = 0;
        for imp in v.imports {
            let addr = self.addr(owner, imp.item)?;
            let binding = match imp.item {
                Item::Func(i) => {
                    let f = self.functions.get(addr)?;
                    if f.owner == owner && f.index == i {
                        Extern::Host(f.host.ok_or(Error::InvalidState)?)
                    } else {
                        Extern::Func(addr)
                    }
                }
                Item::Memory(_) => {
                    memories = add(memories, 1)?;
                    Extern::Memory(addr)
                }
                Item::Table(_) => {
                    tables = add(tables, 1)?;
                    Extern::Table(addr)
                }
                Item::Tag(_) => Extern::Tag(addr),
                Item::Global(_) => Extern::Global(addr),
            };
            out.put(Record::Binding(binding))?;
        }
        for (i, global) in v.globals.iter().enumerate() {
            if global.init.is_some() {
                let addr = self.addr(owner, Item::Global(index(i)?))?;
                out.put(Record::Value(self.globals.get(addr)?.value))?;
            }
        }
        for i in memories..v.memories.len() {
            let addr = self.addr(owner, Item::Memory(index(i)?))?;
            out.put(Record::Bytes(self.memories.at(addr)?.bytes.read()))?;
        }
        for i in tables..v.tables.len() {
            let addr = self.addr(owner, Item::Table(index(i)?))?;
            let items = self.tables.at(addr)?.items.read();
            out.count(items.len())?;
            out.values(items)?;
        }
        for i in 0..v.data.len() {
            out.count(self.data.get(add(linked.data, i)?)?.len)?;
        }
        for (i, e) in v.elements.iter().enumerate() {
            let seg = self.elements.get(add(linked.elements, i)?)?;
            out.count(seg.len)?;
            let span = Span {
                start: seg.start,
                len: e.items.len,
            };
            out.values(span.slice(self.items.read())?)?;
        }
        Ok(())
    }

    /// Supply the validated modules in allocation order. Authorize each
    /// host binding explicitly. Start functions and initializers never run.
    pub async fn restore(
        host: &'a H,
        mut policy: Policy,
        checkpoint: &Checkpoint,
        modules: &[&'a Module<H>],
        reader: &mut impl SnapshotReader,
        mut authorize: impl FnMut(Instance, &str, &str, u32) -> Option<u32> + Send,
    ) -> Result<Self, Error> {
        if checkpoint.version != SNAPSHOT_VERSION {
            return Err(Error::SnapshotVersion);
        }
        for &resource in Resource::ALL {
            policy.set(
                resource,
                policy
                    .limit(resource)
                    .min(checkpoint.policy.limit(resource)),
            );
        }
        let mut store = Self::new(host, policy);
        store
            .task
            .begin_restore(checkpoint.fuel, checkpoint.memory, checkpoint.bytes)?;
        let mut input = Input::new(host, reader, checkpoint.bytes);
        if input.count()? != ix(SNAPSHOT_VERSION)? {
            return Err(Error::SnapshotVersion);
        }
        if input.count()? != modules.len() {
            return Err(Error::SnapshotIdentity);
        }
        store.task.bound(Resource::Modules, modules.len())?;
        pin!(store.read_capacities(&mut input)).await?;
        for module in modules {
            pin!(store.read_instance(module, &mut input, &mut authorize)).await?;
        }
        store.read_heap(&mut input)?;
        input.end()?;
        pin!(store.check_values()).await?;
        store.task.end_restore(checkpoint.fuel)?;
        Ok(store)
    }
    capacities!(
        modules,
        addresses,
        functions,
        globals,
        memories,
        tables,
        tags,
        data,
        elements,
        items,
        identities,
        heap.objects,
        heap.cells,
        wrapped,
        exceptions,
        payloads,
        stack.values,
        stack.frames,
        stack.labels,
    );

    async fn read_instance(
        &mut self,
        module: &'a Module<H>,
        input: &mut Input<'_, H, impl SnapshotReader>,
        authorize: &mut (impl FnMut(Instance, &str, &str, u32) -> Option<u32> + Send),
    ) -> Result<(), Error> {
        let v = module.view();
        if input.bytes()? != v.bytes {
            return Err(Error::SnapshotIdentity);
        }
        let owner = self.register(module).await?;
        for imp in v.imports {
            let mut binding = input.binding()?;
            if let Extern::Host(key) = binding {
                let key = authorize(Instance(owner), v.name(imp.module)?, v.name(imp.name)?, key)
                    .ok_or(Error::Unlinkable)?;
                binding = Extern::Host(key);
            }
            let addr = self
                .resolve(owner, imp.item, binding)
                .await?
                .ok_or(Error::SnapshotIdentity)?;
            self.bind(owner, imp.item, addr)?;
        }
        self.define_functions(owner).await?;
        for (i, ty) in v.globals.iter().copied().enumerate() {
            if ty.init.is_some() {
                self.bind(owner, Item::Global(index(i)?), self.globals.count())?;
                self.globals.put(Variable {
                    owner,
                    ty,
                    value: input.value()?,
                })?;
            }
        }
        self.read_blocks(owner, input).await?;
        for d in v.data {
            let len = segment_length(input.count()?, d.bytes.len)?;
            self.data.put(Span {
                start: d.bytes.start,
                len,
            })?;
        }
        for e in v.elements {
            let len = segment_length(input.count()?, e.items.len)?;
            self.elements.put(Span {
                start: self.items.count(),
                len,
            })?;
            input.values(&mut self.items, e.items.len)?;
        }
        Ok(())
    }
    async fn read_blocks(
        &mut self,
        owner: usize,
        input: &mut Input<'_, H, impl SnapshotReader>,
    ) -> Result<(), Error> {
        let v = self.view(owner)?;
        for (i, bounds) in v.memories.iter().copied().enumerate() {
            let item = Item::Memory(index(i)?);
            if self.addr(owner, item)? != usize::MAX {
                continue;
            }
            let saved = input.bytes()?;
            check_length(bounds, saved.len(), PAGE)?;
            let mut bytes = List::new(self.task.host);
            bytes.fill(&mut self.task, saved.len(), 0).await?;
            copy_slice(Some(bytes.write()), Some(saved))?;
            self.bind(owner, item, self.memories.count())?;
            self.memories.put(Memory { bounds, bytes })?;
        }
        for (i, t) in v.tables.iter().enumerate() {
            let item = Item::Table(index(i)?);
            if self.addr(owner, item)? != usize::MAX {
                continue;
            }
            let len = input.count()?;
            check_length(t.bounds, len, 1)?;
            let mut items = List::new(self.task.host);
            items.reserve(&mut self.task, len).await?;
            input.values(&mut items, len)?;
            self.bind(owner, item, self.tables.count())?;
            self.tables.put(Table {
                owner,
                bounds: t.bounds,
                ty: t.ty,
                items,
            })?;
        }
        Ok(())
    }
    fn read_heap(&mut self, input: &mut Input<'_, H, impl SnapshotReader>) -> Result<(), Error> {
        for _ in 0..input.count()? {
            let owner = input.count()?;
            let ty = index(input.count()?)?;
            let len = input.count()?;
            // Wasm array lengths and struct field counts must fit u32.
            u32::try_from(len).map_err(|_| Error::SnapshotIdentity)?;
            let start = self.heap.cells.count();
            self.heap.objects.put(Object {
                owner,
                ty,
                fields: Span { start, len },
            })?;
            input.values(&mut self.heap.cells, len)?;
        }
        for _ in 0..input.count()? {
            let value = input.value()?;
            let Value::Ref(r @ (Reference::I31(_) | Reference::Array(_) | Reference::Struct(_))) =
                value
            else {
                return Err(Error::SnapshotIdentity);
            };
            self.wrapped.put(r)?;
        }
        for _ in 0..input.count()? {
            let tag = input.count()?;
            let t = self.tags.get(tag)?;
            let len = self.view(t.owner)?.signature(t.ty)?.0.len();
            let start = self.payloads.count();
            self.exceptions.put(Exception {
                tag,
                payload: Span { start, len },
            })?;
            input.values(&mut self.payloads, len)?;
        }
        Ok(())
    }
    async fn expect_value(&mut self, owner: usize, v: Value, ty: ValType) -> Result<(), Error> {
        self.task.charge(1).await?;
        if !self.accept(owner, v, ty).await? {
            return Err(Error::SnapshotIdentity);
        }
        Ok(())
    }
    /// References may point forward, including across imported tables. Check
    /// them after reconstructing every object and before publishing the store.
    async fn check_values(&mut self) -> Result<(), Error> {
        for i in 0..self.globals.count() {
            let g = self.globals.get(i)?;
            self.expect_value(g.owner, g.value, g.ty.ty).await?;
        }
        for i in 0..self.tables.count() {
            let t = self.tables.at(i)?;
            let (owner, ty, len) = (t.owner, ValType::Ref(t.ty), t.items.count());
            for j in 0..len {
                self.expect_value(owner, self.tables.at(i)?.items.get(j)?, ty)
                    .await?;
            }
        }
        for owner in 0..self.modules.count() {
            let m = self.modules.get(owner)?;
            for (i, e) in m.view.elements.iter().enumerate() {
                let span = self.elements.get(add(m.elements, i)?)?;
                for j in 0..e.items.len {
                    self.expect_value(
                        owner,
                        self.items.get(add(span.start, j)?)?,
                        ValType::Ref(e.ty),
                    )
                    .await?;
                }
            }
        }
        for i in 0..self.wrapped.count() {
            self.expect_value(
                0,
                Value::Ref(self.wrapped.get(i)?),
                ValType::reference(false, HeapType::Eq),
            )
            .await?;
        }
        for i in 0..self.exceptions.count() {
            let e = self.exceptions.get(i)?;
            let t = self.tags.get(e.tag)?;
            let params = self.view(t.owner)?.signature(t.ty)?.0;
            for (j, ty) in params.iter().copied().enumerate() {
                self.expect_value(t.owner, self.payloads.get(add(e.payload.start, j)?)?, ty)
                    .await?;
            }
        }
        self.check_objects().await
    }
    async fn check_objects(&mut self) -> Result<(), Error> {
        for i in 0..self.heap.objects.count() {
            let obj = self.heap.objects.get(i)?;
            let v = self.view(obj.owner)?;
            let kind = get(v.types, obj.ty)?.kind;
            let fields = match kind {
                Composite::Struct(fields) if fields.len == obj.fields.len => v.fields(fields)?,
                Composite::Array(_) => &[],
                Composite::Struct(_) | Composite::Func { .. } => {
                    return Err(Error::SnapshotIdentity);
                }
            };
            for j in 0..obj.fields.len {
                let field = if let Composite::Array(f) = kind {
                    f
                } else {
                    *fields.get(j).ok_or(Error::SnapshotIdentity)?
                };
                let val = self.heap.cells.get(add(obj.fields.start, j)?)?;
                self.expect_value(obj.owner, val, field.ty.unpack()).await?;
                if (field.ty == Packed::I8 && u8::try_from(val.i32()?).is_err())
                    || (field.ty == Packed::I16 && u16::try_from(val.i32()?).is_err())
                {
                    return Err(Error::SnapshotIdentity);
                }
            }
        }
        Ok(())
    }

    fn view(&self, owner: usize) -> Result<View<'a>, Error> {
        Ok(self.modules.at(owner)?.view)
    }
    fn addr(&self, owner: usize, item: Item) -> Result<usize, Error> {
        self.addresses.get(self.modules.at(owner)?.slot(item)?)
    }
    fn bind(&mut self, owner: usize, item: Item, addr: usize) -> Result<(), Error> {
        *self.addresses.edit(self.modules.at(owner)?.slot(item)?)? = addr;
        Ok(())
    }
    pub fn export(&self, instance: Instance, name: &str) -> Option<Extern> {
        let view = self.view(instance.0).ok()?;
        let item = view
            .exports
            .iter()
            .find(|e| view.name(e.name) == Ok(name))?
            .item;
        let addr = self.addr(instance.0, item).ok()?;
        Some(match item {
            Item::Func(_) => Extern::Func(addr),
            Item::Global(_) => Extern::Global(addr),
            Item::Memory(_) => Extern::Memory(addr),
            Item::Table(_) => Extern::Table(addr),
            Item::Tag(_) => Extern::Tag(addr),
        })
    }
    pub fn global(&self, export: Extern) -> Result<Value, Error> {
        self.check()?;
        let Extern::Global(i) = export else {
            return Err(Error::Argument);
        };
        Ok(self.globals.get(i)?.value)
    }
    pub fn memory(&self, export: Extern) -> Result<&[u8], Error> {
        self.check()?;
        let Extern::Memory(i) = export else {
            return Err(Error::Argument);
        };
        Ok(self.memories.at(i)?.bytes.read())
    }
    fn check(&self) -> Result<(), Error> {
        if !self.ready {
            return Err(Error::InvalidState);
        }
        self.task.check()
    }
    fn canonical(&self, owner: usize, ty: u32) -> Result<usize, Error> {
        self.identities
            .get(add(self.modules.at(owner)?.types, ix(ty)?)?)
    }
    fn same(&self, a: usize, i: u32, b: usize, j: u32) -> bool {
        matches!((self.canonical(a,i),self.canonical(b,j)),(Ok(first),Ok(second)) if first==second)
    }
    async fn subtype(
        &mut self,
        left: usize,
        a: ValType,
        right: usize,
        b: ValType,
    ) -> Result<bool, Error> {
        let v = self.view(left)?;
        if let ValType::Ref(RefType {
            heap: HeapType::Type(ty),
            ..
        }) = a
        {
            self.task.charge(get(v.types, ty)?.depth).await?;
        }
        Ok(v.subtype(a, self.view(right)?, b, |i, j| self.same(left, i, right, j))?)
    }
    async fn identify(&mut self, owner: usize) -> Result<(), Error> {
        let view = self.view(owner)?;
        self.identities
            .room(&mut self.task, view.types.len())
            .await?;
        for (i, t) in view.types.iter().enumerate() {
            if t.group.start != i {
                continue;
            }
            let equiv = ix(t.canonical)?;
            let mut first = self.identities.count();
            if equiv < i {
                first = self.canonical(owner, t.canonical)?;
            } else {
                'search: for other in 0..owner {
                    let prev = self.view(other)?;
                    self.task.charge(add(prev.types.len(), 1)?).await?;
                    for (j, p) in prev.types.iter().enumerate() {
                        if j != p.group.start || p.group.len != t.group.len {
                            continue;
                        }
                        self.task.charge(t.cost).await?;
                        if view.group_matches(t.group, prev, p.group, |x, y| {
                            self.same(owner, x, other, y)
                        })? {
                            first = self.canonical(other, index(j)?)?;
                            break 'search;
                        }
                    }
                }
            }
            for k in 0..t.group.len {
                self.identities.put(add(first, k)?)?;
            }
        }
        Ok(())
    }

    /// The callback resolves only explicitly granted names. Active segments
    /// and start functions may have visible effects even if instantiation traps.
    pub async fn instantiate(
        &mut self,
        module: &'a Module<H>,
        resolve: impl FnMut(&Self, &str, &str) -> Option<Extern> + Send,
    ) -> Result<Instance, Error> {
        self.check()?;
        self.ready = false;
        let result = pin!(self.create(module, resolve)).await;
        self.finish(&result);
        result
    }
    fn finish<T>(&mut self, result: &Result<T, Error>) {
        self.ready = match result {
            Ok(_)
            | Err(
                Error::Trap(_)
                | Error::Exception(_)
                | Error::Exhaustion
                | Error::Unlinkable
                | Error::Argument,
            ) => true,
            Err(
                Error::Cancelled
                | Error::Limit(_)
                | Error::Host(_)
                | Error::Allocation
                | Error::Overflow
                | Error::InvalidState
                | Error::Pump(_)
                | Error::SnapshotIdentity
                | Error::SnapshotVersion,
            ) => false,
        };
        if result.is_err() {
            self.stack.clear();
        }
    }
    async fn create(
        &mut self,
        module: &'a Module<H>,
        mut resolve: impl FnMut(&Self, &str, &str) -> Option<Extern> + Send,
    ) -> Result<Instance, Error> {
        let base = self.addresses.count();
        let types = self.identities.count();
        let funcs = self.functions.count();
        let owner = self.register(module).await?;
        let v = self.view(owner)?;
        for import in v.imports {
            self.task.check()?;
            let external = resolve(self, v.name(import.module)?, v.name(import.name)?);
            self.task.check()?;
            let addr = if let Some(external) = external {
                self.resolve(owner, import.item, external).await?
            } else {
                None
            };
            let Some(addr) = addr else {
                self.modules.truncate(owner);
                self.functions.truncate(funcs);
                self.identities.truncate(types);
                self.addresses.truncate(base);
                return Err(Error::Unlinkable);
            };
            self.bind(owner, import.item, addr)?;
        }
        pin!(self.allocate(owner)).await?;
        pin!(self.initialize(owner)).await?;
        if let Some(start) = v.start {
            let addr = self.addr(owner, Item::Func(start))?;
            pin!(self.run(addr)).await?;
        }
        self.task.check()?;
        Ok(Instance(owner))
    }
    async fn register(&mut self, module: &'a Module<H>) -> Result<usize, Error> {
        let v = module.view();
        let owner = self.modules.count();
        self.task.bound(Resource::Modules, add(owner, 1)?)?;
        self.task.bound(Resource::BytecodeBytes, v.bytes.len())?;
        self.task.charge(v.bytes.len()).await?;
        self.stack.clear();
        let base = self.addresses.count();
        let types = self.identities.count();
        let linked = Linked::new(&v, base, types, self.data.count(), self.elements.count())?;
        self.addresses
            .fill(&mut self.task, sub(linked.end, base)?, usize::MAX)
            .await?;
        self.modules.push(&mut self.task, linked).await?;
        self.identify(owner).await?;
        Ok(owner)
    }
    async fn resolve(
        &mut self,
        owner: usize,
        item: Item,
        external: Extern,
    ) -> Result<Option<usize>, Error> {
        let v = self.view(owner)?;
        let (addr, valid) = match (item, external) {
            (Item::Func(i), Extern::Host(key)) => {
                let addr = self.functions.count();
                self.functions
                    .push(
                        &mut self.task,
                        Function {
                            owner,
                            index: i,
                            host: Some(key),
                        },
                    )
                    .await?;
                (addr, true)
            }
            (Item::Func(i), Extern::Func(addr)) => {
                let f = self.functions.get(addr)?;
                let ty = get(self.view(f.owner)?.funcs, f.index)?.ty;
                (
                    addr,
                    self.subtype(f.owner, defined(ty), owner, defined(get(v.funcs, i)?.ty))
                        .await?,
                )
            }
            (Item::Tag(i), Extern::Tag(addr)) => {
                let tag = self.tags.get(addr)?;
                (addr, self.same(tag.owner, tag.ty, owner, get(v.tags, i)?))
            }
            (Item::Global(i), Extern::Global(addr)) => {
                let var = self.globals.get(addr)?;
                let g = get(v.globals, i)?;
                (
                    addr,
                    var.ty.mutable == g.mutable
                        && self.subtype(var.owner, var.ty.ty, owner, g.ty).await?
                        && (!g.mutable || self.subtype(owner, g.ty, var.owner, var.ty.ty).await?),
                )
            }
            (Item::Memory(i), Extern::Memory(addr)) => {
                let mem = self.memories.at(addr)?;
                (
                    addr,
                    compatible(
                        mem.bounds,
                        get(v.memories, i)?,
                        mem.bytes
                            .count()
                            .checked_div(PAGE)
                            .ok_or(Error::InvalidState)?,
                    )?,
                )
            }
            (Item::Table(i), Extern::Table(addr)) => {
                let t = self.tables.at(addr)?;
                let (other, ty, bounds, len) =
                    (t.owner, ValType::Ref(t.ty), t.bounds, t.items.count());
                let table = get(v.tables, i)?;
                let target = ValType::Ref(table.ty);
                (
                    addr,
                    compatible(bounds, table.bounds, len)?
                        && self.subtype(other, ty, owner, target).await?
                        && self.subtype(owner, target, other, ty).await?,
                )
            }
            _ => return Ok(None),
        };
        Ok(valid.then_some(addr))
    }

    async fn define_functions(&mut self, owner: usize) -> Result<(), Error> {
        let v = self.view(owner)?;
        for (i, f) in v.funcs.iter().enumerate() {
            if f.body.is_some() {
                let index = index(i)?;
                self.bind(owner, Item::Func(index), self.functions.count())?;
                self.functions
                    .push(
                        &mut self.task,
                        Function {
                            owner,
                            index,
                            host: None,
                        },
                    )
                    .await?;
            }
        }
        for (i, ty) in v.tags.iter().copied().enumerate() {
            let item = Item::Tag(index(i)?);
            if self.addr(owner, item)? == usize::MAX {
                self.bind(owner, item, self.tags.count())?;
                self.tags.push(&mut self.task, Tag { owner, ty }).await?;
            }
        }
        Ok(())
    }
    async fn allocate(&mut self, owner: usize) -> Result<(), Error> {
        self.define_functions(owner).await?;
        let v = self.view(owner)?;
        for (i, bounds) in v.memories.iter().copied().enumerate() {
            let item = Item::Memory(index(i)?);
            if self.addr(owner, item)? != usize::MAX {
                continue;
            }
            let len = mul(extent(bounds.min)?, PAGE)?;
            self.task.charge(len).await?;
            let mut bytes = List::new(self.task.host);
            bytes.fill(&mut self.task, len, 0).await?;
            self.bind(owner, item, self.memories.count())?;
            self.memories
                .push(&mut self.task, Memory { bounds, bytes })
                .await?;
        }
        self.allocate_values(owner).await
    }
    async fn allocate_values(&mut self, owner: usize) -> Result<(), Error> {
        let v = self.view(owner)?;
        for (i, ty) in v.globals.iter().copied().enumerate() {
            if let Some(pc) = ty.init {
                let value = pin!(self.expression(owner, pc)).await?;
                self.bind(owner, Item::Global(index(i)?), self.globals.count())?;
                self.globals
                    .push(&mut self.task, Variable { owner, ty, value })
                    .await?;
            }
        }
        for (i, table) in v.tables.iter().enumerate() {
            let item = Item::Table(index(i)?);
            if self.addr(owner, item)? != usize::MAX {
                continue;
            }
            let len = extent(table.bounds.min)?;
            let value = if let Some(pc) = table.init {
                pin!(self.expression(owner, pc)).await?
            } else {
                Value::Ref(Reference::Null)
            };
            self.task.charge(len).await?;
            let mut items = List::new(self.task.host);
            items.fill(&mut self.task, len, value).await?;
            self.bind(owner, item, self.tables.count())?;
            self.tables
                .push(
                    &mut self.task,
                    Table {
                        owner,
                        bounds: table.bounds,
                        ty: table.ty,
                        items,
                    },
                )
                .await?;
        }
        for d in v.data {
            self.data.push(&mut self.task, d.bytes).await?;
        }
        for e in v.elements {
            let start = self.items.count();
            for elem in v.items(e.items)? {
                let value = match *elem {
                    Init::Func(i) => Value::Ref(Reference::Func(self.addr(owner, Item::Func(i))?)),
                    Init::Expr(pc) => pin!(self.expression(owner, pc)).await?,
                };
                self.items.push(&mut self.task, value).await?;
            }
            self.elements
                .push(
                    &mut self.task,
                    Span {
                        start,
                        len: e.items.len,
                    },
                )
                .await?;
        }
        Ok(())
    }
    async fn initialize(&mut self, owner: usize) -> Result<(), Error> {
        let v = self.view(owner)?;
        let linked = self.modules.get(owner)?;
        for (i, e) in v.elements.iter().enumerate() {
            let slot = add(linked.elements, i)?;
            match e.mode {
                Mode::Passive => continue,
                Mode::Declarative => (),
                Mode::Active { index, offset } => {
                    let dst = address(pin!(self.expression(owner, offset)).await?)?;
                    let addr = self.addr(owner, Item::Table(index))?;
                    self.init_table(addr, slot, dst, 0, e.items.len).await?;
                }
            }
            self.elements.edit(slot)?.len = 0;
        }
        for (i, d) in v.data.iter().enumerate() {
            if let Mode::Active { index, offset } = d.mode {
                let dst = address(pin!(self.expression(owner, offset)).await?)?;
                let addr = self.addr(owner, Item::Memory(index))?;
                self.init_memory(addr, d.bytes.slice(v.bytes)?, dst, 0, d.bytes.len)
                    .await?;
                self.data.edit(add(linked.data, i)?)?.len = 0;
            }
        }
        Ok(())
    }
    async fn init_table(
        &mut self,
        addr: usize,
        slot: usize,
        dst: usize,
        src: usize,
        n: usize,
    ) -> Result<(), Error> {
        let items = self.elements.get(slot)?.slice(self.items.read())?;
        let table = self.tables.edit(addr)?.items.write();
        let from = range(src, n, items.len(), Trap::TableBounds)?;
        let to = range(dst, n, table.len(), Trap::TableBounds)?;
        self.task.charge(n).await?;
        copy_slice(table.get_mut(to), items.get(from))
    }
    async fn init_memory(
        &mut self,
        addr: usize,
        bytes: &[u8],
        dst: usize,
        src: usize,
        n: usize,
    ) -> Result<(), Error> {
        let memory = self.memories.edit(addr)?.bytes.write();
        let from = range(src, n, bytes.len(), Trap::MemoryBounds)?;
        let to = range(dst, n, memory.len(), Trap::MemoryBounds)?;
        self.task.charge(n).await?;
        copy_slice(memory.get_mut(to), bytes.get(from))
    }

    async fn expression(&mut self, owner: usize, mut pc: usize) -> Result<Value, Error> {
        let v = self.view(owner)?;
        loop {
            self.task.charge(1).await?;
            let ins = decode(v.bytes, pc)?;
            if ins.op == 0x0b {
                return self.stack.values.pop();
            }
            pin!(self.operand(owner, ins)).await?;
            pc = ins.next;
        }
    }

    /// Run one top-level call. Results borrow the reusable operand stack.
    pub async fn invoke(&mut self, export: Extern, args: &[Value]) -> Result<&[Value], Error> {
        self.check()?;
        let Extern::Func(addr) = export else {
            return Err(Error::Argument);
        };
        let f = self.functions.get(addr)?;
        let v = self.view(f.owner)?;
        let ty = get(v.funcs, f.index)?.ty;
        let (params, _) = v.signature(ty)?;
        if args.len() != params.len() {
            return Err(Error::Argument);
        }
        self.ready = false;
        self.stack.clear();
        let result = pin!(self.start(addr, f.owner, args, params)).await;
        self.finish(&result);
        result?;
        Ok(self.stack.values.read())
    }
    async fn start(
        &mut self,
        addr: usize,
        owner: usize,
        args: &[Value],
        params: &[ValType],
    ) -> Result<(), Error> {
        self.task.charge(add(args.len(), 1)?).await?;
        self.stack.values.room(&mut self.task, args.len()).await?;
        for (arg, ty) in args.iter().zip(params) {
            if !self.accept(owner, *arg, *ty).await? {
                return Err(Error::Argument);
            }
            self.stack.values.put(*arg)?;
        }
        pin!(self.run(addr)).await
    }
    async fn call(&mut self, addr: usize, tail: bool) -> Result<(), Error> {
        let f = self.functions.get(addr)?;
        let v = self.view(f.owner)?;
        let func = get(v.funcs, f.index)?;
        let (params, results) = v.signature(func.ty)?;
        if tail {
            self.stack.tail(&mut self.task, params.len()).await?;
        }
        if let Some(key) = f.host {
            self.task.bound(Resource::HostOperations, 1)?;
            self.task
                .charge(add(params.len(), add(results.len(), 1)?)?)
                .await?;
            let start = sub(self.stack.values.count(), params.len())?;
            let out = self.stack.values.count();
            self.stack
                .values
                .room(&mut self.task, results.len())
                .await?;
            for ty in results {
                self.stack.values.put(zero(*ty))?;
            }
            let src = self
                .stack
                .values
                .write()
                .get_mut(start..)
                .ok_or(Error::InvalidState)?;
            let (args, dst) = src
                .split_at_mut_checked(params.len())
                .ok_or(Error::InvalidState)?;
            self.task.call(key, args, dst).await?;
            for (i, t) in results.iter().enumerate() {
                let val = self.stack.values.get(add(out, i)?)?;
                if !self.accept(f.owner, val, *t).await? {
                    return Err(Error::Argument);
                }
            }
            self.stack.keep(&mut self.task, start, results.len()).await
        } else {
            self.stack.call(&mut self.task, f.owner, v, func).await
        }
    }
    async fn run(&mut self, addr: usize) -> Result<(), Error> {
        pin!(self.call(addr, false)).await?;
        while let Some(frame) = self.stack.frames.read().last().copied() {
            self.task.charge(1).await?;
            let owner = frame.owner;
            let v = self.view(owner)?;
            // Charge variable-length immediates before scanning their vectors.
            let mut header = Reader::new(v.bytes, frame.pc);
            let byte = header.byte()?;
            if byte == 0x0e || byte == 0x1f {
                if byte == 0x1f {
                    header.block()?;
                }
                self.task.charge(ix(header.u32()?)?).await?;
            }
            let ins = decode(v.bytes, frame.pc)?;
            self.stack.jump(ins.next)?;
            match (ins.op, ins.arg) {
                (0..=0x15 | 0x1f | 0xd5 | 0xd6 | 0xfb18 | 0xfb19, _) => {
                    pin!(self.control(frame, ins)).await?
                }
                (0x1a, _) => {
                    self.stack.values.pop()?;
                }
                (0x1b | 0x1c, _) => {
                    let c = self.stack.values.pop()?.i32()?;
                    let b = self.stack.values.pop()?;
                    if c == 0 {
                        *self
                            .stack
                            .values
                            .write()
                            .last_mut()
                            .ok_or(Error::InvalidState)? = b;
                    }
                }
                (0x20..=0x22, Immediate::U32(idx)) => {
                    let idx = add(frame.base, ix(idx)?)?;
                    if ins.op == 0x20 {
                        let val = self.stack.values.get(idx)?;
                        self.stack.values.push(&mut self.task, val).await?;
                    } else {
                        let val = self.stack.values.pop()?;
                        *self.stack.values.edit(idx)? = val;
                        if ins.op == 0x22 {
                            self.stack.values.put(val)?;
                        }
                    }
                }
                (0x24, Immediate::U32(idx)) => {
                    let slot = self.addr(owner, Item::Global(idx))?;
                    self.globals.edit(slot)?.value = self.stack.values.pop()?;
                }
                (0x25 | 0x26 | 0x3f | 0x40 | 0xfc08..=0xfc11, _) => {
                    pin!(self.bulk(owner, ins)).await?
                }
                (_, Immediate::Mem(arg)) => {
                    let addr = self.addr(owner, Item::Memory(arg.memory))?;
                    let mem = self.memories.edit(addr)?.bytes.write();
                    if let Some(v) = access(mem, ins.op, arg, || self.stack.values.take())? {
                        self.stack.values.put(v)?;
                    }
                }
                _ => pin!(self.operand(owner, ins)).await?,
            }
        }
        self.task.check()
    }
    async fn control(
        &mut self,
        frame: willclimb_stack::Frame,
        ins: Instruction,
    ) -> Result<(), Error> {
        let owner = frame.owner;
        let v = self.view(owner)?;
        match (ins.op, ins.arg) {
            (0, _) => return Err(Trap::Unreachable.into()),
            (1, _) => (),
            (2..=4 | 0x1f, _) => self.stack.block(&mut self.task, v, frame.pc, ins).await?,
            (5, _) => self.stack.branch(&mut self.task, 0).await?,
            (8, Immediate::U32(tag)) => pin!(self.throw(owner, Some(tag))).await?,
            (0x0a, Immediate::None) => pin!(self.throw(owner, None)).await?,
            (0x0b, _) => self.stack.end(&mut self.task).await?,
            (0x0c | 0x0d, Immediate::U32(idx)) => {
                if ins.op == 0x0c || self.stack.values.pop()?.i32()? != 0 {
                    self.stack.branch(&mut self.task, ix(idx)?).await?;
                }
            }
            (0x0e, Immediate::List { start, count }) => {
                let n = self
                    .stack
                    .values
                    .pop()?
                    .i32()?
                    .cast_unsigned()
                    .min(count.saturating_sub(1));
                let mut list = Reader::new(v.bytes, start);
                for _ in 0..n {
                    list.u32()?;
                }
                self.stack.branch(&mut self.task, ix(list.u32()?)?).await?;
            }
            (0x0f, _) => {
                let depth = sub(sub(self.stack.labels.count(), 1)?, frame.labels)?;
                self.stack.branch(&mut self.task, depth).await?;
            }
            (0x10..=0x15, _) => {
                let addr = self.callee(owner, ins).await?;
                pin!(self.call(addr, matches!(ins.op, 0x12 | 0x13 | 0x15))).await?;
            }
            (0xd5 | 0xd6, Immediate::U32(idx)) => {
                let v = self.stack.values.pop()?;
                let null = v.reference()? == Reference::Null;
                if !null {
                    self.stack.values.put(v)?;
                }
                if null == (ins.op == 0xd5) {
                    self.stack.branch(&mut self.task, ix(idx)?).await?;
                }
            }
            (0xfb18 | 0xfb19, Immediate::Cast { target, to, .. }) => {
                let v = self
                    .stack
                    .values
                    .read()
                    .last()
                    .copied()
                    .ok_or(Error::InvalidState)?;
                if self.accept(owner, v, ValType::Ref(to)).await? == (ins.op == 0xfb18) {
                    self.stack.branch(&mut self.task, ix(target)?).await?;
                }
            }
            _ => return Err(Error::InvalidState),
        }
        Ok(())
    }
    async fn callee(&mut self, owner: usize, ins: Instruction) -> Result<usize, Error> {
        let (ty, t) = match (ins.op, ins.arg) {
            (0x10 | 0x12, Immediate::U32(i)) => return self.addr(owner, Item::Func(i)),
            (0x14 | 0x15, Immediate::U32(_)) => return function(self.stack.values.pop()?),
            (0x11 | 0x13, Immediate::Pair(ty, t)) => (ty, t),
            _ => return Err(Error::InvalidState),
        };
        let value = self.stack.values.pop()?;
        let table = self.tables.at(self.addr(owner, Item::Table(t))?)?;
        let v = *table
            .items
            .read()
            .get(address(value)?)
            .ok_or(Trap::TableBounds)?;
        let addr = function(v)?;
        if !self.accept(owner, v, defined(ty)).await? {
            return Err(Trap::TypeMismatch.into());
        }
        Ok(addr)
    }
    async fn operand(&mut self, owner: usize, ins: Instruction) -> Result<(), Error> {
        let value = match (ins.op, ins.arg) {
            (0x23, Immediate::U32(idx)) => {
                self.globals
                    .get(self.addr(owner, Item::Global(idx))?)?
                    .value
            }
            (0x41, Immediate::I32(v)) => Value::I32(v),
            (0x42, Immediate::I64(v)) => Value::I64(v),
            (0x43, Immediate::F32(v)) => Value::F32(v),
            (0x44, Immediate::F64(v)) => Value::F64(v),
            (0xfd0c, Immediate::V128(v)) => Value::V128(v),
            (0xd0, _) => Value::Ref(Reference::Null),
            (0xd1, _) => Value::I32(i32::from(
                self.stack.values.pop()?.reference()? == Reference::Null,
            )),
            (0xd2, Immediate::U32(idx)) => {
                Value::Ref(Reference::Func(self.addr(owner, Item::Func(idx))?))
            }
            (0xd3, _) => Value::I32(i32::from(
                self.stack.values.pop()? == self.stack.values.pop()?,
            )),
            (0xd4, _) => {
                let v = self.stack.values.pop()?;
                if v.reference()? == Reference::Null {
                    return Err(Trap::Null.into());
                }
                v
            }
            (0xfb00..=0xfb13, _) => {
                let view = self.view(owner)?;
                let linked = self.modules.at(owner)?;
                let mut data: &[u8] = &[];
                let mut elem: &[Value] = &[];
                if let (0xfb09 | 0xfb12, Immediate::Pair(_, i)) = (ins.op, ins.arg) {
                    let idx = ix(i)?;
                    data = self.data.get(add(linked.data, idx)?)?.slice(view.bytes)?;
                }
                if let (0xfb0a | 0xfb13, Immediate::Pair(_, i)) = (ins.op, ins.arg) {
                    let idx = ix(i)?;
                    elem = self
                        .elements
                        .get(add(linked.elements, idx)?)?
                        .slice(self.items.read())?;
                }
                return pin!(self.heap.execute(
                    &mut self.task,
                    &mut self.stack.values,
                    ins,
                    Context {
                        view,
                        owner,
                        data,
                        elem
                    }
                ))
                .await;
            }
            (0xfb14..=0xfb17, Immediate::Heap(heap)) => {
                let v = self.stack.values.pop()?;
                let ok = self
                    .accept(owner, v, ValType::reference(ins.op & 1 != 0, heap))
                    .await?;
                if ins.op <= 0xfb15 {
                    Value::I32(i32::from(ok))
                } else if ok {
                    v
                } else {
                    return Err(Trap::CastFailure.into());
                }
            }
            (0xfb1a | 0xfb1b, _) => {
                let r = self.stack.values.pop()?.reference()?;
                let r = match r {
                    Reference::Null => Reference::Null,
                    Reference::Extern(key) => Reference::Host(key),
                    Reference::Host(key) => Reference::Extern(key),
                    Reference::InternalExtern(i) => self.wrapped.get(i)?,
                    Reference::I31(_) | Reference::Struct(_) | Reference::Array(_) => {
                        self.task.charge(self.wrapped.count()).await?;
                        let i = if let Some(i) = self.wrapped.read().iter().position(|w| *w == r) {
                            i
                        } else {
                            let i = self.wrapped.count();
                            self.wrapped.push(&mut self.task, r).await?;
                            i
                        };
                        Reference::InternalExtern(i)
                    }
                    Reference::Exn(_) | Reference::Func(_) => return Err(Error::InvalidState),
                };
                Value::Ref(r)
            }
            (0xfb1c, _) => Value::Ref(Reference::I31(
                self.stack.values.pop()?.i32()?.cast_unsigned() & 0x7fff_ffff,
            )),
            (0xfb1d | 0xfb1e, _) => {
                let Reference::I31(n) = self.stack.values.pop()?.reference()? else {
                    return Err(Trap::Null.into());
                };
                let v = if ins.op == 0xfb1d {
                    (n << 1).cast_signed() >> 1
                } else {
                    n.cast_signed()
                };
                Value::I32(v)
            }
            _ => {
                let lane = if let Immediate::U32(n) = ins.arg {
                    n
                } else {
                    0
                };
                let mask = if let Immediate::V128(m) = ins.arg {
                    m
                } else {
                    [0; 16]
                };
                numeric(ins.op, lane, mask, || self.stack.values.take())?
            }
        };
        self.stack.values.push(&mut self.task, value).await
    }

    async fn accept(&mut self, owner: usize, value: Value, ty: ValType) -> Result<bool, Error> {
        let Value::Ref(r) = value else {
            return Ok(matches!(
                (value, ty),
                (Value::I32(_), ValType::I32)
                    | (Value::I64(_), ValType::I64)
                    | (Value::F32(_), ValType::F32)
                    | (Value::F64(_), ValType::F64)
                    | (Value::V128(_), ValType::V128)
            ));
        };
        let ValType::Ref(expected) = ty else {
            return Ok(false);
        };
        let heap = match r {
            Reference::Null => return Ok(expected.nullable),
            Reference::Extern(_) => HeapType::Extern,
            Reference::InternalExtern(i) => {
                if i >= self.wrapped.count() {
                    return Ok(false);
                }
                HeapType::Extern
            }
            Reference::Exn(i) => {
                if i >= self.exceptions.count() {
                    return Ok(false);
                }
                HeapType::Exn
            }
            Reference::Host(_) => HeapType::Any,
            Reference::I31(bits) => {
                if bits > 0x7fff_ffff {
                    return Ok(false);
                }
                HeapType::I31
            }
            Reference::Func(i) => {
                let Some(&f) = self.functions.read().get(i) else {
                    return Ok(false);
                };
                let func = get(self.view(f.owner)?.funcs, f.index)?;
                return self.subtype(f.owner, defined(func.ty), owner, ty).await;
            }
            Reference::Struct(i) | Reference::Array(i) => {
                let Some(&obj) = self.heap.objects.read().get(i) else {
                    return Ok(false);
                };
                let kind = get(self.view(obj.owner)?.types, obj.ty)?.kind;
                if !matches!(
                    (r, kind),
                    (Reference::Struct(_), Composite::Struct(_))
                        | (Reference::Array(_), Composite::Array(_))
                ) {
                    return Ok(false);
                }
                return self.subtype(obj.owner, defined(obj.ty), owner, ty).await;
            }
        };
        Ok(self
            .view(owner)?
            .matches(ValType::reference(false, heap), ty)?)
    }

    async fn bulk(&mut self, owner: usize, ins: Instruction) -> Result<(), Error> {
        let module = self.modules.at(owner)?;
        match (ins.op, ins.arg) {
            (0x25 | 0x26, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Table(idx))?;
                let table = self.tables.edit(addr)?.items.write();
                if ins.op == 0x26 {
                    let v = self.stack.values.pop()?;
                    let slot = address(self.stack.values.pop()?)?;
                    *table.get_mut(slot).ok_or(Trap::TableBounds)? = v;
                } else {
                    let slot = address(self.stack.values.pop()?)?;
                    self.stack
                        .values
                        .put(*table.get(slot).ok_or(Trap::TableBounds)?)?;
                }
            }
            (0x3f | 0x40, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Memory(idx))?;
                let mem = self.memories.edit(addr)?;
                let val = if ins.op == 0x40 {
                    let count = address(self.stack.values.pop()?)?;
                    grow(&mut self.task, &mut mem.bytes, mem.bounds, count, PAGE, 0).await?
                } else {
                    size(
                        mem.bytes
                            .count()
                            .checked_div(PAGE)
                            .ok_or(Error::InvalidState)?,
                        mem.bounds.wide,
                    )?
                };
                self.stack.values.push(&mut self.task, val).await?;
            }
            (0xfc09, Immediate::U32(idx)) => self.data.edit(add(module.data, ix(idx)?)?)?.len = 0,
            (0xfc0d, Immediate::U32(idx)) => {
                self.elements.edit(add(module.elements, ix(idx)?)?)?.len = 0
            }
            (0xfc0f | 0xfc10, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Table(idx))?;
                let table = self.tables.edit(addr)?;
                let value = if ins.op == 0xfc0f {
                    let count = address(self.stack.values.pop()?)?;
                    let v = self.stack.values.pop()?;
                    grow(&mut self.task, &mut table.items, table.bounds, count, 1, v).await?
                } else {
                    size(table.items.count(), table.bounds.wide)?
                };
                self.stack.values.push(&mut self.task, value).await?;
            }
            _ => return pin!(self.modify(owner, ins)).await,
        }
        Ok(())
    }
    async fn modify(&mut self, owner: usize, ins: Instruction) -> Result<(), Error> {
        let module = self.modules.at(owner)?;
        match (ins.op, ins.arg) {
            (0xfc0b | 0xfc11, Immediate::U32(idx)) => {
                let n = address(self.stack.values.pop()?)?;
                let value = self.stack.values.pop()?;
                let dst = address(self.stack.values.pop()?)?;
                let i = idx;
                if ins.op == 0xfc0b {
                    let addr = self.addr(owner, Item::Memory(i))?;
                    let bytes = self.memories.edit(addr)?.bytes.write();
                    let to = range(dst, n, bytes.len(), Trap::MemoryBounds)?;
                    self.task.charge(n).await?;
                    bytes
                        .get_mut(to)
                        .ok_or(Error::InvalidState)?
                        .fill(u8::try_from(value.i32()? & 255).map_err(|_| Error::InvalidState)?);
                } else {
                    let addr = self.addr(owner, Item::Table(i))?;
                    let items = self.tables.edit(addr)?.items.write();
                    let to = range(dst, n, items.len(), Trap::TableBounds)?;
                    self.task.charge(n).await?;
                    items.get_mut(to).ok_or(Error::InvalidState)?.fill(value);
                }
            }
            (0xfc08 | 0xfc0a | 0xfc0c | 0xfc0e, Immediate::Pair(a, b)) => {
                let n = address(self.stack.values.pop()?)?;
                let src = address(self.stack.values.pop()?)?;
                let dst = address(self.stack.values.pop()?)?;
                match ins.op {
                    0xfc08 => {
                        let addr = self.addr(owner, Item::Memory(b))?;
                        let d = self.data.get(add(module.data, ix(a)?)?)?;
                        self.init_memory(addr, d.slice(module.view.bytes)?, dst, src, n)
                            .await?;
                    }
                    0xfc0c => {
                        let addr = self.addr(owner, Item::Table(b))?;
                        self.init_table(addr, add(module.elements, ix(a)?)?, dst, src, n)
                            .await?;
                    }
                    0xfc0a => {
                        let dst = (self.addr(owner, Item::Memory(a))?, dst);
                        let src = (self.addr(owner, Item::Memory(b))?, src);
                        transfer(
                            &mut self.task,
                            self.memories.write(),
                            |m| m.bytes.write(),
                            dst,
                            src,
                            n,
                            Trap::MemoryBounds,
                        )
                        .await?;
                    }
                    _ => {
                        let dst = (self.addr(owner, Item::Table(a))?, dst);
                        let src = (self.addr(owner, Item::Table(b))?, src);
                        transfer(
                            &mut self.task,
                            self.tables.write(),
                            |t| t.items.write(),
                            dst,
                            src,
                            n,
                            Trap::TableBounds,
                        )
                        .await?;
                    }
                }
            }
            _ => return Err(Error::InvalidState),
        }
        Ok(())
    }

    async fn throw(&mut self, owner: usize, tag: Option<u32>) -> Result<(), Error> {
        let id = if let Some(idx) = tag {
            let tag = self.addr(owner, Item::Tag(idx))?;
            let t = self.tags.get(tag)?;
            let len = self.view(t.owner)?.signature(t.ty)?.0.len();
            self.task.charge(len).await?;
            let top = sub(self.stack.values.count(), len)?;
            let args = self
                .stack
                .values
                .read()
                .get(top..)
                .ok_or(Error::InvalidState)?;
            let start = self.payloads.count();
            self.payloads.room(&mut self.task, len).await?;
            for arg in args {
                self.payloads.put(*arg)?;
            }
            self.stack.values.truncate(top);
            let id = self.exceptions.count();
            self.exceptions
                .push(
                    &mut self.task,
                    Exception {
                        tag,
                        payload: Span { start, len },
                    },
                )
                .await?;
            id
        } else {
            let Reference::Exn(id) = self.stack.values.pop()?.reference()? else {
                return Err(Trap::Null.into());
            };
            id
        };
        let ex = self.exceptions.get(id)?;
        while let Some(f) = self.stack.frames.read().last().copied() {
            let view = self.view(f.owner)?;
            while self.stack.labels.count() > f.labels {
                self.task.charge(1).await?;
                let Some((start, count)) = self.stack.labels.pop()?.handler else {
                    continue;
                };
                let mut reader = Reader::new(view.bytes, start);
                for _ in 0..count {
                    self.task.charge(1).await?;
                    let catch = reader.catch()?;
                    if let Some(i) = catch.tag {
                        if self.addr(f.owner, Item::Tag(i))? != ex.tag {
                            continue;
                        }
                        let values = ex.payload.slice(self.payloads.read())?;
                        self.task.charge(values.len()).await?;
                        self.stack.values.room(&mut self.task, values.len()).await?;
                        for v in values {
                            self.stack.values.put(*v)?;
                        }
                    }
                    if catch.reference {
                        self.stack
                            .values
                            .push(&mut self.task, Value::Ref(Reference::Exn(id)))
                            .await?;
                    }
                    return self.stack.branch(&mut self.task, ix(catch.target)?).await;
                }
            }
            self.stack.frames.pop()?;
            self.stack.values.truncate(f.base);
        }
        Err(Error::Exception(id))
    }
}

#[derive(Clone, Copy)]
struct Linked<'a> {
    view: View<'a>,
    types: usize,
    funcs: usize,
    globals: usize,
    memories: usize,
    tables: usize,
    tags: usize,
    end: usize,
    data: usize,
    elements: usize,
}
impl<'a> Linked<'a> {
    fn new(
        view: &View<'a>,
        funcs: usize,
        types: usize,
        data: usize,
        elements: usize,
    ) -> Result<Self, Error> {
        let globals = add(funcs, view.funcs.len())?;
        let memories = add(globals, view.globals.len())?;
        let tables = add(memories, view.memories.len())?;
        let tags = add(tables, view.tables.len())?;
        let end = add(tags, view.tags.len())?;
        Ok(Self {
            view: *view,
            types,
            funcs,
            globals,
            memories,
            tables,
            tags,
            end,
            data,
            elements,
        })
    }
    fn slot(&self, item: Item) -> Result<usize, Error> {
        let (base, idx) = match item {
            Item::Func(i) => (self.funcs, i),
            Item::Global(i) => (self.globals, i),
            Item::Memory(i) => (self.memories, i),
            Item::Table(i) => (self.tables, i),
            Item::Tag(i) => (self.tags, i),
        };
        add(base, ix(idx)?)
    }
}
#[derive(Clone, Copy)]
struct Function {
    owner: usize,
    index: u32,
    host: Option<u32>,
}
#[derive(Clone, Copy)]
struct Variable {
    owner: usize,
    ty: Global,
    value: Value,
}
#[derive(Clone, Copy)]
struct Tag {
    owner: usize,
    ty: u32,
}
struct Memory<H: Host> {
    bounds: Bounds,
    bytes: List<H, u8>,
}
struct Table<H: Host> {
    owner: usize,
    bounds: Bounds,
    ty: RefType,
    items: List<H, Value>,
}
#[derive(Clone, Copy)]
struct Exception {
    tag: usize,
    payload: Span,
}

fn get<T>(slice: &[T], i: u32) -> Result<T, Error>
where
    T: Copy,
{
    slice.get(ix(i)?).copied().ok_or(Error::InvalidState)
}
fn index(i: usize) -> Result<u32, Error> {
    u32::try_from(i).map_err(|_| Error::Overflow)
}
fn extent(n: u64) -> Result<usize, Error> {
    usize::try_from(n).map_err(|_| Error::Overflow)
}
const fn defined(i: u32) -> ValType {
    ValType::reference(false, HeapType::Type(i))
}
fn compatible(actual: Bounds, required: Bounds, count: usize) -> Result<bool, Error> {
    Ok(actual.wide == required.wide
        && count >= extent(required.min)?
        && required
            .max
            .is_none_or(|max| actual.max.is_some_and(|n| n <= max)))
}
const fn copy_slice<T>(dst: Option<&mut [T]>, src: Option<&[T]>) -> Result<(), Error>
where
    T: Copy,
{
    let (Some(dst), Some(src)) = (dst, src) else {
        return Err(Error::InvalidState);
    };
    if dst.len() != src.len() {
        return Err(Error::InvalidState);
    }
    dst.copy_from_slice(src);
    Ok(())
}
fn function(v: Value) -> Result<usize, Error> {
    let r = v.reference()?;
    if r == Reference::Null {
        return Err(Trap::Null.into());
    }
    if let Reference::Func(i) = r {
        Ok(i)
    } else {
        Err(Error::InvalidState)
    }
}

async fn grow<H, T>(
    task: &mut Task<'_, H>,
    list: &mut List<H, T>,
    bounds: Bounds,
    delta: usize,
    unit: usize,
    value: T,
) -> Result<Value, Error>
where
    H: Host,
    T: Copy + Send + Sync,
{
    let failure = if bounds.wide {
        Value::I64(-1)
    } else {
        Value::I32(-1)
    };
    let old = list.count().checked_div(unit).ok_or(Error::InvalidState)?;
    let Some(next) = old.checked_add(delta) else {
        return Ok(failure);
    };
    let max = if bounds.wide {
        u64::MAX
    } else if unit == PAGE {
        65536
    } else {
        u64::from(u32::MAX)
    };
    if next > extent(bounds.max.unwrap_or(max).min(max))? {
        return Ok(failure);
    }
    let Some(len) = next.checked_mul(unit) else {
        return Ok(failure);
    };
    if len
        .checked_mul(core::mem::size_of::<T>())
        .is_none_or(|bytes| isize::try_from(bytes).is_err())
    {
        return Ok(failure);
    }
    let count = sub(len, list.count())?;
    if let Err(error) = list.reserve(task, len).await {
        return if error == Error::Allocation {
            Ok(failure)
        } else {
            Err(error)
        };
    }
    task.charge(count).await?;
    list.fill(task, count, value).await?;
    Ok(size(old, bounds.wide)?)
}

/// Check both ranges before any write, including zero-length transfers.
async fn transfer<H, B, T>(
    task: &mut Task<'_, H>,
    blocks: &mut [B],
    slice: impl Fn(&mut B) -> &mut [T] + Send,
    (dst, offset): (usize, usize),
    (src, start): (usize, usize),
    len: usize,
    bounds: Trap,
) -> Result<(), Error>
where
    H: Host,
    B: Send,
    T: Copy + Send,
{
    if dst == src {
        let bytes = slice(blocks.get_mut(src).ok_or(Error::InvalidState)?);
        let from = range(start, len, bytes.len(), bounds)?;
        range(offset, len, bytes.len(), bounds)?;
        task.charge(len).await?;
        bytes.copy_within(from, offset);
        Ok(())
    } else {
        let [dest, source] = blocks
            .get_disjoint_mut([dst, src])
            .map_err(|_| Error::InvalidState)?;
        let dest = slice(dest);
        let source = slice(source);
        let to = range(offset, len, dest.len(), bounds)?;
        let from = range(start, len, source.len(), bounds)?;
        task.charge(len).await?;
        copy_slice(dest.get_mut(to), source.get(from))
    }
}

const fn segment_length(len: usize, expected: usize) -> Result<usize, Error> {
    if len != 0 && len != expected {
        return Err(Error::SnapshotIdentity);
    }
    Ok(len)
}
fn check_length(bounds: Bounds, len: usize, unit: usize) -> Result<(), Error> {
    let n = len.checked_div(unit).ok_or(Error::SnapshotIdentity)?;
    let max = if bounds.wide {
        u64::MAX
    } else if unit == PAGE {
        65536
    } else {
        u64::from(u32::MAX)
    };
    if mul(n, unit)? != len
        || n < extent(bounds.min)?
        || n > extent(bounds.max.unwrap_or(max).min(max))?
    {
        return Err(Error::SnapshotIdentity);
    }
    Ok(())
}
