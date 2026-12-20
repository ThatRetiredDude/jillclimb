//! Bounded scratch shared while loading and linking a source-text module graph.

#![no_std]

use core::cmp::Ordering;
use core::fmt;
use core::future::Future;
use core::pin::pin;

use jillclimb_bytecode::{
    Constant, ConstantId, ModuleEntry, ModuleEntryId, TopLevel, TopLevelGoal,
};
use jillclimb_call::ErrorKind;
use jillclimb_environment::{EnvironmentAccess, Environments, ModuleScopes};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_modules::Instance;
use jillclimb_policy::{Account, Budget, Fault, Host, Reservation, Resource, Stop, live};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_utf16::EncodedUnits;
use jillclimb_value::{ModuleIdentity, ObjectId};

/// An index into the immutable program list supplied for one evaluation.
/// Different keys denote different modules even when they share source text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleKey(pub u32);

/// Hosts provide initialized, exclusively owned scratch for one graph.
#[derive(Clone, Copy, Default)]
pub struct ModuleSlot(Slot);

pub enum LinkError<E> {
    Guest(LinkFailure),
    Fault(Fault<E>),
}

impl<E> From<Fault<E>> for LinkError<E> {
    fn from(value: Fault<E>) -> Self {
        Self::Fault(value)
    }
}

/// A static edge names constants of its referring program. A dynamic
/// root is named by the queued import, not by any registry index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkFailure {
    Dependency {
        referrer: ModuleKey,
        specifier: ConstantId,
        reason: LinkReason,
    },
    Loader(ErrorKind),
    PrivateDependency,
}

impl LinkFailure {
    pub const fn reason(self) -> LinkReason {
        match self {
            Self::Dependency { reason, .. } => reason,
            Self::Loader(kind) => LinkReason::Rejected(kind),
            Self::PrivateDependency => LinkReason::PrivateDependency,
        }
    }

    pub const fn kind(self) -> ErrorKind {
        match self.reason() {
            LinkReason::Rejected(kind) => kind,
            LinkReason::PrivateDependency => ErrorKind::Type,
            LinkReason::MissingExport(_)
            | LinkReason::AmbiguousExport(_)
            | LinkReason::UnsupportedAttribute(_) => ErrorKind::Syntax,
        }
    }

    /// Use the original registry. No reference into temporary graph storage
    /// survives linking, and no name is copied or shortened on the error path.
    pub fn context<B>(self, programs: &[TopLevel<B>]) -> Option<LinkContext<'_>>
    where
        B: AsRef<[u8]>,
    {
        let Self::Dependency {
            referrer,
            specifier,
            reason,
        } = self
        else {
            return None;
        };
        let program = programs.get(usize::try_from(referrer.0).ok()?)?;
        let text = |id| {
            let Constant::String(text) = program.constant(id)? else {
                return None;
            };
            program.literal(text)
        };
        let name = match reason {
            LinkReason::MissingExport(id)
            | LinkReason::AmbiguousExport(id)
            | LinkReason::UnsupportedAttribute(id) => Some(text(id)?),
            LinkReason::Rejected(_) | LinkReason::PrivateDependency => None,
        };
        Some(LinkContext {
            reason,
            specifier: text(specifier)?,
            name,
        })
    }
}

impl fmt::Display for LinkFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "module linking failed with {}: {}",
            self.kind(),
            self.reason().message()
        )
    }
}

impl core::error::Error for LinkFailure {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkReason {
    MissingExport(ConstantId),
    AmbiguousExport(ConstantId),
    UnsupportedAttribute(ConstantId),
    /// The host supplied only the class. Do not infer a lookup failure.
    Rejected(ErrorKind),
    PrivateDependency,
}

impl LinkReason {
    pub const fn message(self) -> &'static str {
        match self {
            Self::MissingExport(_) => "missing export",
            Self::AmbiguousExport(_) => "ambiguous export",
            Self::UnsupportedAttribute(_) => "unsupported import attribute",
            Self::Rejected(_) => "loader rejected module",
            Self::PrivateDependency => "cannot reuse private module",
        }
    }
}

/// A lossless borrowed view, including any unpaired UTF-16 surrogates.
#[derive(Clone, Copy)]
pub struct LinkContext<'a> {
    reason: LinkReason,
    specifier: EncodedUnits<'a>,
    name: Option<EncodedUnits<'a>>,
}

impl<'a> LinkContext<'a> {
    pub fn specifier(self) -> impl ExactSizeIterator<Item = u16> + 'a {
        self.specifier.units()
    }

    pub fn name(self) -> Option<impl ExactSizeIterator<Item = u16> + 'a> {
        self.name.map(EncodedUnits::units)
    }

    /// Use the same quoted spelling for the host and the import promise.
    pub fn units(self) -> impl Iterator<Item = u16> + 'a {
        let name = self
            .name()
            .into_iter()
            .flat_map(|name| jillclimb_json::quoted_units(name).chain(" from ".encode_utf16()));
        self.reason
            .message()
            .encode_utf16()
            .chain(" ".encode_utf16())
            .chain(name)
            .chain(jillclimb_json::quoted_units(self.specifier()))
    }
}

impl fmt::Display for LinkContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use core::fmt::Write;
        for scalar in char::decode_utf16(self.units()) {
            f.write_char(scalar.map_err(|_| fmt::Error)?)?;
        }
        Ok(())
    }
}

/// Evaluation can borrow the prepared graph without reopening its maps.
pub struct Retained<'s>(&'s [ModuleSlot]);

impl<'s> Retained<'s> {
    /// Keep exactly the admitted slice through evaluation. A fresh host
    /// view could substitute an older graph of the same length.
    pub async fn link<H, B, T>(
        host: &H,
        mut memory: Reservation<'_>,
        sources: &[TopLevel<B>],
        slots: &'s mut [ModuleSlot],
        walk: impl AsyncFnOnce(Table<'_, H, B>, Reservation<'_>) -> Result<T, LinkError<H::Error>>,
    ) -> Result<(Self, T), LinkError<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        let table = Table::view(host, &mut memory, sources, slots)?;
        let state = pin!(walk(table, memory)).await?;
        Ok((Self(slots), state))
    }

    pub const fn read(&self) -> &[ModuleSlot] {
        self.0
    }
}

