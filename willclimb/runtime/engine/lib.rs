//! Wasm store and inter-module links. A task borrows validated code from
//! its embedder, retains state between calls, and owns the store across awaits.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use climb_credit::{Policy, Resource};
use willclimb_aggregate::{Context, Heap, Object};
use willclimb_decode::{Reader, decode};
use willclimb_memory::{Modified, PAGE, access, address, range, size, zero};
use willclimb_module::{self as module, Error as ParseError, Layout, Limits, Module};
use willclimb_numeric::numeric;
use willclimb_snapshot::{
    Checkpoint, Input, Output, Record, SNAPSHOT_VERSION, SnapshotError, SnapshotReader,
    SnapshotWriter,
};
use willclimb_stack::{Handler, Stack};
use willclimb_task::{Error, Host, List, Task, add, ix, mul, sub};
use willclimb_types::{
    Bounds, Composite, Global, HeapType, Immediate, Import, Init, Instruction, Item,
    MAX_MEMORY32_PAGES, Mode, Packed, RefType, Span, V128_BYTES, ValType, indexed, opcode as op,
};
use willclimb_value::{Extern, Reference, Trap, Value};
use willclimb_view::View;

pub use climb_mirror::{MemoryId, MirrorId, MirrorTransfer};

// The snapshot reader and writer must agree on the order of every list.
// Keep reusable capacity: losing it changes future grant requests.
macro_rules! capacities {
    ($($($path:ident).+),+ $(,)?) => {
        fn write_capacities(&self, out:&mut Output<'_,H,impl SnapshotWriter>) -> Result<(),SnapshotError> {
            $(out.count(self.$($path).+.capacity())?;)+
            Ok(())
        }
        async fn read_capacities(&mut self, input:&mut Input<'_,H,impl SnapshotReader>)->Result<(),SnapshotError>{
            $(self.$($path).+.reserve(&mut self.task,input.count()?).await?;)+
            Ok(())
        }
    };
}

// An AA tree of structural group representatives. Use indices into the
// already metered type list, never a host hash or a recursive tree walk.
// No valid list can contain an element at usize::MAX.
const NONE: usize = usize::MAX;
const UNLINKED: usize = usize::MAX;
const I31_MASK: u32 = 0x7fff_ffff;

#[derive(Clone, Copy, Eq, PartialEq)]
enum HostCalls {
    Direct,
    Suspend,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum CallMode {
    Regular,
    Tail,
}

/// Handles, including reference values, are local to their issuing store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Instance(usize);

impl Instance {
    pub const fn index(self) -> usize {
        self.0
    }
}

/// The next action after executing until return, an import or a notification.
/// For Call and Return, the operands are available from `Store::values()`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Return,
    Instance(Instance),
    Call {
        key: u32,
        function: Extern,
    },
    /// Wake up to count local asynchronous waiters at this byte address.
    /// Resume with the number woken as an unsigned i32.
    Notify {
        memory: usize,
        address: usize,
        count: u32,
    },
}

/// The destination of a value being converted by an adapter. The store
/// owns the concrete type indices; the adapter only needs the position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operand {
    Parameter(Extern, usize),
    TableElement(Extern),
    CallbackResult(usize),
}

/// Raw globals always carry the declared value type in the importing module.
#[derive(Clone, Copy)]
enum Binding {
    External(Extern),
    Immutable(Value),
    Wrapped(Reference),
}

/// A private, ordered collection. Borrowing the store prevents another
/// instantiation from replacing its scratch list before linking.
pub struct ImportBuilder<'s, 'a, H: Host> {
    store: &'s mut Store<'a, H>,
    module: &'a Module<H>,
}

impl<'s, 'a, H: Host> ImportBuilder<'s, 'a, H> {
    pub fn external(&mut self, external: Extern) -> Result<(), Error> {
        self.push(Binding::External(external))
    }

    pub fn immutable(&mut self, value: Value) -> Result<(), Error> {
        self.push(Binding::Immutable(value))
    }

    pub fn wrapped(&mut self, reference: Reference) -> Result<(), Error> {
        self.push(Binding::Wrapped(reference))
    }

    fn push(&mut self, binding: Binding) -> Result<(), Error> {
        if self.store.imports.count() >= self.module.view().imports.len() {
            return Err(Error::Unlinkable);
        }
        self.store.imports.put(binding)
    }

    pub fn finish(self) -> Result<CollectedImports<'s, 'a, H>, Error> {
        if self.store.imports.count() != self.module.view().imports.len() {
            return Err(Error::Unlinkable);
        }
        Ok(CollectedImports(self))
    }
}

/// All entries have been supplied. Their compatibility is a link-time check.
pub struct CollectedImports<'s, 'a, H: Host>(ImportBuilder<'s, 'a, H>);

impl<H: Host> CollectedImports<'_, '_, H> {
    /// Link once, then run the start function up to the first host call.
    pub async fn link(self) -> Result<Step, Error> {
        let ImportBuilder { store, module } = self.0;
        let mut ordinals = 0..store.imports.count();
        pin!(store.link(
            module,
            move |s, _, _| s.imports.read().get(ordinals.next()?).copied(),
            HostCalls::Suspend,
        ))
        .await
    }
}

/// An unpublished suffix of the identity list. No group-tree edge points
/// into this suffix. A new registration invalidates every provisional ID.
struct ImportTypes<'a> {
    source: &'a [u8],
    base: usize,
}

/// The store retains instances, objects and exceptions until dropped.
/// Shared memories and atomics work within one agent. Blocking waits trap.
///
/// A trap ends the call and preserves completed writes. Dropping an
/// unfinished instantiation or invocation can retire the store.
pub struct Store<'a, H: Host> {
    task: Task<'a, H>,
    ready: bool,
    suspended: List<H, Suspended>,
    visible: usize,
    retained: usize,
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
    identities: List<H, Identity>,
    groups: Groups,
    heap: Heap<H>,
    wrapped: List<H, Reference>,
    exceptions: List<H, Exception>,
    payloads: List<H, Value>,
    stack: Stack<H>,
    imports: List<H, Binding>,
    import_types: Option<ImportTypes<'a>>,
}
impl<'a, H: Host> Store<'a, H> {
    pub fn new(host: &'a H, policy: Policy) -> Self {
        Self {
            task: Task::new(host, policy),
            ready: true,
            suspended: List::new(host),
            visible: 0,
            retained: 0,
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
            groups: Groups { root: NONE },
            wrapped: List::new(host),
            exceptions: List::new(host),
            payloads: List::new(host),
            imports: List::new(host),
            import_types: None,
        }
    }

    /// Only entering defined Wasm functions allocates frame slots. The store
    /// retains them across invocations and snapshots, even when idle.
    pub const fn entered_guest(&self) -> bool {
        self.stack.frames.capacity() != 0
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

    /// Original code of each allocated instance in restore order.
    pub fn sources(&self) -> impl ExactSizeIterator<Item = &'a [u8]> {
        self.modules.read().iter().map(|linked| linked.view.bytes)
    }

