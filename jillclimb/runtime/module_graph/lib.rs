//! Prepare a fresh module graph before committing any guest-visible bindings.

#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{Goal, Program};
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_heap_storage::Storage;
use jillclimb_modules::Instance;
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_requests::Traversal;
use jillclimb_table::Table;
use jillclimb_value::ObjectId;

pub use jillclimb_requests::{
    DynamicRequest, ModuleLoader, ModuleRequest, ModuleResolution, ReferrerId, Root,
    identify_referrer, module_specifier,
};
pub use jillclimb_table::{LinkError, ModuleKey, ModuleSlot};

/// References are fully resolved before any guest environments are created.
pub struct Plan<'a, B, S> {
    sources: &'a [Program<B>],
    slots: Storage<S>,
    root: Root,
    first: ModuleKey,
    search: jillclimb_resolver::Search,
}

impl<'a, B, S> Plan<'a, B, S>
where
    B: AsRef<[u8]> + Sync,
    S: AsRef<[ModuleSlot]> + AsMut<[ModuleSlot]> + Send,
{
    pub async fn prepare<'m, H, L>(
        host: &H,
        budget: &'m mut Budget,
        root: Root,
        sources: &'a [Program<B>],
        loader: &L,
    ) -> Result<(Self, Reservation<'m>), LinkError<H::Error>>
    where
        H: Host,
        L: ModuleLoader<Error = H::Error, ModuleBuffer = S>,
    {
        let index = usize::try_from(root.key().0).map_err(|_| Fault::Overflow)?;
        let entry = sources.get(index).ok_or(Fault::InvalidState)?;
        if entry.options().goal != Goal::Module {
            return Err(Fault::InvalidState.into());
        }
        entry.admit(host, budget)?;
        drop(budget.reserve(host, Resource::Modules, 1)?);
        let (mut slots, mut memory) = pin!(scratch(host, budget, sources, loader)).await?;
        let mut table = Table {
            host,
            sources,
            slots: slots.write()?,
        };
        let mut traversal = Traversal::new(root.key());
        while pin!(traversal.resolve_next(&mut table, &mut memory, loader))
            .await?
            .is_some()
        {}
        let first = traversal.first()?;
        let search = pin!(jillclimb_resolver::validate(&mut table, &mut memory, first)).await?;
        let mut next = Some(first);
        while let Some(key) = next {
            memory.charge_fuel(host, 1).await?;
            let node = table.node_mut(key)?;
            node.identity = loader.identity(key);
            next = node.next;
        }
        memory.check(host)?;
        Ok((
            Self {
                sources,
                slots,
                root,
                first,
                search,
            },
            memory,
        ))
    }

    /// Create every local binding before attaching imports. All indirect
    /// bindings point to direct cells, so loading an alias never recurses.
    pub async fn instantiate<H>(
        mut self,
        host: &H,
        mut memory: Reservation<'_>,
        heap: &mut Heap<H>,
        env: &mut Environments<H>,
        programs: &mut Programs<H>,
    ) -> Result<Evaluation<S>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost,
    {
        let mut table = Table {
            host,
            sources: self.sources,
            slots: self.slots.write()?,
        };
        // Even an unshared dynamic import can return a cached namespace.
        // Preserve the original edges for comparison on subsequent loads.
        let mut persistent =
            matches!(self.root, Root::Import(_)) && table.node(self.root.key())?.request.is_some();
        let mut revisit = false;
        let mut next = Some(self.first);
        while let Some(key) = next {
            memory.charge_fuel(host, 1).await?;
            persistent |= table.node(key)?.identity.is_some();
            if let Some(identity) = table.node(key)?.identity
                && let Some((code, shared)) =
                    programs.matching_module(host, &mut memory, identity, table.program(key)?)?
            {
                let module = Instance::existing(host, &mut memory, env, programs, code)?;
                let node = table.node_mut(key)?;
                node.reused = true;
                node.instance = Some(module);
                node.namespace = Some(shared.namespace);
                revisit |= shared.outcome(code).is_some();
                next = node.next;
                continue;
            }
            let code = pin!(programs.retain(host, &mut memory, table.program(key)?)).await?;
            let module = pin!(Instance::instantiate(
                host,
                &mut memory,
                heap,
                env,
                programs,
                code
            ))
            .await?;
            persistent |= module.has_tla() && key != self.root.key();
            let node = table.node_mut(key)?;
            node.instance = Some(module);
            next = node.next;
        }
        let imported = match self.root {
            Root::Entry(_) => None,
            Root::Import(key) => Some(key),
        };
        let namespace = pin!(jillclimb_link::attach(
            &mut table,
            &mut memory,
            heap,
            env,
            self.first,
            self.search,
            imported
        ))
        .await?;
        let mut next = Some(self.first);
        while let Some(key) = next {
            memory.charge_fuel(host, 1).await?;
            let node = table.node_mut(key)?;
            let code = node.instance.ok_or(Fault::InvalidState)?.code();
            if !node.reused
                && let Some(identity) = node.identity
            {
                let namespace = node.namespace.ok_or(Fault::InvalidState)?;
                programs.share(host, &mut memory, code, identity, namespace)?;
            }
            next = node.next;
            node.linked_next = next;
            if revisit {
                node.active = false;
                node.cycle = None;
                node.parent = None;
                node.next = None;
                node.cursor = if programs
                    .shared(code)?
                    .and_then(|m| m.outcome(code))
                    .is_some()
                {
                    node.entries
                } else {
                    0
                };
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
            .instance
            .ok_or(Fault::InvalidState)?;
        // Borrowed programs have no further use. Only the postorder and
        // the realm's own code copies remain live during evaluation.
        let bytes = core::mem::size_of_val(table.slots);
        let inputs = memory
            .storage_bytes()
            .ok_or(Fault::InvalidState)?
            .checked_sub(bytes)
            .ok_or(Fault::InvalidState)?;
        memory.shrink(inputs)?;
        memory.check(host)?;
        memory.keep();
        Ok(Evaluation {
            slots: self.slots,
            next: Some(first),
            linked: persistent.then_some(self.first),
            entry,
            namespace,
            bytes,
        })
    }
}

/// The caller holds the realm lease until evaluation ends and the temporary
/// graph is released. Abandoned evaluations retire their entire realm.
pub struct Evaluation<S> {
    slots: Storage<S>,
    next: Option<ModuleKey>,
    linked: Option<ModuleKey>,
    entry: Instance,
    namespace: Option<ObjectId>,
    bytes: usize,
}

impl<S> Evaluation<S>
where
    S: AsRef<[ModuleSlot]>,
{
    /// Dynamic loads must expose the same namespace as any cyclic import.
    pub const fn namespace(&self) -> Option<ObjectId> {
        self.namespace
    }

    /// Start of the graph whose edges and evaluation state must survive this load.
    pub const fn linked(&self) -> Option<ModuleKey> {
        self.linked
    }

    pub fn node<E>(&self, key: ModuleKey) -> Result<Node, Fault<E>> {
        let slots = self.slots.read()?;
        let node = jillclimb_table::retained(slots, key).ok_or(Fault::InvalidState)?;
        Ok(Node {
            parent: node.parent,
            linked_next: node.linked_next,
            code: node.instance.ok_or(Fault::InvalidState)?.code(),
            reused: node.reused,
        })
    }

    pub fn cycle<E>(&self, key: ModuleKey) -> Result<CodeId, Fault<E>> {
        let slots = self.slots.read()?;
        let node = jillclimb_table::retained(slots, key).ok_or(Fault::InvalidState)?;
        let cycle = node.cycle.ok_or(Fault::InvalidState)?;
        let root = jillclimb_table::retained(slots, cycle).ok_or(Fault::InvalidState)?;
        Ok(root.instance.ok_or(Fault::InvalidState)?.code())
    }

    pub fn dependency<E>(&self, key: ModuleKey, index: u32) -> Result<CodeId, Fault<E>> {
        let slots = self.slots.read()?;
        let target = jillclimb_table::dependency(slots, key, index).ok_or(Fault::InvalidState)?;
        let module = jillclimb_table::retained(slots, target).ok_or(Fault::InvalidState)?;
        Ok(module.instance.ok_or(Fault::InvalidState)?.code())
    }

    pub const fn entry(&self) -> Instance {
        self.entry
    }

    pub fn next_module<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<Option<(ModuleKey, Instance)>, Fault<H::Error>>
    where
        H: Host,
    {
        let Some(key) = self.next else {
            return Ok(None);
        };
        let index = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        let node = self.slots.read()?.get(index).ok_or(Fault::Capacity)?;
        let (module, next) = jillclimb_table::instance(node).ok_or(Fault::InvalidState)?;
        budget.charge(host, Resource::Fuel, 1)?;
        self.next = next;
        Ok(Some((key, module)))
    }

    pub fn finish<E>(self, budget: &mut Budget) -> Result<(), Fault<E>> {
        let bytes = self.bytes;
        drop(self);
        budget.release(Resource::MemoryBytes, bytes)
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
    sources: &[Program<B>],
    loader: &L,
) -> Result<(Storage<L::ModuleBuffer>, Reservation<'m>), Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]> + Sync,
    L: ModuleLoader<Error = H::Error>,
{
    let capacity = Table::capacity(host, budget, sources)?;
    budget.charge_fuel(host, capacity).await?;
    let (buffer, mut memory) =
        pin!(budget.storage(host, capacity, || loader.module_buffer(capacity))).await?;
    let mut slots = Storage::accepted(buffer, capacity);
    let mut table = Table {
        host,
        sources,
        slots: slots.write()?,
    };
    table.initialize(&mut memory)?;
    Ok((slots, memory))
}

/// Walk fresh grants against the retained request rows without linking,
/// acquiring more module slots, or running any guest code.
pub async fn check_dependencies<H, B, L>(
    host: &H,
    budget: &mut Budget,
    sources: &[Program<B>],
    loader: &L,
    root: (ModuleKey, CodeId),
    programs: &Programs<H>,
    mut edge: impl FnMut(&mut Budget, CodeId, u32) -> Result<CodeId, Fault<H::Error>> + Send,
) -> Result<(), LinkError<H::Error>>
where
    H: ProgramHost,
    B: AsRef<[u8]> + Sync,
    L: ModuleLoader<Error = H::Error>,
{
    let (key, code) = root;
    let (mut slots, mut memory) = pin!(scratch(host, budget, sources, loader)).await?;
    let mut table = Table {
        host,
        sources,
        slots: slots.write()?,
    };
    table.remember(&mut memory, key, code).await?;
    let mut traversal = Traversal::new(key);
    loop {
        let next = pin!(traversal.resolve_next(&mut table, &mut memory, loader)).await?;
        let Some((at, target)) = next else {
            break;
        };
        let parent = table.node(at.key)?.cached.ok_or(Fault::InvalidState)?;
        let child = edge(&mut memory, parent, at.index)?;
        if table.node(target)?.cached.is_none() {
            let source = table.program(target)?;
            source.admit(host, &mut memory)?;
            let current = source.borrowed().ok_or(Fault::Capacity)?;
            if loader.identity(target) != programs.shared(child)?.map(|shared| shared.identity)
                || !programs
                    .borrowed(child)?
                    .identical(host, &mut memory, &current)?
            {
                return Err(Fault::InvalidState.into());
            }
        }
        table.remember(&mut memory, target, child).await?;
    }
    Ok(())
}