pub struct Table<'a, H, B> {
    payer: Account,
    scopes: Option<ModuleScopes>,
    host: &'a H,
    /// Search marks in this scratch are meaningful only with this counter.
    epoch: usize,
    order: Order,
    sources: &'a [TopLevel<B>],
    slots: &'a mut [ModuleSlot],
}

impl<'a, H: Host, B: AsRef<[u8]>> Table<'a, H, B> {
    fn view(
        host: &'a H,
        budget: &mut Budget,
        sources: &'a [TopLevel<B>],
        slots: &'a mut [ModuleSlot],
    ) -> Result<Self, Fault<H::Error>> {
        let payer = budget.account().ok_or(Fault::Overflow)?;
        let mut table = Self {
            payer,
            scopes: None,
            host,
            epoch: 0,
            order: Order::Fresh,
            sources,
            slots,
        };
        // The host may reuse storage. Prior cache entries cannot authorize a
        // request under a new registry or payer.
        table.initialize(budget)?;
        Ok(table)
    }

    /// Seed the dependency walk with the already authorized root.
    pub async fn cached(
        host: &'a H,
        budget: &mut Budget,
        sources: &'a [TopLevel<B>],
        slots: &'a mut [ModuleSlot],
        root: ModuleKey,
        code: CodeId,
    ) -> Result<Self, Fault<H::Error>> {
        let mut table = Self::view(host, budget, sources, slots)?;
        table.remember(budget, root, code).await?;
        Ok(table)
    }

