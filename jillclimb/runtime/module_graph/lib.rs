//! Prepare a fresh module graph before committing any guest-visible bindings.

#![no_std]

use core::marker::PhantomData;
use core::pin::pin;

use jillclimb_bytecode::{TopLevel, TopLevelGoal};
use jillclimb_environment::{EnvironmentAccess, Environments, ModuleScopes};
use jillclimb_heap::{Heap, HeapHost, ModuleHeap, ObjectKind};
use jillclimb_heap_storage::Storage;
use jillclimb_modules::Instance;
use jillclimb_policy::{Account, Budget, Capability, Fault, Host, Reservation, Resource, live};
use jillclimb_programs::{CodeId, Load, ProgramHost, Programs, Registry};
use jillclimb_requests::{CachedRoot, Traversal};
use jillclimb_table::{Retained, Table};
use jillclimb_value::{ModuleIdentity, ModuleName, ObjectId};

pub use jillclimb_requests::{
    DynamicRequest, ModuleLoader, ModuleRequest, ModuleResolution, ReferrerId, module_specifier,
};
pub use jillclimb_table::{LinkContext, LinkError, LinkFailure, LinkReason, ModuleKey, ModuleSlot};

/// Edges retained when a module was linked in this realm.
pub trait DependencyEdges<H: ProgramHost> {
    fn programs(&self) -> &Programs<H>;

    fn has_dependencies(
        &self,
        host: &H,
        budget: &mut Budget,
        root: &Load,
    ) -> Result<bool, Fault<H::Error>>;

    fn edge(
        &self,
        host: &H,
        budget: &mut Budget,
        code: CodeId,
        row: u32,
    ) -> Result<Option<CodeId>, Fault<H::Error>>;
}

/// A dynamic grant is inseparable from its loader and the registry whose
/// keys that loader resolves. A bare key is sufficient only at host entry.
pub enum Graph<'a, B, L> {
    Entry(ModuleKey, &'a [TopLevel<B>], &'a L),
    Import(FreshRoot<'a, B, L>),
}

/// Only a cache miss can authorize a new link. Once lookup releases
/// the retained programs, linking must rejoin that registry and heap.
pub struct FreshRoot<'a, B, L> {
    origin: ImportOrigin,
    key: ModuleKey,
    identity: Option<ModuleIdentity>,
    target: &'a TopLevel<B>,
    sources: &'a [TopLevel<B>],
    loader: &'a L,
}

/// Read the loader inputs and retain their cache keys in one operation.
pub struct ImportSite<'a, H: ProgramHost> {
    origin: ImportOrigin,
    request: DynamicRequest<'a>,
    programs: &'a Programs<H>,
    referrer: CodeId,
    name: ModuleName,
}

impl<'a, H: ProgramHost> ImportSite<'a, H> {
    pub fn new(
        programs: &'a Programs<H>,
        heap: &'a Heap<H>,
        budget: &Budget,
        referrer: CodeId,
        name: ModuleName,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let registry = programs.registry(budget)?;
        programs.check_module_heap(heap)?;
        let origin = ImportOrigin {
            registry,
            heap: heap.program_heap(budget, registry)?,
        };
        let mut request = DynamicRequest::retained(
            programs.referrer(budget, referrer)?,
            heap.string(name.specifier)?,
        );
        if let Some(id) = name.module_type {
            request = request.with_type(heap.string(id)?);
        }
        Ok(Self {
            origin,
            request,
            programs,
            referrer,
            name,
        })
    }

    pub const fn request(&self) -> &DynamicRequest<'a> {
        &self.request
    }

    pub const fn into_request(self) -> DynamicRequest<'a> {
        self.request
    }
}

/// Keep the resolving host and payer through the cache decision. A peer
/// host must not mask cancellation or refill a dependency walk.
pub struct GrantedRoot<'a, 'm, H, B, L> {
    host: &'m H,
    budget: &'m mut Budget,
    fresh: FreshRoot<'a, B, L>,
    referrer: CodeId,
    name: ModuleName,
}

