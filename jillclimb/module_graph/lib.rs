//! Prepare a fresh module graph before committing any guest-visible bindings.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bytecode::{Goal, ModuleEntry, Program};
use environment::{BindingKind, EnvironmentHost, Environments};
use heap::{Heap, HeapHost};
use lexical::intern_name;
use modules::Instance;
use policy::{Budget, Fault, Host, Reservation, Resource};
use programs::{ProgramHost, Programs};
use table::{Binding, Position, Table};

pub use requests::{ModuleLoader, ModuleRequest, ModuleResolution, module_specifier};
pub use table::{LinkError, ModuleKey, ModuleSlot};

/// References are fully resolved before any guest environments are created.
pub struct Plan<'a, B, S> {
    sources: &'a [Program<B>],
    slots: S,
    first: ModuleKey,
}

impl<'a, B, S> Plan<'a, B, S>
where
    B: AsRef<[u8]>,
    S: AsRef<[ModuleSlot]> + AsMut<[ModuleSlot]>,
{
    pub async fn prepare<'m, H, L>(
        host: &H,
        budget: &'m mut Budget,
        root: ModuleKey,
        sources: &'a [Program<B>],
        loader: &L,
    ) -> Result<(Self, Reservation<'m>), LinkError<H::Error>>
    where
        H: Host,
        L: ModuleLoader<Error = H::Error, ModuleBuffer = S>,
    {
        let index = usize::try_from(root.0).map_err(|_| Fault::Overflow)?;
        let entry = sources.get(index).ok_or(Fault::InvalidState)?;
        if entry.options().goal != Goal::Module {
            return Err(Fault::InvalidState.into());
        }
        entry.admit(host, budget)?;
        drop(budget.reserve(host, Resource::Modules, 1)?);
        let capacity = Table::capacity(host, budget, sources)?;
        budget.charge(host, Resource::Fuel, capacity)?;
        let (mut slots, mut memory) =
            pin!(budget.storage(host, capacity, || loader.module_buffer(capacity))).await?;
        let mut table = Table {
            host,
            sources,
            slots: slots.as_mut(),
        };
        table.initialize(&mut memory)?;
        let first = pin!(requests::load(&mut table, &mut memory, root, loader)).await?;
        resolver::validate(&mut table, &mut memory, first)?;
        memory.check(host)?;
        Ok((
            Self {
                sources,
                slots,
                first,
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
        H: HeapHost + EnvironmentHost + ProgramHost,
    {
        let mut table = Table {
            host,
            sources: self.sources,
            slots: self.slots.as_mut(),
        };
        let mut next = Some(self.first);
        while let Some(key) = next {
            memory.charge(host, Resource::Fuel, 1)?;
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
            let node = table.node_mut(key)?;
            node.instance = Some(module);
            next = node.next;
        }
        pin!(imports(&table, &mut memory, heap, env, self.first)).await?;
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
            bytes,
        })
    }
}

/// The caller holds the realm lease until evaluation ends and the temporary
/// graph is released. Abandoned evaluations retire their entire realm.
pub struct Evaluation<S> {
    slots: S,
    next: Option<ModuleKey>,
    bytes: usize,
}

impl<S> Evaluation<S>
where
    S: AsRef<[ModuleSlot]>,
{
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
        let node = self.slots.as_ref().get(index).ok_or(Fault::Capacity)?;
        let (module, next) = table::instance(node).ok_or(Fault::InvalidState)?;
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

async fn imports<H, B>(
    table: &Table<'_, H, B>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    env: &mut Environments<H>,
    first: ModuleKey,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost + EnvironmentHost,
    B: AsRef<[u8]>,
{
    let host = table.host;
    let mut next = Some(first);
    while let Some(key) = next {
        budget.charge(host, Resource::Fuel, 1)?;
        let node = table.node(key)?;
        let scope = node.instance.ok_or(Fault::InvalidState)?.scope();
        next = node.next;
        for index in 0..node.entries {
            budget.charge(host, Resource::Fuel, 1)?;
            let at = Position { key, index };
            let ModuleEntry::Import { local, .. } = table.entry(at)? else {
                continue;
            };
            let Some(Binding::Local(remote)) = table.row(at)?.binding else {
                return Err(Fault::InvalidState);
            };
            let destination = table
                .node(remote.key)?
                .instance
                .ok_or(Fault::InvalidState)?
                .scope();
            let name = pin!(intern_name(
                host,
                budget,
                heap,
                table.program(remote.key)?,
                remote.id
            ))
            .await?;
            let binding = env
                .own(host, budget, destination, name)?
                .ok_or(Fault::InvalidState)?;
            let name = pin!(intern_name(host, budget, heap, table.program(key)?, local)).await?;
            pin!(env.reserve(host, budget, 1)).await?;
            env.create(host, budget, scope, name, BindingKind::Import(binding))?;
        }
    }
    Ok(())
}