    pub const fn host(&self) -> &'a H {
        self.host
    }

    /// Cached walks can resume with a new reservation. It must belong to
    /// the meter that admitted the root, even if its host cleared cancellation.
    pub fn check_payer(&self, budget: &Budget) -> Result<(), Fault<H::Error>> {
        self.payer.check(budget)
    }

    pub const fn bytes(&self) -> usize {
        core::mem::size_of_val(self.slots)
    }

    /// One header per registry key and one record per static declaration.
    pub fn capacity(
        host: &H,
        budget: &mut Budget,
        sources: &[TopLevel<B>],
    ) -> Result<usize, Fault<H::Error>> {
        u32::try_from(sources.len()).map_err(|_| Fault::Overflow)?;
        let mut size = sources.len();
        for source in sources {
            budget.charge(host, Resource::Fuel, 1)?;
            let rows =
                usize::try_from(source.sections().module_entries).map_err(|_| Fault::Overflow)?;
            size = size.checked_add(rows).ok_or(Fault::Overflow)?;
        }
        Ok(size)
    }

    fn initialize(&mut self, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        let count = self.sources.len();
        let (nodes, rows) = self
            .slots
            .split_at_mut_checked(count)
            .ok_or(Fault::Capacity)?;
        let mut offset = count;
        for (slot, program) in nodes.iter_mut().zip(self.sources) {
            budget.check(self.host)?;
            let entries = program.sections().module_entries;
            slot.0 = Slot::Node(Node {
                offset,
                entries,
                ..Node::default()
            });
            let size = usize::try_from(entries).map_err(|_| Fault::Overflow)?;
            offset = offset.checked_add(size).ok_or(Fault::Overflow)?;
        }
        for slot in rows {
            budget.check(self.host)?;
            slot.0 = Slot::Row(Row::default());
        }
        if offset != self.slots.len() {
            return Err(Fault::Capacity);
        }
        Ok(())
    }

    pub fn program(&self, key: ModuleKey) -> Result<&'a TopLevel<B>, Fault<H::Error>> {
        let i = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        self.sources.get(i).ok_or(Fault::InvalidState)
    }

    pub fn entry(&self, at: Position) -> Result<ModuleEntry, Fault<H::Error>> {
        self.program(at.key)?
            .module_entry(ModuleEntryId(at.index))
            .ok_or(Fault::InvalidState)
    }

    /// Leave an unresolved request at the cursor until a grant is published.
    fn next_entry(
        &mut self,
        key: ModuleKey,
    ) -> Result<Option<(Position, ModuleEntry)>, Fault<H::Error>> {
        let node = self.node(key)?;
        if node.cursor == node.entries {
            return Ok(None);
        }
        let at = Position {
            key,
            index: node.cursor,
        };
        let entry = self.entry(at)?;
        let next = at.index.checked_add(1).ok_or(Fault::Overflow)?;
        match entry {
            ModuleEntry::Request { .. } => {
                let Some(target) = self.row(at)?.target else {
                    return Ok(Some((at, entry)));
                };
                self.header_mut(key)?.request = Some(target);
            }
            ModuleEntry::Import { .. }
            | ModuleEntry::ImportNamespace { .. }
            | ModuleEntry::ExportFrom { .. }
            | ModuleEntry::ExportNamespace { .. }
            | ModuleEntry::ExportStar => {
                let target = node.request.ok_or(Fault::InvalidState)?;
                self.declaration_mut(at)?.target = Some(target);
            }
            ModuleEntry::Attribute { .. }
            | ModuleEntry::Export { .. }
            | ModuleEntry::Binding { .. }
            | ModuleEntry::Function { .. } => {}
            _ => return Err(Fault::InvalidState),
        }
        self.order = Order::Used;
        self.header_mut(key)?.cursor = next;
        Ok(Some((at, entry)))
    }

    /// Prepare only the current unresolved request. Dropping it leaves the
    /// cursor on this request, so a later import cannot inherit an old grant.
    async fn pending<'t>(
        &'t mut self,
        current: &'t mut Option<Step>,
        budget: &'t mut Budget,
        at: Position,
    ) -> Result<Pending<'t, 'a, H, B>, Fault<H::Error>> {
        self.check_payer(budget)?;
        if self.node(at.key)?.cursor != at.index || self.row(at)?.target.is_some() {
            return Err(Fault::InvalidState);
        }
        let ModuleEntry::Request { specifier } = self.entry(at)? else {
            return Err(Fault::InvalidState);
        };
        pin!(attributes(self, budget, at)).await?;
        Ok(Pending {
            current,
            table: self,
            budget,
            at,
            specifier,
        })
    }

    /// A completed shared module does not revisit its dependencies.
    pub fn reset_evaluation(
        &mut self,
        budget: &mut Budget,
        key: ModuleKey,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.check(self.host)?;
        // Revisit only after every linked node has been reset in order.
        if self.order != Order::Reset(key) {
            return Err(Fault::InvalidState);
        }
        let node = self.header_mut(key)?;
        let installed = node.installed.ok_or(Fault::InvalidState)?;
        node.cursor = match installed.namespace {
            Namespace::Shared {
                completed: true, ..
            } => node.entries,
            Namespace::Shared {
                completed: false, ..
            }
            | Namespace::Queued(..)
            | Namespace::Absent => 0,
        };
        node.state.active = false;
        node.state.cycle = None;
        node.state.parent = None;
        node.state.next = None;
        self.order = match node.linked_next {
            Some(next) => Order::Reset(next),
            None => Order::Ready(key),
        };
        Ok(())
    }

    pub fn node(&self, key: ModuleKey) -> Result<&Node, Fault<H::Error>> {
        let i = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        let Some(ModuleSlot(Slot::Node(node))) = self.slots.get(i) else {
            return Err(Fault::InvalidState);
        };
        Ok(node)
    }

    /// The published edge controls traversal, including on a cached revisit.
    fn follow(&mut self, current: &mut Option<Step>, at: Position) -> Result<(), Fault<H::Error>> {
        let table = self;
        let target = table.target(at)?;
        if !table.node(target)?.active {
            table.node_mut(target)?.parent = Some(at.key);
            *current = Some(Step::Read(target));
        } else if table.node(target)?.cycle.is_none() {
            let ancestor = table.node(target)?.ancestor;
            let parent = table.node_mut(at.key)?;
            parent.ancestor = parent.ancestor.min(ancestor);
        }
        Ok(())
    }

    fn node_mut(&mut self, key: ModuleKey) -> Result<&mut TraversalState, Fault<H::Error>> {
        Ok(&mut self.header_mut(key)?.state)
    }

    /// Keep the identity used for cache lookup through scope publication.
    /// Replacing traversal marks must neither clear nor reassign it.
    pub fn identify(
        &mut self,
        budget: &mut Budget,
        key: ModuleKey,
        identity: ModuleIdentity,
    ) -> Result<(), Fault<H::Error>> {
        self.check_payer(budget)?;
        budget.check(self.host)?;
        let node = self.header_mut(key)?;
        if node.identity.is_some() || node.installed.is_some() {
            return Err(Fault::InvalidState);
        }
        node.identity = Some(identity);
        Ok(())
    }

    /// A payer can fund multiple realms. After the first installation all
    /// scope and object indices must resolve in that same live realm.
    pub fn check_scopes(
        &self,
        budget: &Budget,
        heap: &Heap<H>,
        env: &Environments<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        self.check_payer(budget)?;
        heap.check_payer(budget)?;
        if self.scopes != Some(env.module_scopes(budget)?) {
            return Err(Fault::InvalidState);
        }
        heap.check_module_heap(env.module_heap(budget)?)
    }

    /// Install one scope from the admitted source. A reused scope must
    /// carry its own namespace. Return whether evaluation must revisit it.
    pub async fn instantiate(
        &mut self,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &mut Environments<H>,
        programs: &mut Programs<H>,
        key: ModuleKey,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost,
        B: Sync,
    {
        if self.scopes.is_some() {
            self.check_scopes(budget, heap, env)?;
            heap.check_programs(programs.registry(budget)?)?;
        } else {
            self.check_payer(budget)?;
            heap.check_payer(budget)?;
            // Check both owners before paying for an image comparison or copy.
            if heap.has_programs() {
                heap.check_programs(programs.registry(budget)?)?;
            }
            env.admit_module_heap(budget, heap.module_heap(budget)?)?;
        }
        programs.check_module_heap(heap)?;
        let node = self.node(key)?;
        if node.installed.is_some() {
            return Err(Fault::InvalidState);
        }
        let host = self.host;
        let source = self.program(key)?;
        if let Some(identity) = node.identity
            && let Some(shared) = programs.matching_module(host, budget, identity, source)?
        {
            let instance = Instance::existing(host, budget, heap, env, programs, shared.code())?;
            let object = shared.namespace();
            if heap.kind(object)?
                != (ObjectKind::ModuleNamespace {
                    program: shared.code().0,
                })
            {
                return Err(Fault::InvalidState);
            }
            // Derive both the need for a revisit and the leaf decision
            // from the same checked image. A later lookup by code alone
            // could read another registry or a different host view.
            let completed = shared.outcome().is_some();
            self.scopes = Some(env.module_scopes(budget)?);
            self.header_mut(key)?.installed = Some(Installed {
                instance,
                namespace: Namespace::Shared {
                    id: object,
                    completed,
                },
            });
            return Ok(completed);
        }
        let code = pin!(programs.retain(host, budget, source)).await?;
        let instance = pin!(Instance::instantiate(
            host, budget, heap, env, programs, code
        ))
        .await?;
        self.scopes = Some(env.module_scopes(budget)?);
        self.header_mut(key)?.installed = Some(Installed {
            instance,
            namespace: Namespace::Absent,
        });
        Ok(false)
    }

    /// Queue each shell once so cyclic imports can share it.
    pub async fn shell(
        &mut self,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &Environments<H>,
        key: ModuleKey,
        pending: &mut Option<ModuleKey>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        self.check_scopes(budget, heap, env)?;
        let host = self.host;
        let row = self
            .header_mut(key)?
            .installed
            .as_mut()
            .ok_or(Fault::InvalidState)?;
        let code = row.instance.code().0;
        match row.namespace {
            Namespace::Shared { id, .. } | Namespace::Queued(id, _) => {
                if heap.kind(id)? != (ObjectKind::ModuleNamespace { program: code }) {
                    return Err(Fault::InvalidState);
                }
                Ok(id)
            }
            Namespace::Absent => {
                let object = pin!(heap.create_namespace(host, budget, code)).await?;
                row.namespace = Namespace::Queued(object, *pending);
                *pending = Some(key);
                Ok(object)
            }
        }
    }

    /// Check fresh dependency grants before publishing either direction of
    /// the cache. Revisited edges must reproduce the same alias.
    pub async fn dependency(
        &mut self,
        budget: &mut Budget,
        target: ModuleKey,
        child: CodeId,
        programs: &Programs<H>,
        identity: impl FnOnce(ModuleKey) -> Option<ModuleIdentity>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: ProgramHost,
    {
        self.check_payer(budget)?;
        if self.node(target)?.cached.is_none() {
            let source = self.program(target)?;
            source.admit(self.host, budget)?;
            let current = source.borrowed().ok_or(Fault::Capacity)?;
            if identity(target) != programs.shared(child)?.map(|shared| shared.identity())
                || !programs
                    .borrowed(child)?
                    .identical(self.host, budget, &current)?
            {
                return Err(Fault::InvalidState);
            }
        }
        self.remember(budget, target, child).await
    }

    fn header_mut(&mut self, key: ModuleKey) -> Result<&mut Node, Fault<H::Error>> {
        let i = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        let Some(ModuleSlot(Slot::Node(node))) = self.slots.get_mut(i) else {
            return Err(Fault::InvalidState);
        };
        Ok(node)
    }

    /// Check both directions, even when two modules have identical
    /// images. The reverse set fits in the existing per-key scratch.
    async fn remember(
        &mut self,
        budget: &mut Budget,
        key: ModuleKey,
        code: CodeId,
    ) -> Result<(), Fault<H::Error>> {
        if let Some(known) = self.node(key)?.cached {
            return if code == known {
                Ok(())
            } else {
                Err(Fault::InvalidState)
            };
        }
        let count = u32::try_from(self.sources.len()).map_err(|_| Fault::Overflow)?;
        let start = code.0.checked_rem(count).ok_or(Fault::InvalidState)?;
        for index in (start..count).chain(0..start) {
            budget.charge_fuel(self.host, 1).await?;
            let slot = &mut self.header_mut(ModuleKey(index))?.assigned;
            match slot {
                Some(other) if *other == code => return Err(Fault::InvalidState),
                Some(_) => {}
                None => {
                    *slot = Some(code);
                    self.header_mut(key)?.cached = Some(code);
                    return Ok(());
                }
            }
        }
        Err(Fault::InvalidState)
    }

    fn offset(&self, at: Position) -> Result<usize, Fault<H::Error>> {
        let node = self.node(at.key)?;
        if at.index >= node.entries {
            return Err(Fault::InvalidState);
        }
        let i = usize::try_from(at.index).map_err(|_| Fault::Overflow)?;
        node.offset.checked_add(i).ok_or(Fault::Overflow)
    }

    pub fn row(&self, at: Position) -> Result<&Row, Fault<H::Error>> {
        let Some(ModuleSlot(Slot::Row(row))) = self.slots.get(self.offset(at)?) else {
            return Err(Fault::InvalidState);
        };
        Ok(row)
    }

    fn declaration_mut(&mut self, at: Position) -> Result<&mut Row, Fault<H::Error>> {
        let offset = self.offset(at)?;
        let Some(ModuleSlot(Slot::Row(row))) = self.slots.get_mut(offset) else {
            return Err(Fault::InvalidState);
        };
        Ok(row)
    }

    pub fn target(&self, at: Position) -> Result<ModuleKey, Fault<H::Error>> {
        self.row(at)?.target.ok_or(Fault::InvalidState)
    }

    /// An explicit exported name from a local, indirect or namespace entry.
    pub fn exported(&self, at: Position) -> Result<Option<Name>, Fault<H::Error>> {
        if let ModuleEntry::Export { exported, .. }
        | ModuleEntry::ExportFrom { exported, .. }
        | ModuleEntry::ExportNamespace { exported } = self.entry(at)?
        {
            return Ok(Some(at.name(exported)));
        }
        Ok(None)
    }

    pub fn attributes(&self, at: Position) -> Result<&[ModuleSlot], Fault<H::Error>> {
        let start = self.offset(at)?.checked_add(1).ok_or(Fault::Overflow)?;
        let count = self.row(at)?.attributes;
        let end = start.checked_add(count).ok_or(Fault::Overflow)?;
        self.slots.get(start..end).ok_or(Fault::InvalidState)
    }

    pub fn units(
        &self,
        name: Name,
    ) -> Result<impl ExactSizeIterator<Item = u16> + '_, Fault<H::Error>> {
        let program = self.program(name.key)?;
        let Some(Constant::String(text)) = program.constant(name.id) else {
            return Err(Fault::InvalidState);
        };
        program.text(text).ok_or(Fault::InvalidState)
    }

    /// Compare actual UTF-16 units, including escaped names from other
    /// programs. Constant IDs alone only have meaning in one program.
    async fn compare(
        &self,
        budget: &mut Budget,
        a: Name,
        b: Name,
    ) -> Result<Ordering, Fault<H::Error>> {
        budget.charge_fuel(self.host, 1).await?;
        if a == b {
            return Ok(Ordering::Equal);
        }
        let left = self.units(a)?;
        let right = self.units(b)?;
        let length = left.len().cmp(&right.len());
        for (x, y) in left.zip(right) {
            budget.charge_fuel(self.host, 1).await?;
            if x != y {
                return Ok(x.cmp(&y));
            }
        }
        Ok(length)
    }

    fn advance(&mut self) -> Result<usize, Fault<H::Error>> {
        self.epoch = self.epoch.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(self.epoch)
    }

    /// Collect one module's explicit and star-propagated names in decreasing
    /// UTF-16 order. Resolve each name separately to discard ambiguity.
    /// Only one list is live at a time, even for circular namespace exports.
    pub async fn names(
        &mut self,
        budget: &mut Budget,
        root: ModuleKey,
    ) -> Result<Option<Position>, Fault<H::Error>> {
        self.check_payer(budget)?;
        let scan = self.advance()?;
        let mut names = None;
        let node = self.header_mut(root)?;
        node.seen = scan;
        node.state.previous = None;
        let mut next = Some(root);
        while let Some(key) = next {
            budget.charge_fuel(self.host, 1).await?;
            next = self.node(key)?.previous;
            for index in 0..self.node(key)?.entries {
                budget.charge_fuel(self.host, 1).await?;
                let at = Position { key, index };
                if let Some(name) = self.exported(at)? {
                    if key == root || !self.units(name)?.eq("default".encode_utf16()) {
                        pin!(insert_name(self, budget, &mut names, at, name)).await?;
                    }
                } else if let ModuleEntry::ExportStar = self.entry(at)? {
                    let target = self.target(at)?;
                    let child = self.header_mut(target)?;
                    if child.seen != scan {
                        child.seen = scan;
                        child.state.previous = next;
                        next = Some(target);
                    }
                }
            }
        }
        Ok(names)
    }

    /// An explicit export cuts off all stars. Following the remaining
    /// edges can reach zero, one or multiple distinct terminal bindings.
    /// Stars preserve the name, so one pending slot per module suffices
    /// until an explicit re-export redirects to a possibly different name.
    /// Each such redirection is fixed by its declaration and visited once
    /// per resolution, even in a cycle that renames on every edge.
    pub async fn resolve(
        &mut self,
        budget: &mut Budget,
        root: ModuleKey,
        name: Name,
    ) -> Result<Resolution, Fault<H::Error>> {
        self.check_payer(budget)?;
        let query = self.advance()?;
        let mut redirects = None;
        let mut next = Some((root, name));
        let mut result = None;
        while let Some((module, name)) = next.take() {
            let scan = self.advance()?;
            budget.charge_fuel(self.host, 1).await?;
            let default = self.units(name)?.eq("default".encode_utf16());
            let mut stars = Some(module);
            let node = self.header_mut(module)?;
            node.seen = scan;
            node.state.previous = None;
            while let Some(key) = stars {
                budget.charge_fuel(self.host, 1).await?;
                stars = self.node(key)?.previous;
                let export = pin!(explicit(self, budget, key, name)).await?;
                match export {
                    Some(Export::Direct(value)) => {
                        if let Some(other) = result
                            && value != other
                        {
                            return Ok(Resolution::Ambiguous);
                        }
                        result = Some(value);
                    }
                    Some(Export::Redirect(at)) => {
                        let row = self.declaration_mut(at)?;
                        if row.seen != query {
                            row.seen = query;
                            row.previous = redirects;
                            redirects = Some(at);
                        }
                    }
                    None => {
                        if !default {
                            for index in 0..self.node(key)?.entries {
                                budget.charge_fuel(self.host, 1).await?;
                                let at = Position { key, index };
                                if let ModuleEntry::ExportStar = self.entry(at)? {
                                    let target = self.target(at)?;
                                    let child = self.header_mut(target)?;
                                    if child.seen != scan {
                                        child.seen = scan;
                                        child.state.previous = stars;
                                        stars = Some(target);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(at) = redirects {
                redirects = self.row(at)?.previous;
                let (ModuleEntry::Import { imported, .. }
                | ModuleEntry::ExportFrom { imported, .. }) = self.entry(at)?
                else {
                    return Err(Fault::InvalidState);
                };
                next = Some((self.target(at)?, at.name(imported)));
            }
        }
        Ok(if let Some(value) = result {
            Resolution::Binding(value)
        } else {
            Resolution::Missing
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    Fresh,
    Used,
    Reset(ModuleKey),
    Ready(ModuleKey),
}

/// The cursors and open component list live in the admitted table. Neither
/// the table nor the payment for its storage can change between steps.
pub struct Walk<'a, 't, 'm, H: Host, B> {
    table: &'a mut Table<'t, H, B>,
    memory: &'a mut Reservation<'m>,
    revisit: bool,
    open: Option<ModuleKey>,
    current: Option<Step>,
    head: Option<ModuleKey>,
    tail: Option<ModuleKey>,
    count: usize,
}

impl<'a, 't, 'm, H, B> Walk<'a, 't, 'm, H, B>
where
    H: Host,
    B: AsRef<[u8]>,
{
    pub fn new(
        root: ModuleKey,
        table: &'a mut Table<'t, H, B>,
        memory: &'a mut Reservation<'m>,
    ) -> Result<Self, Fault<H::Error>> {
        // A new loader cannot inherit cursors or active marks from a
        // traversal that was abandoned after one or more grants.
        if table.order != Order::Fresh {
            return Err(Fault::InvalidState);
        }
        Self::begin(root, table, memory)
    }

    fn begin(
        root: ModuleKey,
        table: &'a mut Table<'t, H, B>,
        memory: &'a mut Reservation<'m>,
    ) -> Result<Self, Fault<H::Error>> {
        table.check_payer(memory)?;
        table.node(root)?;
        Ok(Self {
            revisit: table.order == Order::Ready(root),
            table,
            memory,
            current: Some(Step::Read(root)),
            open: None,
            head: None,
            tail: None,
            count: 0,
        })
    }

    /// Return one checked entry, closing completed modules in evaluation
    /// order. A back edge leaves the active module's parent unchanged.
    async fn advance(&mut self) -> Result<Option<(Position, ModuleEntry)>, Fault<H::Error>> {
        let table = &mut *self.table;
        let memory = &mut *self.memory;
        let host = table.host();
        while let Some(step) = self.current {
            let key = match step {
                Step::Read(key) | Step::Admit(key) => {
                    if matches!(step, Step::Read(_)) {
                        memory.charge_fuel(host, 1).await?;
                    }
                    if !table.node(key)?.active {
                        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
                        if table.node(key)?.instance().is_none()
                            && table.node(key)?.cached.is_none()
                        {
                            // Admit the reachable prefix before the next resolver
                            // call. Evaluation reuses the installed instances.
                            let program = table.program(key)?;
                            if program.options().goal != TopLevelGoal::Module {
                                return Err(Fault::InvalidState);
                            }
                            program.admit(host, memory)?;
                            drop(memory.reserve(host, live::Modules, count)?);
                            let bytes = program.byte_len();
                            // Reading this entry has been paid for even if
                            // the caller drops the storage wait.
                            self.current = Some(Step::Admit(key));
                            pin!(memory.memory(host, bytes))
                                .await
                                .map_err(Stop::fault)?;
                            memory.grow(host, bytes)?;
                        }
                        table.order = Order::Used;
                        let node = table.node_mut(key)?;
                        self.current = Some(Step::Read(key));
                        self.count = count;
                        node.depth = count;
                        node.ancestor = count;
                        node.previous = self.open;
                        node.active = true;
                        self.open = Some(key);
                    }

                    if let Some(entry) = table.next_entry(key)? {
                        return Ok(Some(entry));
                    }

                    // Closing may park after publishing a prefix of cycle
                    // members. Retry must finish that component before it
                    // appends this key or advances to its parent.
                    self.current = Some(Step::Close(key));
                    key
                }
                Step::Close(key) => key,
            };
            let node = table.node(key)?;
            let parent = node.parent;
            if node.depth == node.ancestor {
                // Every open descendant belongs to this component.
                loop {
                    memory.charge_fuel(host, 1).await?;
                    let member = self.open.ok_or(Fault::InvalidState)?;
                    let item = table.node_mut(member)?;
                    self.open = item.previous.take();
                    item.cycle = Some(key);
                    if member == key {
                        break;
                    }
                }
            } else {
                let ancestor = node.ancestor;
                let parent = table.node_mut(parent.ok_or(Fault::InvalidState)?)?;
                parent.ancestor = parent.ancestor.min(ancestor);
            }
            if let Some(last) = self.tail {
                let last = table.node_mut(last)?;
                last.next = Some(key);
                // Registration needs even the edges skipped by a cached evaluation.
                if !self.revisit {
                    last.linked_next = Some(key);
                }
            } else {
                self.head = Some(key);
            }
            self.tail = Some(key);
            self.current = parent.map(Step::Read);
        }
        Ok(None)
    }

    pub fn target(&self, at: Position) -> Result<ModuleKey, Fault<H::Error>> {
        self.table.target(at)
    }

    /// Keep the next DFS step with the grant. Dropping the pending
    /// request before publication leaves the same edge ready for retry.
    pub async fn pending(
        &mut self,
    ) -> Result<Option<(Position, Pending<'_, 't, H, B>)>, Fault<H::Error>> {
        loop {
            let step = pin!(self.advance()).await?;
            let Some((at, entry)) = step else { break };
            if matches!(entry, ModuleEntry::Request { .. }) {
                let pending = pin!(self.table.pending(&mut self.current, self.memory, at)).await?;
                return Ok(Some((at, pending)));
            }
        }
        Ok(None)
    }

    pub async fn check_edge(
        &mut self,
        at: Position,
        programs: &Programs<H>,
        edge: impl FnOnce(&mut Budget, CodeId, u32) -> Result<Option<CodeId>, Fault<H::Error>>,
        identity: impl FnOnce(ModuleKey) -> Option<ModuleIdentity>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: ProgramHost,
    {
        let parent = self.table.node(at.key)?.cached.ok_or(Fault::InvalidState)?;
        let target = self.table.target(at)?;
        let child = edge(self.memory, parent, at.index)?.ok_or(Fault::InvalidState)?;
        self.table
            .dependency(self.memory, target, child, programs, identity)
            .await
    }

    pub fn first(self) -> Result<ModuleKey, Fault<H::Error>> {
        if self.current.is_some() {
            return Err(Fault::InvalidState);
        }
        let first = self.head.ok_or(Fault::InvalidState)?;
        if !self.revisit {
            self.table.order = Order::Reset(first);
        }
        Ok(first)
    }
}

#[derive(Clone, Copy)]
enum Step {
    Read(ModuleKey),
    Admit(ModuleKey),
    Close(ModuleKey),
}

/// A host key has meaning only in the registry that supplied the request.
pub struct Pending<'t, 'a, H, B> {
    current: &'t mut Option<Step>,
    table: &'t mut Table<'a, H, B>,
    budget: &'t mut Budget,
    at: Position,
    specifier: ConstantId,
}

impl<'a, H: Host, B: AsRef<[u8]>> Pending<'_, 'a, H, B> {
    pub const fn input(&mut self) -> RequestInput<'_, 'a, H, B> {
        RequestInput {
            table: self.table,
            budget: self.budget,
            at: self.at,
            specifier: self.specifier,
        }
    }

    pub fn grant(self, target: ModuleKey) -> Result<(), Fault<H::Error>> {
        let Self {
            table,
            budget,
            at,
            current,
            ..
        } = self;
        // Cancellation can arrive while the loader decides or a cached edge is compared.
        budget.check(table.host)?;
        table.node(target)?;
        let next = at.index.checked_add(1).ok_or(Fault::Overflow)?;
        table.declaration_mut(at)?.target = Some(target);
        let node = table.header_mut(at.key)?;
        node.request = Some(target);
        node.cursor = next;
        table.order = Order::Used;
        table.follow(current, at)
    }
}

/// Meter resolution with the original host without granting storage refunds.
pub struct RequestInput<'t, 'a, H, B> {
    table: &'t Table<'a, H, B>,
    budget: &'t mut Budget,
    at: Position,
    specifier: ConstantId,
}

impl<'t, 'a, H: Host, B: AsRef<[u8]>> RequestInput<'t, 'a, H, B> {
    pub const fn request(&self) -> (&'t Table<'a, H, B>, Position, ConstantId) {
        (self.table, self.at, self.specifier)
    }

    pub fn step(&mut self) -> impl Future<Output = Result<(), Fault<H::Error>>> {
        self.budget.charge_fuel(self.table.host, 1)
    }

    pub fn compare(
        &mut self,
        a: Name,
        b: Name,
    ) -> impl Future<Output = Result<Ordering, Fault<H::Error>>> {
        self.table.compare(self.budget, a, b)
    }

    pub fn host_call<F, T>(
        &mut self,
        start: impl FnOnce() -> F + Send,
    ) -> impl Future<Output = Result<T, Fault<H::Error>>>
    where
        F: Future<Output = Result<T, H::Error>> + Send,
    {
        self.budget.host_call(self.table.host, start)
    }
}

#[derive(Clone, Copy, Default)]
enum Slot {
    #[default]
    Empty,
    Node(Node),
    Row(Row),
}

#[derive(Clone, Copy, Default)]
pub struct Node {
    offset: usize,
    pub entries: u32,
    cursor: u32,
    /// During a cached walk the same code must map to exactly one
    /// registry key, and conversely. Neither map survives this load.
    pub cached: Option<CodeId>,
    assigned: Option<CodeId>,
    request: Option<ModuleKey>,
    seen: usize,
    identity: Option<ModuleIdentity>,
    installed: Option<Installed>,
    state: TraversalState,
}

impl Node {
    pub const fn identity(&self) -> Option<ModuleIdentity> {
        self.identity
    }

    pub fn instance(&self) -> Option<Instance> {
        Some(self.installed?.instance)
    }

    pub fn reused(&self) -> bool {
        self.installed
            .is_some_and(|row| matches!(row.namespace, Namespace::Shared { .. }))
    }

    pub fn namespace(&self) -> Option<ObjectId> {
        match self.installed?.namespace {
            Namespace::Shared { id, .. } | Namespace::Queued(id, _) => Some(id),
            Namespace::Absent => None,
        }
    }

    pub fn pending_namespace(&self) -> Option<ModuleKey> {
        match self.installed?.namespace {
            Namespace::Queued(_, next) => next,
            Namespace::Shared { .. } | Namespace::Absent => None,
        }
    }

    pub const fn has_grants(&self) -> bool {
        self.request.is_some()
    }
}

impl core::ops::Deref for Node {
    type Target = TraversalState;

    fn deref(&self) -> &TraversalState {
        &self.state
    }
}

#[derive(Clone, Copy)]
struct Installed {
    instance: Instance,
    namespace: Namespace,
}

#[derive(Clone, Copy)]
enum Namespace {
    Absent,
    Queued(ObjectId, Option<ModuleKey>),
    Shared { id: ObjectId, completed: bool },
}

#[derive(Clone, Copy, Default)]
pub struct TraversalState {
    pub active: bool,
    /// Discovery order and low link of each open component.
    pub depth: usize,
    pub ancestor: usize,
    /// Keep the DFS parent through evaluation to unwind a synchronous throw.
    pub parent: Option<ModuleKey>,
    pub cycle: Option<ModuleKey>,
    /// Stack of open components, then pending star exports during linking.
    pub previous: Option<ModuleKey>,
    /// Next module in evaluation order.
    pub next: Option<ModuleKey>,
    /// Registration checks every authorized edge, even under a cached entry.
    pub linked_next: Option<ModuleKey>,
}

#[derive(Clone, Copy, Default)]
pub struct Row {
    target: Option<ModuleKey>,
    attributes: usize,
    attribute: Option<(ConstantId, ConstantId)>,
    pub binding: Option<Binding>,
    seen: usize,
    previous: Option<Position>,
    pub next_name: Option<Position>,
}

pub enum Resolution {
    Missing,
    Binding(Binding),
    Ambiguous,
}

enum Export {
    Direct(Binding),
    Redirect(Position),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Binding {
    Local(Name),
    Namespace(ModuleKey),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Name {
    pub key: ModuleKey,
    pub id: ConstantId,
}

#[derive(Clone, Copy)]
pub struct Position {
    pub key: ModuleKey,
    pub index: u32,
}

impl Position {
    pub const fn name(self, id: ConstantId) -> Name {
        Name { key: self.key, id }
    }
}

/// Recompute DFS using the granted edges. A module with a previous
/// evaluation has its cursor at the end and acts as a leaf.
pub async fn revisit<H, B>(
    table: &mut Table<'_, H, B>,
    memory: &mut Reservation<'_>,
    root: ModuleKey,
) -> Result<ModuleKey, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    if table.order != Order::Ready(root) && table.order != Order::Fresh {
        return Err(Fault::InvalidState);
    }
    let mut traversal = Walk::begin(root, table, memory)?;
    loop {
        let step = pin!(traversal.advance()).await?;
        let Some((at, entry)) = step else {
            break;
        };
        if matches!(entry, ModuleEntry::Request { .. }) {
            traversal.table.follow(&mut traversal.current, at)?;
        }
    }
    traversal.first()
}

pub const fn attribute(slot: &ModuleSlot) -> Option<(ConstantId, ConstantId)> {
    let Slot::Row(row) = slot.0 else {
        return None;
    };
    row.attribute
}

pub fn retained(slots: &[ModuleSlot], key: ModuleKey) -> Option<&Node> {
    let Slot::Node(node) = &slots.get(usize::try_from(key.0).ok()?)?.0 else {
        return None;
    };
    Some(node)
}

pub fn dependency(slots: &[ModuleSlot], key: ModuleKey, index: u32) -> Option<ModuleKey> {
    let node = retained(slots, key)?;
    if index >= node.entries {
        return None;
    }
    let offset = node.offset.checked_add(usize::try_from(index).ok()?)?;
    let Slot::Row(row) = &slots.get(offset)?.0 else {
        return None;
    };
    row.target
}

pub fn instance(slot: &ModuleSlot) -> Option<(Instance, Option<ModuleKey>)> {
    let Slot::Node(node) = slot.0 else {
        return None;
    };
    Some((node.instance()?, node.next))
}

/// Sort the request's contiguous attributes in scratch. The program retains
/// their source order. The verifier already rejected duplicate keys.
async fn attributes<H, B>(
    table: &mut Table<'_, H, B>,
    budget: &mut Budget,
    at: Position,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let first = at.index.checked_add(1).ok_or(Fault::Overflow)?;
    let mut count = 0_usize;
    for index in first..table.node(at.key)?.entries {
        budget.charge_fuel(table.host, 1).await?;
        let mut pos = Position { index, ..at };
        let ModuleEntry::Attribute { key, value } = table.entry(pos)? else {
            break;
        };
        while pos.index > first {
            let prev = Position {
                index: pos.index.checked_sub(1).ok_or(Fault::InvalidState)?,
                ..at
            };
            let item = table.row(prev)?.attribute.ok_or(Fault::InvalidState)?;
            if table
                .compare(budget, at.name(key), at.name(item.0))
                .await?
                .is_gt()
            {
                break;
            }
            table.declaration_mut(pos)?.attribute = Some(item);
            pos = prev;
        }
        table.declaration_mut(pos)?.attribute = Some((key, value));
        count = count.checked_add(1).ok_or(Fault::Overflow)?;
    }
    table.declaration_mut(at)?.attributes = count;
    Ok(())
}

/// Resolve every explicit reference before publishing any module state.
/// Ambiguity from a star alone is allowed until the name is requested.
/// Each import can search the entire graph, so even an individual lookup
/// must park at its current row or UTF-16 unit when credit runs out.
pub async fn validate<H, B>(
    table: &mut Table<'_, H, B>,
    budget: &mut Budget,
    first: ModuleKey,
) -> Result<(), LinkError<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    table.check_payer(budget)?;
    let mut next = Some(first);
    while let Some(key) = next {
        budget.charge_fuel(table.host, 1).await?;
        next = table.node(key)?.next;
        // next_entry associated each following import or re-export with
        // the most recent request. Keep that operand, not the target key:
        // distinct specifiers can resolve to the same target.
        let mut request = None;
        for index in 0..table.node(key)?.entries {
            budget.charge_fuel(table.host, 1).await?;
            let at = Position { key, index };
            let entry = table.entry(at)?;
            if let ModuleEntry::Request { specifier } = entry {
                request = Some(specifier);
            }
            if let ModuleEntry::ImportNamespace { .. } = entry {
                let target = table.target(at)?;
                table.declaration_mut(at)?.binding = Some(Binding::Namespace(target));
            }
            if let ModuleEntry::Import { imported, .. } | ModuleEntry::ExportFrom { imported, .. } =
                entry
            {
                let target = table.target(at)?;
                let resolved = pin!(table.resolve(budget, target, at.name(imported))).await?;
                let reason = match resolved {
                    Resolution::Binding(binding) => {
                        if matches!(entry, ModuleEntry::Import { .. }) {
                            table.declaration_mut(at)?.binding = Some(binding);
                        }
                        continue;
                    }
                    Resolution::Missing => LinkReason::MissingExport(imported),
                    Resolution::Ambiguous => LinkReason::AmbiguousExport(imported),
                };
                return Err(LinkError::Guest(LinkFailure::Dependency {
                    referrer: key,
                    specifier: request.ok_or(Fault::InvalidState)?,
                    reason,
                }));
            }
        }
    }
    Ok(())
}

async fn insert_name<H, B>(
    table: &mut Table<'_, H, B>,
    budget: &mut Budget,
    first: &mut Option<Position>,
    position: Position,
    name: Name,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let mut previous = None;
    let mut next = *first;
    while let Some(at) = next {
        let other = table.exported(at)?.ok_or(Fault::InvalidState)?;
        match table.compare(budget, name, other).await? {
            Ordering::Equal => return Ok(()),
            Ordering::Greater => break,
            Ordering::Less => {
                previous = Some(at);
                next = table.row(at)?.next_name;
            }
        }
    }
    table.declaration_mut(position)?.next_name = next;
    if let Some(prior) = previous {
        table.declaration_mut(prior)?.next_name = Some(position);
    } else {
        *first = Some(position);
    }
    Ok(())
}

async fn explicit<H, B>(
    table: &Table<'_, H, B>,
    budget: &mut Budget,
    key: ModuleKey,
    name: Name,
) -> Result<Option<Export>, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    for index in 0..table.node(key)?.entries {
        budget.charge_fuel(table.host, 1).await?;
        let at = Position { key, index };
        let entry = table.entry(at)?;
        let Some(exported) = table.exported(at)? else {
            continue;
        };
        if table.compare(budget, name, exported).await?.is_eq() {
            if let ModuleEntry::Export { local, .. } = entry {
                return Ok(Some(
                    pin!(local_export(table, budget, at.name(local))).await?,
                ));
            }
            if matches!(entry, ModuleEntry::ExportNamespace { .. }) {
                return Ok(Some(Export::Direct(Binding::Namespace(table.target(at)?))));
            }
            return Ok(Some(Export::Redirect(at)));
        }
    }
    Ok(None)
}

/// Re-exporting an import resolves to its origin, including a namespace.
/// Choose the first declaration for repeated var bindings so the same local
/// reached through several aliases always has one canonical identity.
async fn local_export<H, B>(
    table: &Table<'_, H, B>,
    budget: &mut Budget,
    local: Name,
) -> Result<Export, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let key = local.key;
    for index in 0..table.node(key)?.entries {
        budget.charge_fuel(table.host, 1).await?;
        let at = Position { key, index };
        let entry = table.entry(at)?;
        let (ModuleEntry::Import { local: name, .. }
        | ModuleEntry::ImportNamespace { local: name }
        | ModuleEntry::Binding { name, .. }
        | ModuleEntry::Function { name, .. }) = entry
        else {
            continue;
        };
        let declared = at.name(name);
        if table.compare(budget, declared, local).await?.is_eq() {
            if matches!(entry, ModuleEntry::Import { .. }) {
                return Ok(Export::Redirect(at));
            }
            if matches!(entry, ModuleEntry::ImportNamespace { .. }) {
                return Ok(Export::Direct(Binding::Namespace(table.target(at)?)));
            }
            return Ok(Export::Direct(Binding::Local(declared)));
        }
    }
    Err(Fault::InvalidState)
}