impl<'a, 'm, H, B, L> GrantedRoot<'a, 'm, H, B, L>
where
    H: ProgramHost<Error = L::Error>,
    B: AsRef<[u8]> + Sync,
    L: ModuleLoader,
{
    pub async fn resolve(
        host: &'m H,
        budget: &'m mut Budget,
        sources: &'a [TopLevel<B>],
        loader: &'a L,
        site: ImportSite<'_, H>,
    ) -> Result<Self, LinkError<H::Error>> {
        let ImportSite {
            origin,
            request,
            programs,
            referrer,
            name,
        } = site;
        programs.registry(budget)?;
        let resolution = pin!(budget.host_call(host, || loader.resolve_dynamic(request))).await?;
        let key = match resolution {
            ModuleResolution::Denied => {
                return Err(Fault::MissingCapability(Capability::ModuleLoader).into());
            }
            ModuleResolution::Rejected(kind) => {
                return Err(LinkError::Guest(LinkFailure::Loader(kind)));
            }
            ModuleResolution::Module(key) => key,
        };
        let target = root_module(sources, key)?;
        Ok(Self {
            host,
            budget,
            referrer,
            name,
            fresh: FreshRoot {
                origin,
                key,
                identity: loader.identity(key),
                target,
                sources,
                loader,
            },
        })
    }

    pub const fn identity(&self) -> Option<ModuleIdentity> {
        self.fresh.identity
    }

    /// Use the matched program for both the leaf decision and dependency
    /// checks. Only their successful result can authorize cached dispatch.
    pub async fn lookup(
        self,
        edges: &impl DependencyEdges<H>,
    ) -> Result<Lookup<'a, B, L>, LinkError<H::Error>> {
        let Self {
            host,
            budget,
            fresh,
            referrer,
            name,
        } = self;
        budget.check(host)?;
        let programs = edges.programs();
        let origin = fresh.origin;
        if programs.registry(budget)? != origin.registry {
            return Err(Fault::InvalidState.into());
        }
        let target = fresh.target;
        let load = if let Some(identity) = fresh.identity {
            let found = programs.matching_module(host, budget, identity, target)?;
            let Some(load) = found.and_then(jillclimb_programs::Shared::outcome) else {
                return Ok(Lookup::Fresh(fresh));
            };
            load
        } else {
            let Some(load) = programs.loaded(host, budget, referrer, name)? else {
                return Ok(Lookup::Fresh(fresh));
            };
            target.admit(host, budget)?;
            let current = target.borrowed().ok_or(Fault::Capacity)?;
            if !programs
                .borrowed(load.code())?
                .identical(host, budget, &current)?
            {
                return Err(Fault::InvalidState.into());
            }
            load
        };

        let payer = budget.account().ok_or(Fault::Overflow)?;
        // An absent graph cannot prove that a matched program has no imports.
        let requests = target.has_module_requests();
        if edges.has_dependencies(host, budget, &load)? != requests {
            return Err(Fault::InvalidState.into());
        }
        if requests {
            let checked = pin!(check_dependencies(
                host, budget, fresh, &load, programs, edges
            ))
            .await;
            budget.check(host)?;
            checked?;
        }
        payer.check(budget)?;
        Ok(Lookup::Cached(CheckedLoad {
            origin,
            load,
            payer,
            operation: PhantomData,
        }))
    }
}

pub enum Lookup<'a, B, L> {
    Fresh(FreshRoot<'a, B, L>),
    Cached(CheckedLoad<'a>),
}

/// One cache hit on the borrowed registry and loader.
pub struct CheckedLoad<'a> {
    origin: ImportOrigin,
    load: Load,
    payer: Account,
    operation: PhantomData<&'a ()>,
}

