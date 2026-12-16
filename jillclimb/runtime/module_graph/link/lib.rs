//! Link direct imports and populate namespace objects without native recursion.

#![no_std]

use core::pin::pin;

use jillclimb_bytecode::ModuleEntry;
use jillclimb_environment::{BindingId, BindingKind, EnvironmentAccess, Environments};
use jillclimb_heap::{Heap, HeapHost, NamespaceTarget};
use jillclimb_lexical::intern_name;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_resolver::{Resolution, Search};
use jillclimb_table::{Binding, ModuleKey, Name, Position, Table};
use jillclimb_value::{ExportId, ObjectId, Value};

struct Linker<'a, 't, H, B>
where
    H: EnvironmentAccess<EnvironmentError = <H as Host>::Error> + HeapHost,
{
    table: &'a mut Table<'t, H, B>,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    env: &'a mut Environments<H>,
    pending: Option<ModuleKey>,
}

impl<H, B> Linker<'_, '_, H, B>
where
    H: EnvironmentAccess<EnvironmentError = <H as Host>::Error> + HeapHost,
    B: AsRef<[u8]>,
{
    async fn imports(&mut self, key: ModuleKey) -> Result<(), Fault<H::Error>> {
        let host = self.table.host;
        let node = self.table.node(key)?;
        let scope = node.instance.ok_or(Fault::InvalidState)?.scope();
        for index in 0..node.entries {
            self.budget.charge_fuel(host, 1).await?;
            let at = Position { key, index };
            let (ModuleEntry::Import { local, .. } | ModuleEntry::ImportNamespace { local }) =
                self.table.entry(at)?
            else {
                continue;
            };
            let (kind, value) = match self.table.row(at)?.binding.ok_or(Fault::InvalidState)? {
                Binding::Local(remote) => {
                    let cell = pin!(self.local(remote)).await?;
                    (BindingKind::Import(cell), None)
                }
                Binding::Namespace(target) => {
                    let object = pin!(self.shell(target)).await?;
                    (BindingKind::Immutable, Some(Value::Object(object)))
                }
            };
            let name = pin!(intern_name(
                host,
                self.budget,
                self.heap,
                self.table.program(key)?,
                local
            ))
            .await?;
            pin!(self.env.reserve(host, self.budget, 1)).await?;
            let mut batch = self.env.declarations(scope)?;
            batch
                .create(host, self.budget, name, kind, value)?
                .ok_or(Fault::InvalidState)?;
            batch.commit(host, self.budget)?;
        }
        Ok(())
    }

    async fn local(&mut self, remote: Name) -> Result<BindingId, Fault<H::Error>> {
        let host = self.table.host;
        let scope = self
            .table
            .node(remote.key)?
            .instance
            .ok_or(Fault::InvalidState)?
            .scope();
        let source = self.table.program(remote.key)?;
        let name = pin!(intern_name(host, self.budget, self.heap, source, remote.id)).await?;
        self.env
            .own(host, self.budget, scope, name)?
            .ok_or(Fault::InvalidState)
    }

    /// Queue each shell once. Namespace links may name a shell whose own
    /// properties are still being populated, including a self-reference.
    async fn shell(&mut self, key: ModuleKey) -> Result<ObjectId, Fault<H::Error>> {
        let host = self.table.host;
        let node = self.table.node_mut(key)?;
        if let Some(object) = node.namespace {
            return Ok(object);
        }
        let code = node.instance.ok_or(Fault::InvalidState)?.code();
        let object = pin!(self.heap.create_namespace(host, self.budget, code.0)).await?;
        node.namespace = Some(object);
        node.pending_namespace = self.pending;
        self.pending = Some(key);
        Ok(object)
    }

    /// All existing imports still refer to this direct binding. Promotion
    /// moves its value to exactly one cell shared by every exposing namespace.
    async fn cell(&mut self, name: Name) -> Result<ExportId, Fault<H::Error>> {
        let host = self.table.host;
        let binding = pin!(self.local(name)).await?;
        if let Some(cell) = self.env.export(binding)? {
            if self.heap.export_owner(cell)? != binding.index() {
                return Err(Fault::InvalidState);
            }
            return Ok(cell);
        }
        let value = self.env.get(binding)?;
        pin!(self.heap.reserve(host, self.budget, 1, 0)).await?;
        let mut batch = self.heap.batch();
        let cell = batch.create_export(host, self.budget, binding.index(), value)?;
        self.env.link_export(host, self.budget, binding, cell)?;
        batch.commit();
        Ok(cell)
    }

    async fn populate(
        &mut self,
        search: &mut Search,
        key: ModuleKey,
    ) -> Result<(), Fault<H::Error>> {
        let host = self.table.host;
        let owner = self.table.node(key)?.namespace.ok_or(Fault::InvalidState)?;
        let mut next = pin!(search.names(self.table, self.budget, key)).await?;
        while let Some(at) = next {
            self.budget.charge_fuel(host, 1).await?;
            next = self.table.row(at)?.next_name;
            let name = self.table.exported(at)?.ok_or(Fault::InvalidState)?;
            let resolved = pin!(search.resolve(self.table, self.budget, key, name)).await?;
            let target = match resolved {
                Resolution::Binding(Binding::Local(remote)) => {
                    NamespaceTarget::Cell(pin!(self.cell(remote)).await?)
                }
                Resolution::Binding(Binding::Namespace(target)) => {
                    NamespaceTarget::Namespace(pin!(self.shell(target)).await?)
                }
                Resolution::Ambiguous | Resolution::Missing => continue,
            };
            let source = self.table.program(name.key)?;
            let id = pin!(intern_name(host, self.budget, self.heap, source, name.id)).await?;
            pin!(self.heap.reserve(host, self.budget, 1, 0)).await?;
            self.heap
                .prepend_export(host, self.budget, owner, id, target)?;
        }
        Ok(())
    }
}

/// Establish imports after all local bindings exist. Drain the explicit
/// namespace work list before the first guest instruction may execute.
pub async fn attach<H, B>(
    table: &mut Table<'_, H, B>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    env: &mut Environments<H>,
    first: ModuleKey,
    mut search: Search,
    dynamic: Option<ModuleKey>,
) -> Result<Option<ObjectId>, Fault<H::Error>>
where
    H: EnvironmentAccess<EnvironmentError = <H as Host>::Error> + HeapHost,
    B: AsRef<[u8]>,
{
    let host = table.host;
    let mut linker = Linker {
        table,
        budget,
        heap,
        env,
        pending: None,
    };
    let mut next = Some(first);
    while let Some(key) = next {
        linker.budget.charge_fuel(host, 1).await?;
        next = linker.table.node(key)?.next;
        if !linker.table.node(key)?.reused {
            pin!(linker.imports(key)).await?;
            if linker.table.node(key)?.identity.is_some() {
                pin!(linker.shell(key)).await?;
            }
        }
    }
    let namespace = if let Some(root) = dynamic {
        Some(pin!(linker.shell(root)).await?)
    } else {
        None
    };
    while let Some(key) = linker.pending {
        linker.budget.charge_fuel(host, 1).await?;
        linker.pending = linker.table.node(key)?.pending_namespace;
        pin!(linker.populate(&mut search, key)).await?;
    }
    linker.budget.check(host)?;
    Ok(namespace)
}
