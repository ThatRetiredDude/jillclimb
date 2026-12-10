//! Prepare a fresh module graph before committing any guest-visible bindings.

#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{Goal, Program};
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_heap_storage::Storage;
use jillclimb_import_permission::ImportHost;
use jillclimb_modules::Instance;
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource};
use jillclimb_programs::{ProgramHost, Programs};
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
        H: Host + ImportHost,
        L: ModuleLoader<Error = H::Error, ModuleBuffer = S>,
    {
        let index = usize::try_from(root.key().0).map_err(|_| Fault::Overflow)?;
        let entry = sources.get(index).ok_or(Fault::InvalidState)?;
        if entry.options().goal != Goal::Module {
            return Err(Fault::InvalidState.into());
        }
        entry.admit(host, budget)?;
        drop(budget.reserve(host, Resource::Modules, 1)?);
        let capacity = Table::capacity(host, budget, sources)?;
        budget.charge_fuel(host, capacity).await?;
        root.check(host)?;
        let (buffer, mut memory) =
            pin!(budget.storage(host, capacity, || loader.module_buffer(capacity))).await?;
        root.check(host)?;
        let mut slots = Storage::accepted(buffer, capacity);
        let mut table = Table {
            host,
            sources,
            slots: slots.write()?,
        };
        table.initialize(&mut memory)?;
        let first = pin!(jillclimb_requests::load(
            &mut table,
            &mut memory,
            root,
            loader
        ))
        .await?;
        let search = jillclimb_resolver::validate(&mut table, &mut memory, first)?;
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
        let mut next = Some(self.first);
        while let Some(key) = next {
            memory.charge_fuel(host, 1).await?;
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
            // TODO(anp) Schedule asynchronous parents before accepting
            // these graphs. Never start a partial graph.
            if module.has_tla() && key != self.root.key() {
                return Err(Fault::Unsupported);
            }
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
            next: Some(self.first),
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

    pub fn next_module<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<Option<Instance>, Fault<H::Error>>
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
        Ok(Some(module))
    }

    pub fn finish<E>(self, budget: &mut Budget) -> Result<(), Fault<E>> {
        let bytes = self.bytes;
        drop(self);
        budget.release(Resource::MemoryBytes, bytes)
    }
}