impl CheckedLoad<'_> {
    /// Loader and source lifetimes do not identify the paying task or
    /// the program attached to a raw heap index.
    pub fn into_load<H>(self, budget: &Budget, heap: &Heap<H>) -> Result<Load, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.payer.check(budget)?;
        self.origin.check(budget, heap)?;
        match self.load.result() {
            Ok(id) => {
                let program = self.load.code().0;
                if heap.kind(id)? != (ObjectKind::ModuleNamespace { program }) {
                    return Err(Fault::InvalidState);
                }
            }
            Err(reason) => heap.check_value(reason)?,
        }
        Ok(self.load)
    }
}

impl<B: AsRef<[u8]> + Sync, L: ModuleLoader> Graph<'_, B, L> {
    /// Resolve every reference before entering the heap or marking guest
    /// changes. Keep the resolved graph and its reservation together.
    pub async fn link<'s, 'h, H>(
        self,
        host: &H,
        budget: &mut Budget,
        env: &mut Environments<H>,
        programs: &mut Programs<H>,
        storage: &'s mut Scratch<L::ModuleBuffer>,
        enter: impl AsyncFnOnce(&mut Budget) -> Result<&'h mut Heap<H>, Fault<H::Error>>,
    ) -> Result<Evaluation<'s>, LinkError<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost + 'h,
        L: ModuleLoader<Error = H::Error>,
    {
        if storage.live.is_some() {
            return Err(Fault::InvalidState.into());
        }
        let (root, sources, loader, entry) = match self {
            Graph::Entry(key, sources, loader) => (
                Root::Entry(key),
                sources,
                loader,
                root_module(sources, key)?,
            ),
            Graph::Import(grant) => {
                if programs.registry(budget)? != grant.origin.registry {
                    return Err(Fault::InvalidState.into());
                }
                (
                    Root::Import(grant.key, grant.identity, grant.origin),
                    grant.sources,
                    grant.loader,
                    grant.target,
                )
            }
        };
        entry.admit(host, budget)?;
        drop(budget.reserve(host, live::Modules, 1)?);
        let (slots, mut memory) = pin!(scratch(host, budget, sources, loader)).await?;
        let payer = memory.account().ok_or(Fault::Overflow)?;
        storage.slots = slots;
        let (slots, order) = pin!(Retained::link(
            host,
            memory,
            sources,
            storage.slots.write()?,
            async move |table, memory| {
                let plan = pin!(Plan::prepare(table, memory, root, loader)).await?;
                Ok(pin!(plan.instantiate(enter, env, programs)).await?)
            }
        ))
        .await?;
        let live = storage.live.insert(LinkedStorage {
            bytes: core::mem::size_of_val(slots.read()),
            payer,
        });
        Ok(Evaluation { slots, order, live })
    }
}

struct Plan<'t, 'm, H, B> {
    table: Table<'t, H, B>,
    memory: Reservation<'m>,
    root: Root,
    first: ModuleKey,
}