    /// Catalog hints in the same allocation order as `sources`. Check the
    /// selected image before persisting a binding.
    pub fn catalog_ids(&self) -> impl ExactSizeIterator<Item = Option<usize>> + '_ {
        self.modules.read().iter().map(|linked| linked.catalog_id)
    }

    /// Portion of live storage supplied by an adapter through `charge`.
    pub const fn retained(&self) -> usize {
        self.retained
    }
    /// Charge a guest-initiated parse against this store as well as its
    /// per-parse limits. The adapter must charge any retained result before
    /// starting another operation. A store failure is not a validation error.
    pub async fn parse(
        &mut self,
        bytes: &[u8],
        remaining: &mut Limits,
    ) -> Result<Result<Module<H>, ParseError>, Error> {
        self.parse_parts(&[bytes], remaining).await
    }

    /// Parse a binary from borrowed pieces under the same limits as `parse`.
    /// A generated module can frame a large payload without staging a copy.
    pub async fn parse_parts(
        &mut self,
        parts: &[&[u8]],
        remaining: &mut Limits,
    ) -> Result<Result<Module<H>, ParseError>, Error> {
        self.check()?;
        let host = self.task.host;
        let mut credit = ParseCredit {
            task: &mut self.task,
            failure: None,
        };
        let result = pin!(module::parse_parts(
            host,
            parts,
            remaining,
            &Layout::default(),
            &mut credit
        ))
        .await;
        if let Some(error) = credit.failure {
            return Err(error);
        }
        Ok(result)
    }
    /// Meter work and storage retained by an adapter for the store's lifetime.
    /// The adapter snapshots the corresponding objects alongside this store.
    pub async fn charge(&mut self, fuel: u64, bytes: usize) -> Result<(), Error> {
        self.check()?;
        let retained = add(self.retained, bytes)?;
        self.task.charge(extent(fuel)?).await?;
        if bytes != 0 {
            self.task.reserve(bytes).await?;
        }
        self.retained = retained;
        Ok(())
    }

    /// Capture one idle store. Authenticate the returned checkpoint and
    /// stream together. Code and host authority come from the restoring host.
    pub fn snapshot(&self, writer: &mut impl SnapshotWriter) -> Result<Checkpoint, SnapshotError> {
        self.check()?;
        if self.suspended.count() != 0 {
            return Err(Error::InvalidState.into());
        }
        let mut out = Output::new(&self.task, writer);
        out.count(ix(SNAPSHOT_VERSION)?)?;
        out.count(self.modules.count())?;
        self.write_capacities(&mut out)?;
        out.count(self.retained)?;
        for owner in 0..self.modules.count() {
            self.write_instance(owner, &mut out)?;
        }
        out.count(self.heap.objects.count())?;
        for obj in self.heap.objects.read() {
            out.count(obj.owner)?;
            out.count(ix(obj.ty)?)?;
            out.count(obj.fields.len)?;
            out.values(
                obj.fields
                    .slice(self.heap.cells.read())
                    .map_err(Error::from)?,
            )?;
        }
        out.count(self.wrapped.count())?;
        for r in self.wrapped.read() {
            out.put(Record::Value(Value::Ref(*r)))?;
        }
        out.count(self.exceptions.count())?;
        for ex in self.exceptions.read() {
            out.count(ex.tag)?;
            out.values(
                ex.payload
                    .slice(self.payloads.read())
                    .map_err(Error::from)?,
            )?;
        }
        self.task.check()?;
        Ok(out.checkpoint)
    }

    fn write_instance(
        &self,
        owner: usize,
        out: &mut Output<'_, H, impl SnapshotWriter>,
    ) -> Result<(), SnapshotError> {
        let linked = self.modules.at(owner)?;
        let v = linked.view;
        if linked.source == owner {
            out.put(Record::Bytes(v.bytes))?;
        } else {
            out.count(linked.source)?;
        }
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
                Item::Global(_) => {
                    let var = self.globals.get(addr)?;
                    if var.owner == owner {
                        out.put(Record::Value(var.value))?;
                        continue;
                    }
                    Extern::Global(addr)
                }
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
            let mem = self.memories.at(addr)?;
            out.count(mem.epoch)?;
            out.count(usize::from(mem.mirror.is_some()))?;
            if let Some(binding) = mem.mirror {
                out.count(ix(binding.id.owner())?)?;
                out.count(ix(binding.id.view())?)?;
                out.count(binding.epoch)?;
                out.count(binding.len)?;
                let pending = mem.modified.range();
                out.count(pending.start)?;
                out.count(pending.end)?;
            }
            out.put(Record::Bytes(mem.bytes.read()))?;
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
            out.values(span.slice(self.items.read()).map_err(Error::from)?)?;
        }
        Ok(())
    }

    /// Supply the validated modules in allocation order, preserving sharing
    /// (one module per distinct saved image). Authorize each host binding
    /// explicitly. Start functions and initializers never run.
    ///
    /// The tighter of the saved and current limits applies. For temporary
    /// name validation, allow up to 21 machine words above the saved live
    /// bytes per distinct host import slot, counting each image once.
    pub async fn restore(
        host: &'a H,
        mut policy: Policy,
        checkpoint: &Checkpoint,
        modules: &[&'a Module<H>],
        reader: &mut impl SnapshotReader,
        mut authorize: impl FnMut(Instance, &str, &str, u32) -> Option<u32> + Send,
    ) -> Result<Self, SnapshotError> {
        if checkpoint.version != SNAPSHOT_VERSION {
            return Err(SnapshotError::Version);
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
            .begin_restore(checkpoint.fuel, checkpoint.memory)?;
        let mut input = Input::new(host, reader, checkpoint.bytes);
        let result = pin!(store.read_snapshot(modules, &mut input, &mut authorize)).await;
        if store.task.exceeded_saved_memory() {
            return Err(SnapshotError::Identity);
        }
        result?;
        store
            .task
            .end_restore(checkpoint.fuel)
            .ok_or(SnapshotError::Identity)?;
        store.task.check()?;
        Ok(store)
    }

    async fn read_snapshot(
        &mut self,
        modules: &[&'a Module<H>],
        input: &mut Input<'_, H, impl SnapshotReader>,
        authorize: &mut (impl FnMut(Instance, &str, &str, u32) -> Option<u32> + Send),
    ) -> Result<(), SnapshotError> {
        if input.count()? != ix(SNAPSHOT_VERSION)? {
            return Err(SnapshotError::Version);
        }
        if input.count()? != modules.len() {
            return Err(SnapshotError::Identity);
        }
        self.task.bound(Resource::Modules, modules.len())?;
        pin!(self.read_capacities(input)).await?;
        self.retained = input.count()?;
        self.task.reserve(self.retained).await?;
        {
            let mut names = List::new(self.task.host);
            for module in modules {
                self.check_module(module)?;
                pin!(self.read_instance(module, input, &mut names, authorize)).await?;
            }
        }
        self.read_heap(input)?;
        input.end()?;
        pin!(self.check_values()).await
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
        suspended,
        imports,
    );

    async fn read_instance(
        &mut self,
        module: &'a Module<H>,
        input: &mut Input<'_, H, impl SnapshotReader>,
        names: &mut List<H, ImportName<'a>>,
        authorize: &mut (impl FnMut(Instance, &str, &str, u32) -> Option<u32> + Send),
    ) -> Result<(), SnapshotError> {
        let v = module.view();
        let saved = input.take()?;
        let (registration, linked) = self.registration(module)?;
        let owner = registration.owner;
        match saved {
            Record::Bytes(bytes) if linked.source == owner => {
                self.task.charge(v.bytes.len()).await?;
                if bytes != v.bytes {
                    return Err(SnapshotError::Identity);
                }
            }
            Record::Count(first) if first == linked.source && first < owner => {
                // Shared images only pay for per-instance state.
                let segments = add(v.data.len(), v.elements.len())?;
                let slots = sub(linked.end, linked.funcs)?;
                self.task.charge(add(add(1, slots)?, segments)?).await?;
            }
            Record::Count(_) | Record::Bytes(_) | Record::Value(_) | Record::Binding(_) => {
                return Err(SnapshotError::Identity);
            }
        }
        self.install(&linked, true).await?;
        self.publish_source(registration)?;
        let globals = self.globals.count();
        for imp in v.imports {
            let mut binding = match input.take()? {
                Record::Binding(Extern::Global(addr)) if addr >= globals => {
                    return Err(SnapshotError::Identity);
                }
                Record::Binding(e) => e,
                Record::Value(value) => {
                    let Item::Global(i) = imp.item else {
                        return Err(SnapshotError::Identity);
                    };
                    let ty = get(v.globals, i)?;
                    if ty.mutable {
                        return Err(SnapshotError::Identity);
                    }
                    // References can point into the heap that follows these records.
                    // Check every global together once all objects are available.
                    self.bind(owner, imp.item, self.globals.count())?;
                    self.globals.put(Variable { owner, ty, value })?;
                    continue;
                }
                Record::Count(_) | Record::Bytes(_) => return Err(SnapshotError::Identity),
            };
            if let Extern::Host(key) = binding {
                let source = self.modules.at(owner)?.source;
                let (namespace, name) =
                    ImportName::get(names, &mut self.task, self.modules.at(source)?, imp).await?;
                self.task.check()?;
                let key =
                    authorize(Instance(owner), namespace, name, key).ok_or(Error::Unlinkable)?;
                binding = Extern::Host(key);
            }
            let addr = self
                .resolve(owner, imp.item, binding)
                .await?
                .ok_or(SnapshotError::Identity)?;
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
    ) -> Result<(), SnapshotError> {
        let v = self.view(owner)?;
        for (i, &bounds) in indexed(v.memories) {
            let item = Item::Memory(index(i)?);
            if self.addr(owner, item)? != UNLINKED {
                continue;
            }
            let epoch = input.count()?;
            let (mirror, pending) = match input.count()? {
                0 => (None, 0..0),
                1 => {
                    let owner =
                        u32::try_from(input.count()?).map_err(|_| SnapshotError::Identity)?;
                    let view =
                        u32::try_from(input.count()?).map_err(|_| SnapshotError::Identity)?;
                    let id = MirrorId::new(owner, view).ok_or(SnapshotError::Identity)?;
                    let mirror = Mirror {
                        id,
                        epoch: input.count()?,
                        len: input.count()?,
                    };
                    (Some(mirror), input.count()?..input.count()?)
                }
                _ => return Err(SnapshotError::Identity),
            };
            let saved = input.bytes()?;
            check_length(self.task.host, bounds, saved.len(), PAGE)?;
            if let Some(mirror) = mirror {
                check_length(self.task.host, bounds, mirror.len, PAGE)?;
                if mirror.epoch > epoch
                    || mirror.len > saved.len()
                    || (mirror.epoch == epoch && mirror.len != saved.len())
                    || (!bounds.shared && !mirror.id.is_original())
                    || saved.get(pending.clone()).is_none()
                {
                    return Err(SnapshotError::Identity);
                }
            }
            let mut modified = Modified::default();
            modified.include(pending);
            let mut bytes = List::new(self.task.host);
            bytes.fill(&mut self.task, saved.len(), 0).await?;
            copy_slice(Some(bytes.write()), Some(saved))?;
            self.bind(owner, item, self.memories.count())?;
            self.memories.put(Memory {
                modified,
                mirror,
                bounds,
                bytes,
                epoch,
            })?;
        }
        for (i, t) in indexed(v.tables) {
            let item = Item::Table(index(i)?);
            if self.addr(owner, item)? != UNLINKED {
                continue;
            }
            let len = input.count()?;
            check_length(self.task.host, t.bounds, len, 1)?;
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
    fn read_heap(
        &mut self,
        input: &mut Input<'_, H, impl SnapshotReader>,
    ) -> Result<(), SnapshotError> {
        for _ in 0..input.count()? {
            let owner = input.count()?;
            let ty = index(input.count()?)?;
            let len = input.count()?;
            // Wasm array lengths and struct field counts must fit u32.
            u32::try_from(len).map_err(|_| SnapshotError::Identity)?;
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
                return Err(SnapshotError::Identity);
            };
            self.wrapped.put(r)?;
        }
        for _ in 0..input.count()? {
            let tag = input.count()?;
            let t = self.tags.get(tag)?;
            let len = self
                .view(t.owner)?
                .signature(t.ty)
                .map_err(Error::from)?
                .0
                .len();
            let start = self.payloads.count();
            self.exceptions.put(Exception {
                tag,
                payload: Span { start, len },
            })?;
            input.values(&mut self.payloads, len)?;
        }
        Ok(())
    }
    async fn expect_value(
        &mut self,
        owner: usize,
        v: Value,
        ty: ValType,
    ) -> Result<(), SnapshotError> {
        self.task.charge(1).await?;
        if !self.accept(owner, v, ty).await? {
            return Err(SnapshotError::Identity);
        }
        Ok(())
    }
    /// References may point forward, including across imported tables. Check
    /// them after reconstructing every object and before publishing the store.
    async fn check_values(&mut self) -> Result<(), SnapshotError> {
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
            for (i, e) in indexed(m.view.elements) {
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
            let params = self.view(t.owner)?.signature(t.ty).map_err(Error::from)?.0;
            for (j, &ty) in indexed(params) {
                self.expect_value(t.owner, self.payloads.get(add(e.payload.start, j)?)?, ty)
                    .await?;
            }
        }
        self.check_objects().await
    }
    async fn check_objects(&mut self) -> Result<(), SnapshotError> {
        for i in 0..self.heap.objects.count() {
            let obj = self.heap.objects.get(i)?;
            let v = self.view(obj.owner)?;
            let kind = get(v.types, obj.ty)?.kind;
            let fields = match kind {
                Composite::Struct(fields) if fields.len == obj.fields.len => {
                    v.fields(fields).map_err(Error::from)?
                }
                Composite::Array(_) => &[],
                Composite::Struct(_) | Composite::Func { .. } => {
                    return Err(SnapshotError::Identity);
                }
            };
            for j in 0..obj.fields.len {
                let field = if let Composite::Array(f) = kind {
                    f
                } else {
                    *fields.get(j).ok_or(SnapshotError::Identity)?
                };
                let val = self.heap.cells.get(add(obj.fields.start, j)?)?;
                self.expect_value(obj.owner, val, field.ty.unpack()).await?;
                if (field.ty == Packed::I8
                    && u8::try_from(val.i32().map_err(Error::from)?).is_err())
                    || (field.ty == Packed::I16
                        && u16::try_from(val.i32().map_err(Error::from)?).is_err())
                {
                    return Err(SnapshotError::Identity);
                }
            }
        }
        Ok(())
    }

    /// Borrow packed UTF-16 units from a store-local (array (mut i16)).
    /// The caller meters consumption. Values retain lone surrogates.
    pub fn array16(
        &self,
        object: usize,
        start: usize,
        len: usize,
    ) -> Result<impl Iterator<Item = u16> + Send + '_, Error> {
        let indices = self.array16_range(object, start, len)?;
        let cells = self
            .heap
            .cells
            .read()
            .get(indices)
            .ok_or(Error::InvalidState)?;
        Ok(cells
            .iter()
            .map_while(|value| u16::try_from(value.i32().ok()?).ok()))
    }

    /// Validate the complete destination and fund the copy before writing.
    pub async fn write_array16(
        &mut self,
        object: usize,
        start: usize,
        units: &[u16],
    ) -> Result<(), Error> {
        let indices = self.array16_range(object, start, units.len())?;
        self.task.charge(units.len()).await?;
        let cells = self
            .heap
            .cells
            .write()
            .get_mut(indices)
            .ok_or(Error::InvalidState)?;
        for (cell, &unit) in cells.iter_mut().zip(units) {
            *cell = Value::I32(i32::from(unit));
        }
        Ok(())
    }

    fn array16_range(
        &self,
        object: usize,
        start: usize,
        len: usize,
    ) -> Result<core::ops::Range<usize>, Error> {
        self.check()?;
        let obj = self.heap.objects.get(object)?;
        let ty = get(self.view(obj.owner)?.types, obj.ty)?;
        if !matches!(ty.kind, Composite::Array(field) if field.mutable && field.ty == Packed::I16) {
            return Err(Trap::TypeMismatch.into());
        }
        let window = range(start, len, obj.fields.len, Trap::ArrayBounds)?;
        Ok(add(obj.fields.start, window.start)?..add(obj.fields.start, window.end)?)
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
        self.external(instance, item)
    }
    pub fn instance(&self, index: usize) -> Result<Instance, Error> {
        self.check()?;
        self.modules.read().get(index).ok_or(Error::Argument)?;
        Ok(Instance(index))
    }
    pub fn export_at(&self, instance: Instance, i: usize) -> Option<Extern> {
        self.external(instance, self.view(instance.0).ok()?.exports.get(i)?.item)
    }
    fn external(&self, instance: Instance, item: Item) -> Option<Extern> {
        let addr = self.addr(instance.0, item).ok()?;
        Some(match item {
            Item::Func(_) => Extern::Func(addr),
            Item::Global(_) => Extern::Global(addr),
            Item::Memory(_) => Extern::Memory(addr),
            Item::Table(_) => Extern::Table(addr),
            Item::Tag(_) => Extern::Tag(addr),
        })
    }
    /// The defining module supplies the type index space of an external.
    pub fn owner(&self, export: Extern) -> Result<View<'a>, Error> {
        self.view(self.owner_index(export)?)
    }
    fn owner_index(&self, export: Extern) -> Result<usize, Error> {
        self.check()?;
        Ok(match export {
            Extern::Func(i) => self.functions.get(i)?.owner,
            Extern::Global(i) => self.globals.get(i)?.owner,
            Extern::Table(i) => self.tables.at(i)?.owner,
            Extern::Tag(i) => self.tags.get(i)?.owner,
            Extern::Host(_) | Extern::Memory(_) => return Err(Error::Argument),
        })
    }
    pub fn function_index(&self, export: Extern) -> Result<u32, Error> {
        self.check()?;
        let Extern::Func(i) = export else {
            return Err(Error::Argument);
        };
        Ok(self.functions.get(i)?.index)
    }
    pub fn signature(&self, export: Extern) -> Result<(&'a [ValType], &'a [ValType]), Error> {
        let view = self.owner(export)?;
        let ty = match export {
            Extern::Func(i) => get(view.funcs, self.functions.get(i)?.index)?.ty,
            Extern::Tag(i) => self.tags.get(i)?.ty,
            Extern::Host(_) | Extern::Memory(_) | Extern::Table(_) | Extern::Global(_) => {
                return Err(Error::Argument);
            }
        };
        Ok(view.signature(ty)?)
    }
    /// Validate a conversion before the adapter performs the next observable
    /// operation. Never consume the pending call or publish the converted value.
    /// The actual call or write must still check all its operands.
    pub async fn check_operand(&mut self, operand: Operand, value: Value) -> Result<(), Error> {
        let (target, ty) = match operand {
            Operand::Parameter(target, index) => {
                let (params, _) = self.signature(target)?;
                (target, *params.get(index).ok_or(Error::Argument)?)
            }
            Operand::TableElement(table) => (table, ValType::Ref(self.table_type(table)?.0)),
            Operand::CallbackResult(index) => {
                let target = self.pending_call()?;
                let (_, results) = self.signature(target)?;
                (target, *results.get(index).ok_or(Error::Argument)?)
            }
        };
        let owner = self.owner_index(target)?;
        self.task.charge(1).await?;
        if !self.accept(owner, value, ty).await? {
            return Err(Error::Argument);
        }
        Ok(())
    }
    pub fn pending_call(&self) -> Result<Extern, Error> {
        self.check()?;
        let call = self.suspended.read().last().ok_or(Error::Argument)?;
        match call.operation {
            Pending::Call(addr) => Ok(Extern::Func(addr)),
            Pending::Notify(_) => Err(Error::Argument),
        }
    }

    /// Instantiate a one-global module using a host-supplied initial value.
    /// Its module defines the type and participates in ordinary persistence.
    pub async fn new_global(
        &mut self,
        module: &'a Module<H>,
        value: Value,
    ) -> Result<Extern, Error> {
        let View {
            globals: [_],
            types: [],
            imports: [],
            funcs: [],
            tables: [],
            memories: [],
            tags: [],
            elements: [],
            data: [],
            ..
        } = module.view()
        else {
            return Err(Error::Argument);
        };
        self.check()?;
        self.check_module(module)?;
        self.ready = false;
        let result = self.create_global(module, value).await;
        self.finish(&result);
        result
    }

    async fn create_global(
        &mut self,
        module: &'a Module<H>,
        value: Value,
    ) -> Result<Extern, Error> {
        let registration = self.register(module).await?;
        let owner = registration.owner;
        let ty = get(module.view().globals, 0)?;
        if !self.accept(owner, value, ty.ty).await? {
            self.addresses.pop()?;
            self.modules.pop()?;
            return Err(Error::Argument);
        }
        self.publish_source(registration)?;
        let addr = self.globals.count();
        self.globals
            .push(&mut self.task, Variable { owner, ty, value })
            .await?;
        self.bind(owner, Item::Global(0), addr)?;
        Ok(Extern::Global(addr))
    }
    pub fn global_type(&self, export: Extern) -> Result<Global, Error> {
        let i = self.global_address(export)?;
        Ok(self.globals.get(i)?.ty)
    }
    pub async fn global_set(&mut self, export: Extern, value: Value) -> Result<(), Error> {
        let i = self.global_address(export)?;
        let var = self.globals.get(i)?;
        if !var.ty.mutable {
            return Err(Error::Argument);
        }
        self.task.charge(1).await?;
        if !self.accept(var.owner, value, var.ty.ty).await? {
            return Err(Error::Argument);
        }
        self.globals.edit(i)?.value = value;
        Ok(())
    }
    pub fn global(&self, export: Extern) -> Result<Value, Error> {
        let i = self.global_address(export)?;
        Ok(self.globals.get(i)?.value)
    }
    pub fn table_type(&self, export: Extern) -> Result<(RefType, Bounds, usize), Error> {
        let i = self.table_address(export)?;
        let t = self.tables.at(i)?;
        Ok((t.ty, t.bounds, t.items.count()))
    }
    pub fn table_get(&self, export: Extern, slot: usize) -> Result<Value, Error> {
        let i = self.table_address(export)?;
        Ok(*self
            .tables
            .at(i)?
            .items
            .read()
            .get(slot)
            .ok_or(Trap::TableBounds)?)
    }
    pub async fn table_set(
        &mut self,
        export: Extern,
        slot: usize,
        value: Value,
    ) -> Result<(), Error> {
        let addr = self.table_value(export, value).await?;
        *self
            .tables
            .edit(addr)?
            .items
            .write()
            .get_mut(slot)
            .ok_or(Trap::TableBounds)? = value;
        Ok(())
    }
    pub async fn table_grow(
        &mut self,
        export: Extern,
        delta: usize,
        value: Value,
    ) -> Result<Value, Error> {
        let addr = self.table_value(export, value).await?;
        let t = self.tables.edit(addr)?;
        grow(&mut self.task, &mut t.items, t.bounds, delta, 1, value).await
    }
    async fn table_value(&mut self, export: Extern, value: Value) -> Result<usize, Error> {
        let i = self.table_address(export)?;
        self.task.charge(1).await?;
        let t = self.tables.at(i)?;
        if !self.accept(t.owner, value, ValType::Ref(t.ty)).await? {
            return Err(Error::Argument);
        }
        Ok(i)
    }
    pub fn memory_type(&self, export: Extern) -> Result<Bounds, Error> {
        let i = self.memory_address(export)?;
        Ok(self.memories.at(i)?.bounds)
    }
    /// Successful growth invalidates external views even when the delta is zero.
    pub fn memory_epoch(&self, export: Extern) -> Result<usize, Error> {
        let i = self.memory_address(export)?;
        Ok(self.memories.at(i)?.epoch)
    }
    pub fn memory_mut(&mut self, export: Extern) -> Result<&mut [u8], Error> {
        let i = self.memory_address(export)?;
        let memory = self.memories.edit(i)?;
        memory.modified.include(0..memory.bytes.count());
        Ok(memory.bytes.write())
    }

    /// Authorize a shared alias before the caller replaces its backing
    /// allocation. Only the latest view may be extended after growth.
    pub fn check_memory_alias(
        &self,
        export: Extern,
        previous: Option<MirrorId>,
        len: usize,
    ) -> Result<MemoryId, Error> {
        let addr = self.memory_address(export)?;
        let memory = self.memories.at(addr)?;
        if !memory.bounds.shared
            || memory.bytes.count() != len
            || memory.mirror.map(|m| m.id) != previous
            || memory.mirror.is_some_and(|m| m.epoch == memory.epoch)
        {
            return Err(Error::Argument);
        }
        Ok(MemoryId(addr))
    }

    /// Only successful private growth permits the current mirror to detach.
    pub fn detach_memory_mirror(
        &mut self,
        export: Extern,
        id: MirrorId,
        release: impl FnOnce(MemoryId) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let i = self.memory_address(export)?;
        let memory = self.memories.edit(i)?;
        let mirror = memory.mirror.ok_or(Error::Argument)?;
        if memory.bounds.shared || mirror.id != id || mirror.epoch == memory.epoch {
            return Err(Error::Argument);
        }
        release(MemoryId(i))?;
        memory.mirror = None;
        Ok(())
    }

    /// Transfer with the sole mirror of this store address. Only a
    /// successful refresh acknowledges outstanding native writes.
    pub fn sync_memory(
        &mut self,
        export: Extern,
        id: MirrorId,
        len: usize,
        direction: SyncDirection,
        transfer: impl FnOnce(MemoryId, MirrorTransfer<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let i = self.memory_address(export)?;
        let memory = self.memories.edit(i)?;
        let full = memory.bytes.count();
        let next = Mirror {
            id,
            len,
            epoch: memory.epoch,
        };
        let pending = memory.modified.range();
        let visible = pending.start.min(len)..pending.end.min(len);
        let (binding, action) = match (memory.mirror, direction) {
            (None, SyncDirection::Refresh) if id.is_original() && len == full => {
                (next, MirrorTransfer::Initialize(memory.bytes.read()))
            }
            (Some(m), SyncDirection::Refresh)
                if memory.bounds.shared
                    && m.epoch < memory.epoch
                    && id.extends(m.id)
                    && len == full =>
            {
                // The newly visible suffix may contain writes made while
                // the previous view exposed only a prefix.
                (
                    next,
                    MirrorTransfer::Refresh {
                        source: memory.bytes.read(),
                        modified: 0..len,
                    },
                )
            }
            (Some(m), direction)
                if m.id == id
                    && m.len == len
                    && (m.epoch == memory.epoch || memory.bounds.shared) =>
            {
                let action = match direction {
                    SyncDirection::Publish => {
                        if !visible.is_empty() {
                            return Err(Error::Argument);
                        }
                        MirrorTransfer::Publish(
                            memory
                                .bytes
                                .write()
                                .get_mut(..len)
                                .ok_or(Error::InvalidState)?,
                        )
                    }
                    SyncDirection::Refresh => MirrorTransfer::Refresh {
                        source: memory.bytes.read().get(..len).ok_or(Error::InvalidState)?,
                        modified: visible,
                    },
                };
                (m, action)
            }
            _ => return Err(Error::Argument),
        };
        transfer(MemoryId(i), action)?;
        memory.mirror = Some(binding);
        if direction == SyncDirection::Refresh {
            memory.modified = Modified::default();
        }
        Ok(())
    }

    pub async fn memory_grow(&mut self, export: Extern, delta: usize) -> Result<Value, Error> {
        let i = self.memory_address(export)?;
        self.task.charge(1).await?;
        self.memories.edit(i)?.grow(&mut self.task, delta).await
    }
    pub fn memory(&self, export: Extern) -> Result<&[u8], Error> {
        let i = self.memory_address(export)?;
        Ok(self.memories.at(i)?.bytes.read())
    }
    fn global_address(&self, export: Extern) -> Result<usize, Error> {
        self.check()?;
        let Extern::Global(i) = export else {
            return Err(Error::Argument);
        };
        Ok(i)
    }
    fn table_address(&self, export: Extern) -> Result<usize, Error> {
        self.check()?;
        let Extern::Table(i) = export else {
            return Err(Error::Argument);
        };
        Ok(i)
    }
    fn memory_address(&self, export: Extern) -> Result<usize, Error> {
        self.check()?;
        let Extern::Memory(i) = export else {
            return Err(Error::Argument);
        };
        Ok(i)
    }
    fn check(&self) -> Result<(), Error> {
        if !self.ready {
            return Err(Error::InvalidState);
        }
        self.task.check()
    }
    fn canonical(&self, owner: usize, ty: u32) -> Result<usize, Error> {
        Ok(self
            .identities
            .at(add(self.modules.at(owner)?.types, ix(ty)?)?)?
            .canonical)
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
    async fn identify(&mut self, owner: usize, publish: bool) -> Result<(), Error> {
        let view = self.view(owner)?;
        self.identities
            .room(&mut self.task, view.types.len())
            .await?;
        for (i, t) in indexed(view.types) {
            if t.group.start != i {
                continue;
            }
            let pos = if ix(t.canonical)? < i {
                Position::Existing(self.canonical(owner, t.canonical)?)
            } else {
                self.find_group(owner, t.group, t.cost).await?
            };
            let here = self.identities.count();
            let first = match pos {
                Position::Existing(id) => id,
                Position::Vacant { .. } => here,
            };
            for k in 0..t.group.len {
                self.identities.put(Identity::new(owner, add(first, k)?))?;
            }
            if publish && let Position::Vacant { parent, right } = pos {
                self.groups
                    .insert(&mut self.identities, parent, right, here)?;
            }
        }
        Ok(())
    }

    async fn find_group(
        &mut self,
        owner: usize,
        group: Span,
        cost: usize,
    ) -> Result<Position, Error> {
        let view = self.view(owner)?;
        let mut current = self.groups.root;
        let mut parent = NONE;
        let mut right = false;
        while current != NONE {
            // One structural comparison and at most one rebalance step on
            // the way back up. Only canonical group heads enter the tree.
            self.task.charge(add(cost, 1)?).await?;
            let other = self.identities.at(current)?.owner;
            let image = self.modules.at(other)?;
            let index = sub(current, image.types)?;
            let other_group = image
                .view
                .types
                .get(index)
                .ok_or(Error::InvalidState)?
                .group;
            let order = view.group_order(group, image.view, other_group, |x, y| {
                Ok::<_, Error>(self.canonical(owner, x)?.cmp(&self.canonical(other, y)?))
            })?;
            if order == Ordering::Equal {
                return Ok(Position::Existing(current));
            }
            right = order == Ordering::Greater;
            parent = current;
            current = self.identities.at(current)?.child(right);
        }
        Ok(Position::Vacant { parent, right })
    }

    /// The callback resolves only explicitly granted names. Active segments
    /// and start functions may have visible effects even if instantiation traps.
    pub async fn instantiate(
        &mut self,
        module: &'a Module<H>,
        mut resolve: impl FnMut(&Self, &str, &str) -> Option<Extern> + Send,
    ) -> Result<Instance, Error> {
        let Step::Instance(i) = pin!(self.link(
            module,
            |s, m, n| resolve(s, m, n).map(Binding::External),
            HostCalls::Direct
        ))
        .await?
        else {
            return Err(Error::InvalidState);
        };
        Ok(i)
    }

    /// Like instantiate, but return each imported host call in the start function.
    pub async fn begin_instantiate(
        &mut self,
        module: &'a Module<H>,
        mut resolve: impl FnMut(&Self, &str, &str) -> Option<Extern> + Send,
    ) -> Result<Step, Error> {
        pin!(self.link(
            module,
            |s, m, n| resolve(s, m, n).map(Binding::External),
            HostCalls::Suspend
        ))
        .await
    }

    /// Begin collecting converted imports for an adapter. The store reuses
    /// the charged capacity at the next entry, including nested entries.
    pub async fn imports(
        &mut self,
        module: &'a Module<H>,
    ) -> Result<ImportBuilder<'_, 'a, H>, Error> {
        self.check()?;
        let count = module.view().imports.len();
        self.task.charge(count).await?;
        self.imports.truncate(0);
        self.imports.room(&mut self.task, count).await?;
        Ok(ImportBuilder {
            store: self,
            module,
        })
    }

    /// Scope provisional type identities to a single import collection.
    /// A getter can abandon a collection or start another one. Begin cold
    /// so scratch left by a failed getter never affects later fuel or restore.
    pub fn begin_import_checks(&mut self, module: &'a Module<H>) -> usize {
        self.discard_import_types();
        module.view().imports.len()
    }

    fn committed_types(&self) -> usize {
        self.import_types
            .as_ref()
            .map_or_else(|| self.identities.count(), |t| t.base)
    }

    fn discard_import_types(&mut self) {
        if let Some(types) = self.import_types.take() {
            self.identities.truncate(types.base);
        }
    }

    /// Check a concrete reference during JS conversion, before another
    /// import getter can run. Never publish a provisional type or instance.
    /// Start each list with [`Self::begin_import_checks`]. A snapshot saves
    /// committed instances and capacity only. Restart any pending import
    /// checks after a snapshot boundary, even when continuing on the live store.
    pub async fn check_import_global(
        &mut self,
        module: &'a Module<H>,
        ordinal: usize,
        value: Value,
    ) -> Result<(), Error> {
        self.check()?;
        let v = module.view();
        let Item::Global(i) = v.imports.get(ordinal).ok_or(Error::Argument)?.item else {
            return Err(Error::Argument);
        };
        let ty = get(v.globals, i)?.ty;
        let (registration, linked) = self.registration(module)?;
        let owner = registration.owner;
        let accepted = if linked.source < owner {
            self.accept(linked.source, value, ty).await?
        } else {
            if self
                .import_types
                .as_ref()
                .is_some_and(|t| !core::ptr::eq(t.source, v.bytes))
            {
                self.discard_import_types();
            }
            self.ready = false;
            self.modules.push(&mut self.task, linked).await?;
            if self.import_types.is_none() {
                self.task.charge(v.types.len()).await?;
                self.identify(owner, false).await?;
                self.import_types = Some(ImportTypes {
                    source: v.bytes,
                    base: linked.types,
                });
            }
            let accepted = self.accept(owner, value, ty).await?;
            // Reuse type IDs for the next conversion. Never leave a source
            // or instance installed while an import getter runs.
            self.modules.truncate(owner);
            self.ready = true;
            accepted
        };
        if accepted {
            Ok(())
        } else {
            Err(Error::Argument)
        }
    }

    /// Check hard bounds before changing the store. Adapters can report
    /// these rejections to the guest without masking a later, fatal failure.
    pub fn check_module(&self, module: &Module<H>) -> Result<(), Error> {
        if !module.admitted(self.task.host) {
            return Err(Error::Limit(Resource::Modules));
        }
        if !module.fits_instance(self.task.host) {
            return Err(Error::Limit(Resource::MemoryBytes));
        }
        self.task
            .bound(Resource::Modules, add(self.modules.count(), 1)?)?;
        let memory = mul(extent(module.defined_memory_pages())?, PAGE)?;
        let elements = extent(module.defined_table_elements())?;
        let tables = mul(elements, size_of::<Value>())?;
        add(self.live(), add(memory, tables)?)?;
        let work = add(module.view().bytes.len(), add(memory, elements)?)?;
        add(self.spent(), work)?;
        Ok(())
    }

    async fn link(
        &mut self,
        module: &'a Module<H>,
        resolve: impl FnMut(&Self, &str, &str) -> Option<Binding> + Send,
        calls: HostCalls,
    ) -> Result<Step, Error> {
        self.check()?;
        self.check_module(module)?;
        self.ready = false;
        self.reset();
        let result = pin!(self.create(module, resolve, calls)).await;
        self.finish(&result);
        result
    }

    // A nested entry owns only the suffix above the last suspended call.
    fn reset(&mut self) {
        if let Some(c) = self.suspended.read().last() {
            self.stack.frames.truncate(c.frames);
            self.stack.labels.truncate(c.labels);
            self.stack.values.truncate(c.values);
            self.visible = c.values;
        } else {
            self.stack.clear();
            self.visible = 0;
        }
    }
    fn floor(&self) -> usize {
        self.suspended.read().last().map_or(0, |c| c.frames)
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
                | Error::Pump(_),
            ) => false,
        };
        if result.is_err() {
            self.reset();
        }
    }
    async fn create(
        &mut self,
        module: &'a Module<H>,
        mut resolve: impl FnMut(&Self, &str, &str) -> Option<Binding> + Send,
        calls: HostCalls,
    ) -> Result<Step, Error> {
        let base = self.addresses.count();
        let types = self.committed_types();
        let funcs = self.functions.count();
        let globals = self.globals.count();
        let wrapped = self.wrapped.count();
        let registration = self.register(module).await?;
        let owner = registration.owner;
        let v = self.view(owner)?;
        for import in v.imports {
            self.task.check()?;
            let external = resolve(self, v.name(import.module)?, v.name(import.name)?);
            self.task.check()?;
            let addr = match external {
                Some(Binding::External(Extern::Global(addr))) if addr >= globals => None,
                Some(Binding::External(e)) => self.resolve(owner, import.item, e).await?,
                Some(Binding::Immutable(value)) => {
                    self.import_global(owner, import.item, value).await?
                }
                Some(Binding::Wrapped(r)) => {
                    let eq = ValType::reference(false, HeapType::Eq);
                    if self.accept(owner, Value::Ref(r), eq).await? {
                        let value = Value::Ref(self.wrap(r).await?);
                        self.import_global(owner, import.item, value).await?
                    } else {
                        None
                    }
                }
                None => None,
            };
            let Some(addr) = addr else {
                self.modules.truncate(owner);
                self.functions.truncate(funcs);
                self.globals.truncate(globals);
                self.wrapped.truncate(wrapped);
                self.identities.truncate(types);
                self.addresses.truncate(base);
                return Err(Error::Unlinkable);
            };
            self.bind(owner, import.item, addr)?;
        }
        if !v.imports.is_empty() && self.modules.at(owner)?.source == owner {
            // Linking must see prior identities but a rejected import
            // must not put any new groups into the shared index. Commit
            // in the same order using the already reserved rows.
            self.identities.truncate(types);
            self.identify(owner, true).await?;
        }
        self.publish_source(registration)?;
        pin!(self.allocate(owner)).await?;
        pin!(self.initialize(owner)).await?;
        if let Some(start) = v.start {
            let addr = self.addr(owner, Item::Func(start))?;
            return pin!(self.run(Some(addr), Some(Instance(owner)), calls)).await;
        }
        self.task.check()?;
        Ok(Step::Instance(Instance(owner)))
    }
    // A module owns a nonempty, immutable binary. Its address only
    // determines the search path, never record order, identity or fuel.
    fn source(&self, bytes: &[u8]) -> Result<(usize, Option<Edge>), Error> {
        Edge::find(
            self.modules.read(),
            bytes.as_ptr().addr(),
            |row| core::ptr::eq(bytes, row.view.bytes),
            |row| row.children,
        )
    }

    // Do not leave links into a suffix rolled back by a rejected import
    // or an incompatible global initializer.
    fn publish_source(&mut self, registration: Registration) -> Result<(), Error> {
        if let Some(edge) = registration.edge {
            edge.attach(
                &mut self.modules.edit(edge.parent)?.children,
                registration.owner,
            )?;
        }
        Ok(())
    }

    async fn register(&mut self, module: &'a Module<H>) -> Result<Registration, Error> {
        self.discard_import_types();
        let (registration, linked) = self.registration(module)?;
        self.task.charge(linked.view.bytes.len()).await?;
        self.install(&linked, linked.view.imports.is_empty())
            .await?;
        Ok(registration)
    }

    fn registration(&self, module: &'a Module<H>) -> Result<(Registration, Linked<'a>), Error> {
        let v = module.view();
        let owner = self.modules.count();
        let (source, edge) = self.source(v.bytes)?;
        let base = self.addresses.count();
        let types = if source == owner {
            self.committed_types()
        } else {
            self.modules.at(source)?.types
        };
        let mut linked = Linked::new(
            &v,
            source,
            base,
            types,
            self.data.count(),
            self.elements.count(),
        )?;
        linked.catalog_id = module.catalog_id();
        Ok((Registration { owner, edge }, linked))
    }

    async fn install(&mut self, linked: &Linked<'a>, publish: bool) -> Result<(), Error> {
        let owner = self.modules.count();
        let base = self.addresses.count();
        self.addresses
            .fill(&mut self.task, sub(linked.end, base)?, UNLINKED)
            .await?;
        self.modules.push(&mut self.task, *linked).await?;
        if linked.source == owner {
            self.identify(owner, publish).await?;
        }
        Ok(())
    }
    async fn import_global(
        &mut self,
        owner: usize,
        item: Item,
        value: Value,
    ) -> Result<Option<usize>, Error> {
        let Item::Global(i) = item else {
            return Ok(None);
        };
        let ty = get(self.view(owner)?.globals, i)?;
        if ty.mutable || !self.accept(owner, value, ty.ty).await? {
            return Ok(None);
        }
        let addr = self.globals.count();
        self.globals
            .push(&mut self.task, Variable { owner, ty, value })
            .await?;
        Ok(Some(addr))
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
        for (i, f) in indexed(v.funcs) {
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
        for (i, &ty) in indexed(v.tags) {
            let item = Item::Tag(index(i)?);
            if self.addr(owner, item)? == UNLINKED {
                self.bind(owner, item, self.tags.count())?;
                self.tags.push(&mut self.task, Tag { owner, ty }).await?;
            }
        }
        Ok(())
    }
    async fn allocate(&mut self, owner: usize) -> Result<(), Error> {
        self.define_functions(owner).await?;
        let v = self.view(owner)?;
        for (i, &bounds) in indexed(v.memories) {
            let item = Item::Memory(index(i)?);
            if self.addr(owner, item)? != UNLINKED {
                continue;
            }
            let len = mul(extent(bounds.min)?, PAGE)?;
            self.task.charge(len).await?;
            let mut bytes = List::new(self.task.host);
            bytes.fill(&mut self.task, len, 0).await?;
            self.bind(owner, item, self.memories.count())?;
            self.memories
                .push(
                    &mut self.task,
                    Memory {
                        modified: Modified::default(),
                        bounds,
                        bytes,
                        mirror: None,
                        epoch: 0,
                    },
                )
                .await?;
        }
        self.allocate_values(owner).await
    }
    async fn allocate_values(&mut self, owner: usize) -> Result<(), Error> {
        let v = self.view(owner)?;
        for (i, &ty) in indexed(v.globals) {
            if let Some(pc) = ty.init {
                let value = pin!(self.expression(owner, pc)).await?;
                self.bind(owner, Item::Global(index(i)?), self.globals.count())?;
                self.globals
                    .push(&mut self.task, Variable { owner, ty, value })
                    .await?;
            }
        }
        for (i, table) in indexed(v.tables) {
            let item = Item::Table(index(i)?);
            if self.addr(owner, item)? != UNLINKED {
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
        for (i, e) in indexed(v.elements) {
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
        for (i, d) in indexed(v.data) {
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
        let block = self.memories.edit(addr)?;
        let memory = block.bytes.write();
        let from = range(src, n, bytes.len(), Trap::MemoryBounds)?;
        let to = range(dst, n, memory.len(), Trap::MemoryBounds)?;
        self.task.charge(n).await?;
        block.modified.include(to.clone());
        copy_slice(memory.get_mut(to), bytes.get(from))
    }

    async fn expression(&mut self, owner: usize, mut pc: usize) -> Result<Value, Error> {
        let v = self.view(owner)?;
        loop {
            self.task.charge(1).await?;
            let ins = decode(v.bytes, pc)?;
            if ins.op == op::END {
                return self.stack.values.pop();
            }
            pin!(self.operand(owner, ins)).await?;
            pc = ins.next;
        }
    }

    /// Run one top-level call. Results borrow the reusable operand stack.
    pub async fn invoke(&mut self, export: Extern, args: &[Value]) -> Result<&[Value], Error> {
        pin!(self.enter(export, args, HostCalls::Direct)).await?;
        self.values()
    }

    /// Pause for imported calls and shared memory notifications. The embedder
    /// can reenter from a call and resume suspended operations in LIFO order.
    pub async fn begin_invoke(&mut self, export: Extern, args: &[Value]) -> Result<Step, Error> {
        pin!(self.enter(export, args, HostCalls::Suspend)).await
    }

    /// Results or arguments of the last successful step, until the next entry.
    pub fn values(&self) -> Result<&[Value], Error> {
        self.check()?;
        self.stack
            .values
            .read()
            .get(self.visible..)
            .ok_or(Error::InvalidState)
    }

    async fn enter(
        &mut self,
        export: Extern,
        args: &[Value],
        calls: HostCalls,
    ) -> Result<Step, Error> {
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
        self.reset();
        let result = pin!(self.start(addr, f.owner, args, params, calls)).await;
        self.finish(&result);
        result
    }
    async fn start(
        &mut self,
        addr: usize,
        owner: usize,
        args: &[Value],
        params: &[ValType],
        calls: HostCalls,
    ) -> Result<Step, Error> {
        self.task.charge(add(args.len(), 1)?).await?;
        self.stack.values.room(&mut self.task, args.len()).await?;
        for (arg, ty) in args.iter().zip(params) {
            if !self.accept(owner, *arg, *ty).await? {
                return Err(Error::Argument);
            }
            self.stack.values.put(*arg)?;
        }
        pin!(self.run(Some(addr), None, calls)).await
    }

    /// Number of suspended calls and notifications. A reentrant adapter
    /// must only answer its own suspension, one above its entry depth.
    pub fn suspension_depth(&self) -> usize {
        self.suspended.count()
    }

    /// Abandon entries interrupted in adapter code. Keep the caller's
    /// suspended frames and all completed effects, not the callee's stack.
    pub fn abandon_to(&mut self, depth: usize) -> Result<(), Error> {
        self.check()?;
        if depth > self.suspended.count() {
            return Err(Error::Argument);
        }
        self.suspended.truncate(depth);
        self.reset();
        Ok(())
    }

    /// Supply the most recent suspended call's results or throw into its
    /// Wasm frames. Invalid results abort only this entry.
    pub async fn resume(&mut self, reply: Result<&[Value], Error>) -> Result<Step, Error> {
        self.check()?;
        if self.suspended.count() == 0 {
            return Err(Error::Argument);
        }
        self.ready = false;
        self.reset();
        let c = self.suspended.pop()?;
        self.visible = self.suspended.read().last().map_or(0, |p| p.values);
        self.stack.values.truncate(c.start);
        let result = pin!(self.reply(c, reply)).await;
        self.finish(&result);
        result
    }

    async fn reply(&mut self, c: Suspended, reply: Result<&[Value], Error>) -> Result<Step, Error> {
        match (c.operation, reply) {
            (Pending::Call(_), Err(Error::Exception(id))) => pin!(self.unwind(id)).await?,
            (_, Err(error)) => return Err(error),
            (Pending::Notify(limit), Ok([Value::I32(count)])) if count.cast_unsigned() <= limit => {
                self.stack.values.put(Value::I32(*count))?;
            }
            (Pending::Notify(_), Ok(_)) => return Err(Error::Argument),
            (Pending::Call(addr), Ok(values)) => {
                let f = self.functions.get(addr)?;
                let v = self.view(f.owner)?;
                let (_, results) = v.signature(get(v.funcs, f.index)?.ty)?;
                if results.len() != values.len() {
                    return Err(Error::Argument);
                }
                self.stack
                    .values
                    .room(&mut self.task, results.len())
                    .await?;
                for (value, ty) in values.iter().zip(results) {
                    if !self.accept(f.owner, *value, *ty).await? {
                        return Err(Error::Argument);
                    }
                    self.stack.values.put(*value)?;
                }
            }
        }
        pin!(self.run(None, c.instance, HostCalls::Suspend)).await
    }

    async fn suspend(
        &mut self,
        operation: Pending,
        instance: Option<Instance>,
        start: usize,
    ) -> Result<(), Error> {
        self.task
            .host
            .allow_callback(self.suspended.count())
            .map_err(Error::Host)?;
        self.suspended
            .push(
                &mut self.task,
                Suspended {
                    operation,
                    instance,
                    start,
                    values: self.stack.values.count(),
                    labels: self.stack.labels.count(),
                    frames: self.stack.frames.count(),
                },
            )
            .await?;
        self.visible = start;
        Ok(())
    }

    async fn call(
        &mut self,
        addr: usize,
        mode: CallMode,
        instance: Option<Instance>,
        calls: HostCalls,
    ) -> Result<Option<Step>, Error> {
        let f = self.functions.get(addr)?;
        let v = self.view(f.owner)?;
        let func = get(v.funcs, f.index)?;
        let (params, results) = v.signature(func.ty)?;
        if mode == CallMode::Tail {
            self.stack.tail(&mut self.task, params.len()).await?;
        }
        if let Some(key) = f.host {
            self.task
                .charge(add(params.len(), add(results.len(), 1)?)?)
                .await?;
            let start = sub(self.stack.values.count(), params.len())?;
            let out = self.stack.values.count();
            if calls == HostCalls::Suspend {
                self.suspend(Pending::Call(addr), instance, start).await?;
                return Ok(Some(Step::Call {
                    key,
                    function: Extern::Func(addr),
                }));
            }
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
            for (i, t) in indexed(results) {
                let val = self.stack.values.get(add(out, i)?)?;
                if !self.accept(f.owner, val, *t).await? {
                    return Err(Error::Argument);
                }
            }
            self.stack
                .keep(&mut self.task, start, results.len())
                .await?;
        } else {
            self.stack.call(&mut self.task, f.owner, v, func).await?;
        }
        Ok(None)
    }
    async fn run(
        &mut self,
        addr: Option<usize>,
        instance: Option<Instance>,
        calls: HostCalls,
    ) -> Result<Step, Error> {
        if let Some(addr) = addr
            && let Some(step) = pin!(self.call(addr, CallMode::Regular, instance, calls)).await?
        {
            return Ok(step);
        }
        pin!(self.drive(instance, calls)).await
    }

    async fn drive(&mut self, instance: Option<Instance>, calls: HostCalls) -> Result<Step, Error> {
        let floor = self.floor();
        while self.stack.frames.count() > floor {
            let frame = self.stack.frame()?;
            self.task.charge(1).await?;
            let owner = frame.owner;
            let bytes = self.view(owner)?.bytes;
            // Charge variable-length immediates before scanning their vectors.
            let mut header = Reader::new(bytes, frame.pc);
            let opcode = op::single(header.byte()?);
            if matches!(opcode, Some(op::BR_TABLE | op::TRY_TABLE)) {
                if opcode == Some(op::TRY_TABLE) {
                    header.block()?;
                }
                self.task.charge(ix(header.u32()?)?).await?;
            }
            let ins = decode(bytes, frame.pc)?;
            self.stack.jump(ins.next)?;
            match (ins.op, ins.arg) {
                (
                    op::CALL
                    | op::CALL_INDIRECT
                    | op::RETURN_CALL
                    | op::RETURN_CALL_INDIRECT
                    | op::CALL_REF
                    | op::RETURN_CALL_REF,
                    _,
                ) => {
                    let addr = self.callee(owner, ins).await?;
                    let mode = if matches!(
                        ins.op,
                        op::RETURN_CALL | op::RETURN_CALL_INDIRECT | op::RETURN_CALL_REF
                    ) {
                        CallMode::Tail
                    } else {
                        CallMode::Regular
                    };
                    if let Some(step) = pin!(self.call(addr, mode, instance, calls)).await? {
                        return Ok(step);
                    }
                }
                (code, _)
                    if code.between(op::UNREACHABLE, op::RETURN)
                        || matches!(
                            code,
                            op::DELEGATE
                                | op::CATCH_ALL
                                | op::TRY_TABLE
                                | op::BR_ON_NULL
                                | op::BR_ON_NON_NULL
                                | op::BR_ON_CAST
                                | op::BR_ON_CAST_FAIL
                        ) =>
                {
                    pin!(self.control(frame, ins)).await?
                }
                (op::DROP, _) => {
                    self.stack.values.pop()?;
                }
                (op::SELECT | op::TYPED_SELECT, _) => {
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
                (op::LOCAL_GET | op::LOCAL_SET | op::LOCAL_TEE, Immediate::U32(idx)) => {
                    let idx = add(frame.base, ix(idx)?)?;
                    if ins.op == op::LOCAL_GET {
                        let val = self.stack.values.get(idx)?;
                        self.stack.values.push(&mut self.task, val).await?;
                    } else {
                        let val = self.stack.values.pop()?;
                        *self.stack.values.edit(idx)? = val;
                        if ins.op == op::LOCAL_TEE {
                            self.stack.values.put(val)?;
                        }
                    }
                }
                (op::GLOBAL_SET, Immediate::U32(idx)) => {
                    let slot = self.addr(owner, Item::Global(idx))?;
                    self.globals.edit(slot)?.value = self.stack.values.pop()?;
                }
                (
                    op::TABLE_GET
                    | op::TABLE_SET
                    | op::MEMORY_SIZE
                    | op::MEMORY_GROW
                    | op::MEMORY_INIT
                    | op::DATA_DROP
                    | op::MEMORY_COPY
                    | op::MEMORY_FILL
                    | op::TABLE_INIT
                    | op::ELEM_DROP
                    | op::TABLE_COPY
                    | op::TABLE_GROW
                    | op::TABLE_SIZE
                    | op::TABLE_FILL,
                    _,
                ) => pin!(self.bulk(owner, ins)).await?,
                (op::MEMORY_ATOMIC_NOTIFY, Immediate::Mem(arg)) => {
                    if let Some(step) = pin!(self.notify(owner, arg, instance, calls)).await? {
                        return Ok(step);
                    }
                }
                // An exclusive store executes one agent at a time.
                (op::ATOMIC_FENCE, _) => (),
                (_, Immediate::Mem(arg)) => {
                    let addr = self.addr(owner, Item::Memory(arg.memory))?;
                    let mem = self.memories.edit(addr)?;
                    if let Some(v) =
                        access(mem.bytes.write(), &mut mem.modified, ins.op, arg, || {
                            self.stack.values.take()
                        })?
                    {
                        self.stack.values.put(v)?;
                    }
                }
                _ => pin!(self.operand(owner, ins)).await?,
            }
        }
        self.task.check()?;
        Ok(instance.map_or(Step::Return, Step::Instance))
    }

    async fn notify(
        &mut self,
        owner: usize,
        arg: willclimb_types::MemArg,
        instance: Option<Instance>,
        calls: HostCalls,
    ) -> Result<Option<Step>, Error> {
        let memory = self.addr(owner, Item::Memory(arg.memory))?;
        let mem = self.memories.at(memory)?;
        let count = self.stack.values.pop()?.i32()?.cast_unsigned();
        let address =
            willclimb_memory::notify_address(self.stack.values.pop()?, arg, mem.bytes.count())?;
        if calls == HostCalls::Suspend && mem.bounds.shared && count != 0 {
            self.suspend(Pending::Notify(count), instance, self.stack.values.count())
                .await?;
            return Ok(Some(Step::Notify {
                memory,
                address,
                count,
            }));
        }
        self.stack.values.put(Value::I32(0))?;
        Ok(None)
    }

    async fn control(
        &mut self,
        frame: willclimb_stack::Frame,
        ins: Instruction,
    ) -> Result<(), Error> {
        let owner = frame.owner;
        let v = self.view(owner)?;
        match (ins.op, ins.arg) {
            (op::UNREACHABLE, _) => return Err(Trap::Unreachable.into()),
            (op::NOP, _) => (),
            (op::BLOCK | op::LOOP | op::IF | op::TRY | op::TRY_TABLE, _) => {
                self.stack.block(&mut self.task, v, frame.pc, ins).await?
            }
            (op::ELSE | op::CATCH | op::CATCH_ALL, _) => {
                self.stack.branch(&mut self.task, 0).await?
            }
            (op::THROW, Immediate::U32(tag)) => pin!(self.throw(owner, Some(tag))).await?,
            (op::RETHROW, Immediate::U32(depth)) => {
                let i = sub(sub(self.stack.labels.count(), 1)?, ix(depth)?)?;
                let Some(Handler::Caught(id)) = self.stack.labels.get(i)?.handler else {
                    return Err(Error::InvalidState);
                };
                pin!(self.unwind(id)).await?;
            }
            (op::THROW_REF, Immediate::None) => pin!(self.throw(owner, None)).await?,
            (op::END | op::DELEGATE, _) => self.stack.end(&mut self.task).await?,
            (op::BR | op::BR_IF, Immediate::U32(idx)) => {
                if ins.op == op::BR || self.stack.values.pop()?.i32()? != 0 {
                    self.stack.branch(&mut self.task, ix(idx)?).await?;
                }
            }
            (op::BR_TABLE, Immediate::List { start, count }) => {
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
            (op::RETURN, _) => {
                let depth = sub(sub(self.stack.labels.count(), 1)?, frame.labels)?;
                self.stack.branch(&mut self.task, depth).await?;
            }
            (op::BR_ON_NULL | op::BR_ON_NON_NULL, Immediate::U32(idx)) => {
                let v = self.stack.values.pop()?;
                let null = v.reference()? == Reference::Null;
                if !null {
                    self.stack.values.put(v)?;
                }
                if null == (ins.op == op::BR_ON_NULL) {
                    self.stack.branch(&mut self.task, ix(idx)?).await?;
                }
            }
            (op::BR_ON_CAST | op::BR_ON_CAST_FAIL, Immediate::Cast { target, to, .. }) => {
                let v = self
                    .stack
                    .values
                    .read()
                    .last()
                    .copied()
                    .ok_or(Error::InvalidState)?;
                if self.accept(owner, v, ValType::Ref(to)).await? == (ins.op == op::BR_ON_CAST) {
                    self.stack.branch(&mut self.task, ix(target)?).await?;
                }
            }
            _ => return Err(Error::InvalidState),
        }
        Ok(())
    }
    async fn callee(&mut self, owner: usize, ins: Instruction) -> Result<usize, Error> {
        let (ty, t) = match (ins.op, ins.arg) {
            (op::CALL | op::RETURN_CALL, Immediate::U32(i)) => {
                return self.addr(owner, Item::Func(i));
            }
            (op::CALL_REF | op::RETURN_CALL_REF, Immediate::U32(_)) => {
                return function(self.stack.values.pop()?);
            }
            (op::CALL_INDIRECT | op::RETURN_CALL_INDIRECT, Immediate::Pair(ty, t)) => (ty, t),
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
            (op::GLOBAL_GET, Immediate::U32(idx)) => {
                self.globals
                    .get(self.addr(owner, Item::Global(idx))?)?
                    .value
            }
            (op::I32_CONST, Immediate::I32(v)) => Value::I32(v),
            (op::I64_CONST, Immediate::I64(v)) => Value::I64(v),
            (op::F32_CONST, Immediate::F32(v)) => Value::F32(v),
            (op::F64_CONST, Immediate::F64(v)) => Value::F64(v),
            (op::V128_CONST, Immediate::V128(v)) => Value::V128(v),
            (op::REF_NULL, _) => Value::Ref(Reference::Null),
            (op::REF_IS_NULL, _) => Value::I32(i32::from(
                self.stack.values.pop()?.reference()? == Reference::Null,
            )),
            (op::REF_FUNC, Immediate::U32(idx)) => {
                Value::Ref(Reference::Func(self.addr(owner, Item::Func(idx))?))
            }
            (op::REF_EQ, _) => Value::I32(i32::from(
                self.stack.values.pop()? == self.stack.values.pop()?,
            )),
            (op::REF_AS_NON_NULL, _) => {
                let v = self.stack.values.pop()?;
                if v.reference()? == Reference::Null {
                    return Err(Trap::Null.into());
                }
                v
            }
            (code, _) if code.between(op::STRUCT_NEW, op::ARRAY_INIT_ELEM) => {
                let view = self.view(owner)?;
                let linked = self.modules.at(owner)?;
                let mut data: &[u8] = &[];
                let mut elem: &[Value] = &[];
                if let (op::ARRAY_NEW_DATA | op::ARRAY_INIT_DATA, Immediate::Pair(_, i)) =
                    (ins.op, ins.arg)
                {
                    let idx = ix(i)?;
                    data = self.data.get(add(linked.data, idx)?)?.slice(view.bytes)?;
                }
                if let (op::ARRAY_NEW_ELEM | op::ARRAY_INIT_ELEM, Immediate::Pair(_, i)) =
                    (ins.op, ins.arg)
                {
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
            (
                op::REF_TEST_NON_NULL
                | op::REF_TEST_NULLABLE
                | op::REF_CAST_NON_NULL
                | op::REF_CAST_NULLABLE,
                Immediate::Heap(heap),
            ) => {
                let v = self.stack.values.pop()?;
                let ok = self
                    .accept(
                        owner,
                        v,
                        ValType::reference(
                            matches!(ins.op, op::REF_TEST_NULLABLE | op::REF_CAST_NULLABLE),
                            heap,
                        ),
                    )
                    .await?;
                if matches!(ins.op, op::REF_TEST_NON_NULL | op::REF_TEST_NULLABLE) {
                    Value::I32(i32::from(ok))
                } else if ok {
                    v
                } else {
                    return Err(Trap::CastFailure.into());
                }
            }
            (op::ANY_CONVERT_EXTERN | op::EXTERN_CONVERT_ANY, _) => {
                let r = self.stack.values.pop()?.reference()?;
                let r = match r {
                    Reference::Null => Reference::Null,
                    Reference::Extern(key) => Reference::Host(key),
                    Reference::Host(key) => Reference::Extern(key),
                    Reference::InternalExtern(i) => self.wrapped.get(i)?,
                    Reference::I31(_) | Reference::Struct(_) | Reference::Array(_) => {
                        self.wrap(r).await?
                    }
                    Reference::Exn(_) | Reference::Func(_) => return Err(Error::InvalidState),
                };
                Value::Ref(r)
            }
            (op::REF_I31, _) => Value::Ref(Reference::I31(
                self.stack.values.pop()?.i32()?.cast_unsigned() & I31_MASK,
            )),
            (op::I31_GET_S | op::I31_GET_U, _) => {
                let Reference::I31(n) = self.stack.values.pop()?.reference()? else {
                    return Err(Trap::Null.into());
                };
                let v = if ins.op == op::I31_GET_S {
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
                    [0; V128_BYTES]
                };
                numeric(ins.op, lane.into(), mask, || self.stack.values.take())?
            }
        };
        self.stack.values.push(&mut self.task, value).await
    }

    pub fn internal_extern(&self, i: usize) -> Result<Reference, Error> {
        self.check()?;
        self.wrapped.get(i)
    }
    pub async fn wrap_extern(&mut self, r: Reference) -> Result<Reference, Error> {
        self.check()?;
        if self.modules.count() == 0
            || !self
                .accept(0, Value::Ref(r), ValType::reference(false, HeapType::Eq))
                .await?
        {
            return Err(Error::Argument);
        }
        self.wrap(r).await
    }
    async fn wrap(&mut self, r: Reference) -> Result<Reference, Error> {
        self.task.charge(self.wrapped.count()).await?;
        let i = if let Some(i) = self.wrapped.read().iter().position(|w| *w == r) {
            i
        } else {
            let i = self.wrapped.count();
            self.wrapped.push(&mut self.task, r).await?;
            i
        };
        Ok(Reference::InternalExtern(i))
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
                if bits > I31_MASK {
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
            (op::TABLE_GET | op::TABLE_SET, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Table(idx))?;
                let table = self.tables.edit(addr)?.items.write();
                if ins.op == op::TABLE_SET {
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
            (op::MEMORY_SIZE | op::MEMORY_GROW, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Memory(idx))?;
                let mem = self.memories.edit(addr)?;
                let val = if ins.op == op::MEMORY_GROW {
                    let count = address(self.stack.values.pop()?)?;
                    mem.grow(&mut self.task, count).await?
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
            (op::DATA_DROP, Immediate::U32(idx)) => {
                self.data.edit(add(module.data, ix(idx)?)?)?.len = 0
            }
            (op::ELEM_DROP, Immediate::U32(idx)) => {
                self.elements.edit(add(module.elements, ix(idx)?)?)?.len = 0
            }
            (op::TABLE_GROW | op::TABLE_SIZE, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Table(idx))?;
                let table = self.tables.edit(addr)?;
                let value = if ins.op == op::TABLE_GROW {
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
            (op::MEMORY_FILL | op::TABLE_FILL, Immediate::U32(idx)) => {
                let n = address(self.stack.values.pop()?)?;
                let value = self.stack.values.pop()?;
                let dst = address(self.stack.values.pop()?)?;
                let i = idx;
                if ins.op == op::MEMORY_FILL {
                    let addr = self.addr(owner, Item::Memory(i))?;
                    let block = self.memories.edit(addr)?;
                    let bytes = block.bytes.write();
                    let to = range(dst, n, bytes.len(), Trap::MemoryBounds)?;
                    self.task.charge(n).await?;
                    block.modified.include(to.clone());
                    bytes.get_mut(to).ok_or(Error::InvalidState)?.fill(
                        u8::try_from(value.i32()? & i32::from(u8::MAX))
                            .map_err(|_| Error::InvalidState)?,
                    );
                } else {
                    let addr = self.addr(owner, Item::Table(i))?;
                    let items = self.tables.edit(addr)?.items.write();
                    let to = range(dst, n, items.len(), Trap::TableBounds)?;
                    self.task.charge(n).await?;
                    items.get_mut(to).ok_or(Error::InvalidState)?.fill(value);
                }
            }
            (
                op::MEMORY_INIT | op::MEMORY_COPY | op::TABLE_INIT | op::TABLE_COPY,
                Immediate::Pair(a, b),
            ) => {
                let n = address(self.stack.values.pop()?)?;
                let src = address(self.stack.values.pop()?)?;
                let dst = address(self.stack.values.pop()?)?;
                match ins.op {
                    op::MEMORY_INIT => {
                        let addr = self.addr(owner, Item::Memory(b))?;
                        let d = self.data.get(add(module.data, ix(a)?)?)?;
                        self.init_memory(addr, d.slice(module.view.bytes)?, dst, src, n)
                            .await?;
                    }
                    op::TABLE_INIT => {
                        let addr = self.addr(owner, Item::Table(b))?;
                        self.init_table(addr, add(module.elements, ix(a)?)?, dst, src, n)
                            .await?;
                    }
                    op::MEMORY_COPY => {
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
                        self.memories
                            .edit(dst.0)?
                            .modified
                            .include(dst.1..add(dst.1, n)?);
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

    pub fn exception_payload(&self, id: usize) -> Result<(Extern, &[Value]), Error> {
        self.check()?;
        let ex = self.exceptions.get(id)?;
        Ok((Extern::Tag(ex.tag), ex.payload.slice(self.payloads.read())?))
    }
    pub async fn exception(&mut self, export: Extern, args: &[Value]) -> Result<usize, Error> {
        self.check()?;
        let Extern::Tag(tag) = export else {
            return Err(Error::Argument);
        };
        let t = self.tags.get(tag)?;
        let params = self.view(t.owner)?.signature(t.ty)?.0;
        if args.len() != params.len() {
            return Err(Error::Argument);
        }
        self.task.charge(add(args.len(), 1)?).await?;
        for (v, ty) in args.iter().zip(params) {
            if !self.accept(t.owner, *v, *ty).await? {
                return Err(Error::Argument);
            }
        }
        save_exception(
            &mut self.task,
            &mut self.exceptions,
            &mut self.payloads,
            tag,
            args,
        )
        .await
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
            let id = save_exception(
                &mut self.task,
                &mut self.exceptions,
                &mut self.payloads,
                tag,
                args,
            )
            .await?;
            self.stack.values.truncate(top);
            id
        } else {
            let Reference::Exn(id) = self.stack.values.pop()?.reference()? else {
                return Err(Trap::Null.into());
            };
            id
        };
        self.unwind(id).await
    }

    async fn unwind(&mut self, id: usize) -> Result<(), Error> {
        let ex = self.exceptions.get(id)?;
        let floor = self.floor();
        while self.stack.frames.count() > floor {
            let f = self.stack.frame()?;
            let view = self.view(f.owner)?;
            while self.stack.labels.count() > f.labels {
                self.task.charge(1).await?;
                let mut label = self.stack.labels.pop()?;
                let (start, count) = match label.handler {
                    Some(Handler::Table(start, count)) => (start, count),
                    Some(Handler::Legacy(mut pc)) => {
                        loop {
                            self.task.charge(1).await?;
                            let arm = Reader::new(view.bytes, pc).instruction()?;
                            match (arm.op, arm.arg) {
                                (op::DELEGATE, Immediate::U32(depth)) => {
                                    let n = sub(self.stack.labels.count(), ix(depth)?)?;
                                    self.stack.labels.truncate(n);
                                    break;
                                }
                                (op::CATCH, Immediate::U32(tag)) => {
                                    if self.addr(f.owner, Item::Tag(tag))? != ex.tag {
                                        let Some(next) = view.control(pc)?.otherwise else {
                                            break;
                                        };
                                        pc = next;
                                        continue;
                                    }
                                }
                                (op::CATCH_ALL, Immediate::None) => {}
                                _ => return Err(Error::InvalidState),
                            }
                            // The handler executes inside the try's branch
                            // label and retains this exception for rethrow.
                            self.stack.values.truncate(label.base);
                            if arm.op == op::CATCH {
                                self.push_payload(ex).await?;
                            }
                            label.handler = Some(Handler::Caught(id));
                            self.stack.labels.put(label)?;
                            return self.stack.jump(arm.next);
                        }
                        continue;
                    }
                    Some(Handler::Caught(_)) | None => continue,
                };
                let mut reader = Reader::new(view.bytes, start);
                for _ in 0..count {
                    self.task.charge(1).await?;
                    let catch = reader.catch()?;
                    if let Some(i) = catch.tag {
                        if self.addr(f.owner, Item::Tag(i))? != ex.tag {
                            continue;
                        }
                        self.push_payload(ex).await?;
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

    async fn push_payload(&mut self, ex: Exception) -> Result<(), Error> {
        let values = ex.payload.slice(self.payloads.read())?;
        self.task.charge(values.len()).await?;
        self.stack.values.room(&mut self.task, values.len()).await?;
        for v in values {
            self.stack.values.put(*v)?;
        }
        Ok(())
    }
}

enum Position {
    Existing(usize),
    Vacant { parent: usize, right: bool },
}

#[derive(Clone, Copy)]
struct Identity {
    owner: usize,
    canonical: usize,
    parent: usize,
    left: usize,
    right: usize,
    level: usize,
}

impl Identity {
    const fn new(owner: usize, canonical: usize) -> Self {
        Self {
            owner,
            canonical,
            parent: NONE,
            left: NONE,
            right: NONE,
            level: 1,
        }
    }

    const fn child(&self, right: bool) -> usize {
        if right { self.right } else { self.left }
    }

    const fn set_child(&mut self, right: bool, child: usize) {
        if right {
            self.right = child;
        } else {
            self.left = child;
        }
    }
}

struct Groups {
    root: usize,
}

impl Groups {
    fn insert<H>(
        &mut self,
        rows: &mut List<H, Identity>,
        mut parent: usize,
        right: bool,
        node: usize,
    ) -> Result<(), Error>
    where
        H: Host,
    {
        if parent == NONE {
            self.root = node;
            return Ok(());
        }
        rows.edit(parent)?.set_child(right, node);
        rows.edit(node)?.parent = parent;
        while parent != NONE {
            let row = rows.get(parent)?;
            // Skew: a horizontal link must lean right.
            if row.left != NONE && rows.at(row.left)?.level == row.level {
                parent = self.rotate(rows, parent, false)?;
            }
            let row = rows.get(parent)?;
            // Split two consecutive horizontal links. Each level now
            // contains at most two nodes on any search path.
            if row.right != NONE {
                let far = rows.at(row.right)?.right;
                if far != NONE && rows.at(far)?.level == row.level {
                    parent = self.rotate(rows, parent, true)?;
                    rows.edit(parent)?.level = add(row.level, 1)?;
                }
            }
            parent = rows.at(parent)?.parent;
        }
        Ok(())
    }

    fn rotate<H>(
        &mut self,
        rows: &mut List<H, Identity>,
        root: usize,
        right: bool,
    ) -> Result<usize, Error>
    where
        H: Host,
    {
        let parent = rows.at(root)?.parent;
        let promoted = rows.at(root)?.child(right);
        let middle = rows.at(promoted)?.child(!right);
        if parent == NONE {
            self.root = promoted;
        } else {
            let p = rows.edit(parent)?;
            p.set_child(p.right == root, promoted);
        }
        rows.edit(promoted)?.parent = parent;
        rows.edit(promoted)?.set_child(!right, root);
        rows.edit(root)?.parent = promoted;
        rows.edit(root)?.set_child(right, middle);
        if middle != NONE {
            rows.edit(middle)?.parent = root;
        }
        Ok(promoted)
    }
}

#[derive(Clone, Copy)]
struct Registration {
    owner: usize,
    edge: Option<Edge>,
}

#[derive(Clone, Copy)]
struct Edge {
    parent: usize,
    branch: usize,
}

impl Edge {
    // One bit per level plus a final identity check. Zero is the root
    // and cannot be a child. A miss gives the edge for the next row.
    fn find<T>(
        rows: &[T],
        mut bits: usize,
        matches: impl Fn(&T) -> bool,
        children: impl Fn(&T) -> [usize; 2],
    ) -> Result<(usize, Option<Self>), Error> {
        if rows.is_empty() {
            return Ok((0, None));
        }
        let mut current = 0;
        for _ in 0..=usize::BITS {
            let node = rows.get(current).ok_or(Error::InvalidState)?;
            if matches(node) {
                return Ok((current, None));
            }
            let branch = bits & 1;
            bits >>= 1;
            let next = *children(node).get(branch).ok_or(Error::InvalidState)?;
            if next == 0 {
                return Ok((
                    rows.len(),
                    Some(Self {
                        parent: current,
                        branch,
                    }),
                ));
            }
            current = next;
        }
        Err(Error::InvalidState)
    }

    fn attach(self, children: &mut [usize; 2], index: usize) -> Result<(), Error> {
        *children.get_mut(self.branch).ok_or(Error::InvalidState)? = index;
        Ok(())
    }
}

struct ImportName<'a> {
    slot: usize,
    names: (&'a str, &'a str),
    children: [usize; 2],
}

impl<'a> ImportName<'a> {
    // The first instance's address slot identifies the import across all
    // aliases of the image, even if that instance used a non-host binding.
    // Only UTF-8 validation is shared, never the host's authorization.
    async fn get<H>(
        rows: &mut List<H, Self>,
        task: &mut Task<'_, H>,
        source: &Linked<'a>,
        import: &Import,
    ) -> Result<(&'a str, &'a str), Error>
    where
        H: Host,
    {
        let slot = source.slot(import.item)?;
        let (at, edge) = Edge::find(
            rows.read(),
            slot,
            |row| row.slot == slot,
            |row| row.children,
        )?;
        if at == rows.count() {
            task.charge(add(import.module.len, import.name.len)?)
                .await?;
            let names = (
                source.view.name(import.module)?,
                source.view.name(import.name)?,
            );
            rows.push_restore_scratch(
                task,
                Self {
                    slot,
                    names,
                    children: [0; 2],
                },
            )
            .await?;
            if let Some(edge) = edge {
                edge.attach(&mut rows.edit(edge.parent)?.children, at)?;
            }
        }
        Ok(rows.at(at)?.names)
    }
}

#[derive(Clone, Copy)]
struct Linked<'a> {
    view: View<'a>,
    source: usize,
    catalog_id: Option<usize>,
    children: [usize; 2],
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
        source: usize,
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
            source,
            children: [0; 2],
            catalog_id: None,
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
enum Pending {
    Call(usize),
    Notify(u32),
}

#[derive(Clone, Copy)]
struct Suspended {
    operation: Pending,
    instance: Option<Instance>,
    start: usize,
    values: usize,
    frames: usize,
    labels: usize,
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
/// Synchronization is relative to the external mirror.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum SyncDirection {
    Publish,
    Refresh,
}

#[derive(Clone, Copy)]
struct Mirror {
    id: MirrorId,
    len: usize,
    epoch: usize,
}

struct Memory<H: Host> {
    mirror: Option<Mirror>,
    modified: Modified,
    epoch: usize,
    bounds: Bounds,
    bytes: List<H, u8>,
}
impl<H: Host> Memory<H> {
    async fn grow(&mut self, task: &mut Task<'_, H>, delta: usize) -> Result<Value, Error> {
        let next = add(self.epoch, 1)?;
        let old = grow(task, &mut self.bytes, self.bounds, delta, PAGE, 0).await?;
        if !matches!(old, Value::I32(-1) | Value::I64(-1)) {
            self.epoch = next;
        }
        Ok(old)
    }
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

struct ParseCredit<'s, 'h, H> {
    task: &'s mut Task<'h, H>,
    failure: Option<Error>,
}

impl<H: Host> module::Funding for ParseCredit<'_, '_, H> {
    async fn fund(&mut self, work: usize, peak: usize) -> Result<(), ParseError> {
        self.task.charge_scratch(work, peak).await.map_err(|error| {
            // Stop the parser, but preserve the original host error.
            self.failure = Some(error);
            ParseError::Cancelled
        })
    }
}

async fn save_exception<H>(
    task: &mut Task<'_, H>,
    exceptions: &mut List<H, Exception>,
    payloads: &mut List<H, Value>,
    tag: usize,
    args: &[Value],
) -> Result<usize, Error>
where
    H: Host,
{
    let id = exceptions.count();
    let start = payloads.count();
    let len = args.len();
    payloads.room(task, len).await?;
    exceptions.room(task, 1).await?;
    for arg in args {
        payloads.put(*arg)?;
    }
    exceptions.put(Exception {
        tag,
        payload: Span { start, len },
    })?;
    Ok(id)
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
        && actual.shared == required.shared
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
        MAX_MEMORY32_PAGES
    } else {
        u64::from(u32::MAX)
    };
    if next > size_limit(task.host, unit) || next > extent(bounds.max.unwrap_or(max).min(max))? {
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
        let end = range(start.max(offset), len, bytes.len(), bounds)?.end;
        let window = bytes.get_mut(start.min(offset)..end).ok_or(bounds)?;
        task.charge(len).await?;
        copy_within(window, len, offset > start)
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

/// One range starts at zero and the other ends at the window boundary.
/// Keep the bounds proof and the copy together outside the async state machine.
#[inline(never)]
fn copy_within<T>(window: &mut [T], len: usize, right: bool) -> Result<(), Error>
where
    T: Copy,
{
    let gap = window.len().checked_sub(len).ok_or(Error::InvalidState)?;
    if right {
        window.copy_within(..len, gap);
    } else {
        window.copy_within(gap.., 0);
    }
    Ok(())
}

const fn segment_length(len: usize, expected: usize) -> Result<usize, SnapshotError> {
    if len != 0 && len != expected {
        return Err(SnapshotError::Identity);
    }
    Ok(len)
}
fn size_limit(host: &impl Host, unit: usize) -> usize {
    host.limits().map_or(usize::MAX, |l| {
        if unit == PAGE {
            l.memory_pages
        } else {
            l.table_elements
        }
    })
}
fn check_length(
    host: &impl Host,
    bounds: Bounds,
    len: usize,
    unit: usize,
) -> Result<(), SnapshotError> {
    let n = len.checked_div(unit).ok_or(SnapshotError::Identity)?;
    let max = if bounds.wide {
        u64::MAX
    } else if unit == PAGE {
        MAX_MEMORY32_PAGES
    } else {
        u64::from(u32::MAX)
    };
    if mul(n, unit)? != len
        || n < extent(bounds.min)?
        || n > extent(bounds.max.unwrap_or(max).min(max))?
    {
        return Err(SnapshotError::Identity);
    }
    if n > size_limit(host, unit) {
        return Err(Error::Limit(Resource::MemoryBytes).into());
    }
    Ok(())
}