impl<'t, 'm, H, B> Plan<'t, 'm, H, B>
where
    H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost,
    B: AsRef<[u8]> + Sync,
{
    async fn prepare<L>(
        mut table: Table<'t, H, B>,
        mut memory: Reservation<'m>,
        root: Root,
        loader: &L,
    ) -> Result<Self, LinkError<H::Error>>
    where
        L: ModuleLoader<Error = H::Error>,
    {
        let host = table.host();
        let mut traversal = Traversal::new(root.key(), &mut table, &mut memory, loader)?;
        while pin!(traversal.resolve_next()).await?.is_some() {}
        let first = traversal.first()?;
        pin!(jillclimb_table::validate(&mut table, &mut memory, first)).await?;
        let mut next = Some(first);
        while let Some(key) = next {
            memory.charge_fuel(host, 1).await?;
            next = table.node(key)?.next;
            // The root must keep the identity checked before linking, even
            // if dependency resolution suspended or invoked the host.
            let identity = match root {
                Root::Import(entry, identity, _) if entry == key => identity,
                Root::Entry(_) | Root::Import(..) => loader.identity(key),
            };
            if let Some(identity) = identity {
                table.identify(&mut memory, key, identity)?;
            }
        }
        memory.check(host)?;
        Ok(Self {
            table,
            memory,
            root,
            first,
        })
    }

    /// Create every local binding before attaching imports. All indirect
    /// bindings point to direct cells, so loading an alias never recurses.
    async fn instantiate<'h>(
        self,
        enter: impl AsyncFnOnce(&mut Budget) -> Result<&'h mut Heap<H>, Fault<H::Error>>,
        env: &mut Environments<H>,
        programs: &mut Programs<H>,
    ) -> Result<Order, Fault<H::Error>>
    where
        H: 'h,
    {
        let mut memory = self.memory;
        let mut table = self.table;
        let host = table.host();
        let heap = pin!(enter(&mut memory)).await?;
        if let Root::Import(_, _, origin) = self.root {
            origin.check(&memory, heap)?;
        }
        // Even an unshared dynamic import can return a cached namespace.
        // Preserve the original edges for comparison on subsequent loads.
        let mut persistent =
            matches!(self.root, Root::Import(..)) && table.node(self.root.key())?.has_grants();
        let mut revisit = false;
        let mut next = Some(self.first);
        while let Some(key) = next {
            memory.charge_fuel(host, 1).await?;
            persistent |= table.node(key)?.identity().is_some();
            revisit |= pin!(table.instantiate(&mut memory, heap, env, programs, key)).await?;
            let node = table.node(key)?;
            let module = node.instance().ok_or(Fault::InvalidState)?;
            persistent |= module.has_tla() && key != self.root.key();
            next = node.next;
        }
        let imported = match self.root {
            Root::Entry(_) => None,
            Root::Import(key, ..) => Some(key),
        };
        let namespace = pin!(jillclimb_link::attach(
            &mut table,
            &mut memory,
            heap,
            env,
            self.first,
            imported
        ))
        .await?;
        let mut next = Some(self.first);
        while let Some(key) = next {
            memory.charge_fuel(host, 1).await?;
            let node = table.node(key)?;
            let code = node.instance().ok_or(Fault::InvalidState)?.code();
            if !node.reused()
                && let Some(identity) = node.identity()
            {
                let namespace = node.namespace().ok_or(Fault::InvalidState)?;
                programs.share(host, &mut memory, code, identity, namespace)?;
            }
            next = node.next;
            if revisit {
                table.reset_evaluation(&mut memory, key)?;
            }
        }
        let first = if revisit {
            pin!(jillclimb_requests::revisit(
                &mut table,
                &mut memory,
                self.root.key()
            ))
            .await?
        } else {
            self.first
        };
        let entry = table
            .node(self.root.key())?
            .instance()
            .ok_or(Fault::InvalidState)?;
        // Borrowed programs have no further use. Only the postorder and
        // the realm's own code copies remain live during evaluation.
        let bytes = table.bytes();
        let inputs = memory
            .storage_bytes()
            .checked_sub(bytes)
            .ok_or(Fault::InvalidState)?;
        memory.shrink(inputs)?;
        memory.check(host)?;
        let stores = ModuleStores::link(&memory, programs, heap, env)?;
        memory.keep();
        Ok(Order {
            stores,
            next: Some(first),
            linked: persistent.then_some(self.first),
            entry,
            namespace,
        })
    }
}

/// Only a dynamic load requires a namespace for the entry itself.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Root {
    Entry(ModuleKey),
    Import(ModuleKey, Option<ModuleIdentity>, ImportOrigin),
}

impl Root {
    const fn key(self) -> ModuleKey {
        match self {
            Self::Entry(key) | Self::Import(key, ..) => key,
        }
    }
}

/// Loader inputs include heap-local string IDs. A registry may serve
/// sibling heaps with different strings at exactly the same indices.
#[derive(Clone, Copy, Eq, PartialEq)]
struct ImportOrigin {
    registry: Registry,
    heap: ModuleHeap,
}

impl ImportOrigin {
    fn check<H>(self, budget: &Budget, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        heap.check_programs(self.registry)?;
        heap.check_module_heap(self.heap)
    }
}

/// The caller holds the realm lease until evaluation ends and the temporary
/// graph is released. Abandoned evaluations retire their entire realm.
pub struct Evaluation<'s> {
    slots: Retained<'s>,
    order: Order,
    live: &'s LinkedStorage,
}

/// Resolved edges can only name promises in the stores that were linked
/// together. Two independent graphs may share a budget and all their indices.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ModuleStores {
    programs: Registry,
    heap: ModuleHeap,
    scopes: ModuleScopes,
}

impl ModuleStores {
    pub fn link<H>(
        budget: &Budget,
        programs: &Programs<H>,
        heap: &mut Heap<H>,
        env: &mut Environments<H>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: ProgramHost + HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        programs.check_module_heap(heap)?;
        let programs = programs.registry(budget)?;
        heap.check_programs(programs)?;
        let scopes = env.module_scopes(budget)?;
        let owner = heap.scope_owner(budget)?;
        env.link_module_heap(budget, owner)?;
        let heap = owner.heap();
        Ok(Self {
            programs,
            heap,
            scopes,
        })
    }

    pub const fn registry(&self) -> Registry {
        self.programs
    }

    pub const fn heap(&self) -> ModuleHeap {
        self.heap
    }

    pub fn check<H>(
        &self,
        budget: &Budget,
        heap: &Heap<H>,
        env: &Environments<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        heap.check_payer(budget)?;
        heap.check_module_heap(self.heap)?;
        if self.scopes != env.module_scopes(budget)? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

struct Order {
    stores: ModuleStores,
    next: Option<ModuleKey>,
    linked: Option<ModuleKey>,
    entry: Instance,
    namespace: Option<ObjectId>,
}

impl Evaluation<'_> {
    /// Dynamic loads must expose the same namespace as any cyclic import.
    pub const fn namespace(&self) -> Option<ObjectId> {
        self.order.namespace
    }

    pub fn stores<E>(&self, budget: &Budget) -> Result<ModuleStores, Fault<E>> {
        self.live.payer.check(budget)?;
        Ok(self.order.stores)
    }

    /// Start of the graph whose edges and evaluation state must survive this load.
    pub const fn linked(&self) -> Option<ModuleKey> {
        self.order.linked
    }

    pub fn node<E>(&self, key: ModuleKey) -> Result<Node, Fault<E>> {
        let slots = self.slots.read();
        let node = jillclimb_table::retained(slots, key).ok_or(Fault::InvalidState)?;
        Ok(Node {
            parent: node.parent,
            linked_next: node.linked_next,
            code: node.instance().ok_or(Fault::InvalidState)?.code(),
            reused: node.reused(),
        })
    }

    pub fn cycle<E>(&self, key: ModuleKey) -> Result<CodeId, Fault<E>> {
        let slots = self.slots.read();
        let node = jillclimb_table::retained(slots, key).ok_or(Fault::InvalidState)?;
        let cycle = node.cycle.ok_or(Fault::InvalidState)?;
        let root = jillclimb_table::retained(slots, cycle).ok_or(Fault::InvalidState)?;
        Ok(root.instance().ok_or(Fault::InvalidState)?.code())
    }

    pub fn dependency<E>(&self, key: ModuleKey, index: u32) -> Result<CodeId, Fault<E>> {
        let slots = self.slots.read();
        let target = jillclimb_table::dependency(slots, key, index).ok_or(Fault::InvalidState)?;
        let module = jillclimb_table::retained(slots, target).ok_or(Fault::InvalidState)?;
        Ok(module.instance().ok_or(Fault::InvalidState)?.code())
    }

    pub const fn entry(&self) -> Instance {
        self.order.entry
    }

    pub fn next_module<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<Option<(ModuleKey, Instance)>, Fault<H::Error>>
    where
        H: Host,
    {
        self.live.payer.check(budget)?;
        let Some(key) = self.order.next else {
            return Ok(None);
        };
        let index = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        let node = self.slots.read().get(index).ok_or(Fault::Capacity)?;
        let (module, next) = jillclimb_table::instance(node).ok_or(Fault::InvalidState)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.order.next = next;
        Ok(Some((key, module)))
    }
}

/// The realm owns the temporary allocation while evaluation borrows its
/// linked rows. Only a successful link transfers the reservation here.
pub struct Scratch<S> {
    slots: Storage<S>,
    live: Option<LinkedStorage>,
}

struct LinkedStorage {
    bytes: usize,
    payer: Account,
}

impl<S> Scratch<S> {
    pub const fn empty() -> Self {
        Self {
            slots: Storage::empty(),
            live: None,
        }
    }

    /// Retire the host allocation before refunding its live charge.
    pub fn finish<E>(&mut self, budget: &mut Budget) -> Result<(), Fault<E>> {
        let Some(live) = &self.live else {
            *self = Self::empty();
            return Ok(());
        };
        live.payer.check(budget)?;
        let refund = budget.memory_refund(live.bytes).map_err(Fault::widen)?;
        *self = Self::empty();
        refund.commit();
        Ok(())
    }
}

/// Program identities in evaluation order, independent of registry keys.
pub struct Node {
    pub parent: Option<ModuleKey>,
    pub linked_next: Option<ModuleKey>,
    pub code: CodeId,
    pub reused: bool,
}

async fn scratch<'m, H, B, L>(
    host: &H,
    budget: &'m mut Budget,
    sources: &[TopLevel<B>],
    loader: &L,
) -> Result<(Storage<L::ModuleBuffer>, Reservation<'m>), Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]> + Sync,
    L: ModuleLoader<Error = H::Error>,
{
    let capacity = Table::capacity(host, budget, sources)?;
    budget.charge_fuel(host, capacity).await?;
    let (buffer, memory) =
        pin!(budget.storage(host, capacity, || loader.module_buffer(capacity))).await?;
    Ok((Storage::accepted(buffer, capacity), memory))
}

/// Walk fresh grants against the retained request rows without linking,
/// acquiring more module slots, or running any guest code.
async fn check_dependencies<H, B, L>(
    host: &H,
    budget: &mut Budget,
    grant: FreshRoot<'_, B, L>,
    root: &Load,
    programs: &Programs<H>,
    edges: &impl DependencyEdges<H>,
) -> Result<(), LinkError<H::Error>>
where
    H: ProgramHost,
    B: AsRef<[u8]> + Sync,
    L: ModuleLoader<Error = H::Error>,
{
    let FreshRoot {
        key,
        sources,
        loader,
        ..
    } = grant;
    let code = root.code();
    let (mut slots, mut memory) = pin!(scratch(host, budget, sources, loader)).await?;
    let root = CachedRoot {
        key,
        code,
        sources,
        loader,
    };
    pin!(root.check(
        host,
        &mut memory,
        slots.write()?,
        programs,
        |budget, code, index| edges.edge(host, budget, code, index)
    ))
    .await
}

fn root_module<B, E>(sources: &[TopLevel<B>], key: ModuleKey) -> Result<&TopLevel<B>, Fault<E>>
where
    B: AsRef<[u8]>,
{
    let index = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
    let target = sources.get(index).ok_or(Fault::InvalidState)?;
    if target.options().goal != TopLevelGoal::Module {
        return Err(Fault::InvalidState);
    }
    Ok(target)
}
