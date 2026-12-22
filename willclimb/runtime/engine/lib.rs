//! Wasm store and inter-module links. A task borrows validated code from
//! its embedder, retains state between calls, and owns the store across awaits.
#![no_std]
#![forbid(unsafe_code)]

#[expect(
    clippy::inline_modules,
    reason = "segment lengths depend on initialization order"
)]
mod retirement {
    use super::{
        Error, Host, Input, IntegerSite, Mode, ScalarInitializer, SnapshotError, SnapshotReader,
        Store, Value, ValueSource, View, address, extent, mul,
    };
    use willclimb_snapshot::Segment;
    use willclimb_types::{Data, Element};

    /// Imports precede initialization and linked blocks can only grow.
    /// Retain the strongest declaration seen so far, in storage cells.
    pub struct Minimum<K> {
        cells: usize,
        kind: core::marker::PhantomData<K>,
    }

    impl<K: super::StoreKind> Minimum<K> {
        pub(super) fn new(bounds: super::Bounds<K>) -> Result<Self, Error> {
            Ok(Self {
                cells: mul(extent(bounds.minimum())?, K::UNIT)?,
                kind: core::marker::PhantomData,
            })
        }

        pub(super) fn import(&mut self, bounds: super::Bounds<K>) -> Result<(), Error> {
            self.cells = self.cells.max(Self::new(bounds)?.cells);
            Ok(())
        }
    }

    impl Minimum<super::MemoryPages> {
        // If an earlier import required the only growth, all of the saved
        // extent was available before this initializer could have trapped.
        fn at_link<H>(memory: &super::linear::Memory<'_, H>) -> Result<usize, Error>
        where
            H: Host,
        {
            let linked = memory.minimum().cells;
            if linked == Self::new(memory.bounds())?.cells {
                return Ok(linked);
            }
            if memory.epoch() == 1 {
                return Ok(memory.byte_length());
            }
            // A retained mirror witnessed the full extent at its epoch.
            // Consecutive epochs exclude intermediate lengths.
            if let Some((mirror, _)) = memory.binding() {
                if mirror.len < linked && mirror.epoch.checked_add(1) == Some(memory.epoch()) {
                    return Ok(memory.byte_length());
                }
                if mirror.epoch == 1 {
                    return Ok(linked.max(mirror.len));
                }
            }
            Ok(linked)
        }
    }

    // Only the original row may carry a proof. Its owner already gives
    // the source index, leaving that word free for the first failing site.
    #[derive(Clone, Copy)]
    pub struct Origin(Source);

    #[derive(Clone, Copy)]
    enum Source {
        Plain(usize),
        Catalog(usize, usize),
        Failed(usize, TrapThrough),
        CatalogFailed(usize, usize),
        // A short segment index shares the discriminant word so that
        // both the full catalog ID and the exact threshold fit.
        CatalogBound(u16, usize, TrapThrough),
    }

    const _: [(); size_of::<Origin>()] = [(); size_of::<(usize, Option<usize>)>()];

    impl Origin {
        pub(super) const fn new(first: usize, catalog: Option<usize>) -> Self {
            Self(match catalog {
                Some(id) => Source::Catalog(first, id),
                None => Source::Plain(first),
            })
        }

        pub(super) const fn catalog_id(self) -> Option<usize> {
            match self.0 {
                Source::Catalog(_, id)
                | Source::CatalogFailed(_, id)
                | Source::CatalogBound(_, id, _) => Some(id),
                Source::Plain(_) | Source::Failed(..) => None,
            }
        }

        pub(super) const fn source(self, owner: usize) -> usize {
            match self.0 {
                Source::Plain(first) | Source::Catalog(first, _) => first,
                Source::Failed(..) | Source::CatalogFailed(_, _) | Source::CatalogBound(..) => {
                    owner
                }
            }
        }
    }

    pub struct Failure<'a> {
        first: usize,
        bytes: &'a [u8],
        position: usize,
        through: TrapThrough,
    }

    impl Failure<'_> {
        pub(super) const fn first(&self) -> usize {
            self.first
        }

        pub(super) fn remember(self, row: &mut super::Linked<'_>) -> Result<(), Error> {
            if row.source() != row.owner || !core::ptr::eq(row.view.bytes, self.bytes) {
                return Err(Error::InvalidState);
            }
            row.image = Origin(match row.image.catalog_id() {
                None => Source::Failed(self.position, self.through),
                Some(id) => match u16::try_from(self.position) {
                    Ok(at) => Source::CatalogBound(at, id, self.through),
                    Err(_) => Source::CatalogFailed(self.position, id),
                },
            });
            Ok(())
        }
    }

    // A second site or distinct immutable inputs can justify another trap.
    // Keep that proof and its own input authority only for this restore.
    pub struct Alternate {
        first: usize,
        inputs: usize,
        position: usize,
        through: TrapThrough,
    }

    enum Survivor<'a> {
        Element(&'a [Element]),
        Data(&'a [Data]),
    }

    impl Survivor<'_> {
        // Stop at the first possible trap. Later offsets may need more
        // operand slots than the instance ever reserved.
        fn verify<H>(
            self,
            owner: usize,
            view: &View<'_>,
            store: &mut Store<'_, H>,
            alternate: &mut Option<Alternate>,
        ) -> Result<(), SnapshotError>
        where
            H: Host,
        {
            let (elements, data): (_, &[Data]) = match self {
                Self::Element(prefix) => (prefix, &[]),
                Self::Data(prefix) => (view.elements, prefix),
            };
            let (current, original) = store.registry()?.pair(owner)?;
            if original.source() != original.owner
                || !core::ptr::eq(view.bytes, current.view.bytes)
                || !core::ptr::eq(view.bytes, original.view.bytes)
            {
                return Err(Error::InvalidState.into());
            }
            let first = original.owner;
            // Local blocks always start at their declared minima. Reuse
            // the original walk only when the offsets also agree. Another
            // import of the same block can have a different linked minimum.
            let same = first == owner
                || current.shares_integers()
                || view.globals.first().is_none_or(|g| g.init().is_some());
            let cached = match original.image.0 {
                Source::Failed(at, through) => Some((at, Some(through))),
                Source::CatalogBound(at, _, through) => Some((usize::from(at), Some(through))),
                Source::CatalogFailed(at, _) => Some((at, None)),
                Source::Plain(_) | Source::Catalog(..) => None,
            };
            let site = |at: usize| {
                if let Some(e) = elements.get(at) {
                    Some(Segment::Element(e))
                } else {
                    at.checked_sub(elements.len())
                        .and_then(|i| data.get(i))
                        .map(Segment::Data)
                }
            };
            let prefix = elements
                .iter()
                .map(Segment::Element)
                .chain(data.iter().map(Segment::Data));
            // Each active site in the admitted prefix runs by the first
            // survivor unless an earlier one traps. Any oversized payload
            // therefore proves a trap without replaying changed offsets.
            // Do not cache this lower bound as an exact threshold.
            if !same || cached.is_some() {
                for segment in prefix.clone() {
                    if let Some(active) = Active::link(store, owner, view, &segment)?
                        && active.len > active.bound
                    {
                        return Ok(());
                    }
                }
            }
            let mut fits = None;
            if let Some((at, through)) = cached
                && let Some(site) = site(at)
                && let Some(active) = Active::link(store, owner, view, &site)?
                && (same
                    || store.same_integer_inputs(
                        owner,
                        first,
                        view.bytes,
                        active.target.offset(),
                        active.target.inputs(),
                    )?)
            {
                if through.map_or(active.declared, |limit| limit.0) >= active.bound {
                    return Ok(());
                }
                fits = through.map(|_| at);
            }
            if let Some(last) = alternate
                && last.first == first
                && let Some(segment) = site(last.position)
                && let Some(active) = Active::link(store, owner, view, &segment)?
                && active.bound <= last.through.0
            {
                let (inputs, source) = store.registry()?.pair(last.inputs)?;
                if source.owner != first || !core::ptr::eq(inputs.view.bytes, view.bytes) {
                    return Err(Error::InvalidState.into());
                }
                if store.same_integer_inputs(
                    owner,
                    last.inputs,
                    view.bytes,
                    active.target.offset(),
                    active.target.inputs(),
                )? {
                    return Ok(());
                }
            }
            // Only the first verified walk with the source's inputs can
            // spend the binary's original allowance. Charge later walks.
            let mut shared = same;
            if !shared && cached.is_none() {
                shared = true;
                let modes = elements
                    .iter()
                    .map(Element::mode)
                    .chain(data.iter().map(|d| d.mode));
                for mode in modes {
                    if let Mode::Active(target) = mode
                        && !store.same_integer_inputs(
                            owner,
                            first,
                            view.bytes,
                            target.offset(),
                            target.inputs(),
                        )?
                    {
                        shared = false;
                        break;
                    }
                }
            }
            let operands = if shared && cached.is_none() {
                first
            } else {
                owner
            };
            let end = super::add(elements.len(), data.len())?;
            for (position, segment) in (0..end).zip(prefix) {
                let Some(active) = Active::link(store, owner, view, &segment)? else {
                    continue;
                };
                // An exact cached threshold below this bound proves a fit.
                if fits == Some(position) {
                    continue;
                }
                if let Some(through) = active.failure(store, operands, view.bytes)? {
                    // Equality at the cached site proves nothing about
                    // a later offset reached through a larger import.
                    if operands == first
                        || same
                        || store.same_integer_inputs(
                            owner,
                            first,
                            view.bytes,
                            active.target.offset(),
                            active.target.inputs(),
                        )?
                    {
                        let failure = Failure {
                            first,
                            bytes: view.bytes,
                            position,
                            through,
                        };
                        store.modules.remember(&store.task, failure)?;
                        if let Some((previous, Some(through))) = cached
                            && previous != position
                        {
                            *alternate = Some(Alternate {
                                first,
                                inputs: first,
                                position: previous,
                                through,
                            });
                        }
                    } else {
                        *alternate = Some(Alternate {
                            first,
                            inputs: owner,
                            position,
                            through,
                        });
                    }
                    return Ok(());
                }
            }
            Err(SnapshotError::Identity)
        }
    }

    // Inclusive last extent at which the active segment could have trapped.
    // A verified failure always covers at least the site's declared minimum.
    #[derive(Clone, Copy)]
    struct TrapThrough(usize);

    struct Active {
        target: willclimb_types::SegmentTarget,
        len: usize,
        bound: usize,
        declared: usize,
    }

    impl Active {
        fn link<H>(
            store: &Store<'_, H>,
            owner: usize,
            view: &View<'_>,
            site: &Segment<'_>,
        ) -> Result<Option<Self>, Error>
        where
            H: Host,
        {
            Ok(Some(match site {
                Segment::Element(e) => {
                    let Mode::Active(target) = e.mode() else {
                        return Ok(None);
                    };
                    let index = target.index();
                    let addr = store.addr(owner, super::Item::Table(index))?;
                    Self {
                        target,
                        len: e.items.len,
                        bound: store.table_row(addr)?.minimum().cells,
                        declared: Minimum::new(super::get(view.tables, index)?.bounds)?.cells,
                    }
                }
                Segment::Data(d) => {
                    let Mode::Active(target) = d.mode else {
                        return Ok(None);
                    };
                    let index = target.index();
                    let addr = store.addr(owner, super::Item::Memory(index))?;
                    Self {
                        target,
                        len: d.bytes.len,
                        bound: Minimum::at_link(store.memory_row(addr)?)?,
                        declared: Minimum::new(super::get(view.memories, index)?.bounds())?.cells,
                    }
                }
            }))
        }

        fn failure<H>(
            &self,
            store: &mut Store<'_, H>,
            owner: usize,
            bytes: &[u8],
        ) -> Result<Option<TrapThrough>, Error>
        where
            H: Host,
        {
            let offset = self.target.offset();
            let value = match store.initializer_source(owner, bytes, offset)? {
                ValueSource::Fixed(v) => v,
                ValueSource::Saved => store.integer_expression(owner, bytes, offset)?.value(),
                ValueSource::HostGlobal { .. } => return Err(Error::InvalidState),
            };
            let end = address(value)
                .ok()
                .and_then(|start| start.checked_add(self.len));
            Ok(match end {
                Some(end) if end <= self.bound => None,
                Some(end) => Some(TrapThrough(end.checked_sub(1).ok_or(Error::InvalidState)?)),
                None => Some(TrapThrough(usize::MAX)),
            })
        }
    }

    /// Elements initialize before data, but data records arrive first.
    /// The first live non-passive segment requires a trap in its prefix.
    pub fn read<H>(
        owner: usize,
        view: &View<'_>,
        store: &mut Store<'_, H>,
        input: &mut Input<'_, H, impl SnapshotReader>,
        alternate: &mut Option<Alternate>,
    ) -> Result<(), SnapshotError>
    where
        H: Host,
    {
        let mut live = None;
        for (i, d) in willclimb_types::indexed(view.data) {
            let dropped = input.dropped(Segment::Data(d))?;
            if !dropped && matches!(d.mode, Mode::Active(_)) && live.is_none() {
                live = Some(Survivor::Data(
                    view.data.get(..=i).ok_or(Error::InvalidState)?,
                ));
            }
            store.data.publish_data(&mut store.task, dropped)?;
        }
        for (i, e) in willclimb_types::indexed(view.elements) {
            let dropped = input.dropped(Segment::Element(e))?;
            if !dropped
                && !matches!(e.mode(), Mode::Passive)
                && !matches!(live, Some(Survivor::Element(_)))
            {
                live = Some(Survivor::Element(
                    view.elements.get(..=i).ok_or(Error::InvalidState)?,
                ));
            }
            store
                .elements
                .publish_element(&mut store.task, store.items.count(), dropped)?;
            for (j, &init) in willclimb_types::indexed(view.items(e.items).map_err(Error::from)?) {
                let source = match (
                    store.element_source(owner, view.bytes, init)?,
                    init.scalar_initializer(),
                ) {
                    (ValueSource::Saved, Some(ScalarInitializer::Integer(inputs))) => {
                        ValueSource::Fixed(store.integer_initializer(
                            owner,
                            view,
                            IntegerSite::Element(i, j),
                            inputs,
                            init.offset(),
                        )?)
                    }
                    (
                        source @ (ValueSource::Fixed(_)
                        | ValueSource::HostGlobal { .. }
                        | ValueSource::Saved),
                        _,
                    ) => source,
                };
                let Value::Ref(reference) = source.admit(input.value()?)? else {
                    return Err(SnapshotError::Identity);
                };
                store.items.publish_reference(&mut store.task, reference)?;
            }
        }
        if let Some(prefix) = live {
            prefix.verify(owner, view, store, alternate)?;
        }
        Ok(())
    }
}

#[expect(
    clippy::inline_modules,
    reason = "a stored stack boundary belongs only to its issued callback slot"
)]
mod callbacks {
    use super::{
        Completion, Error, FuncAddr, Host, Interruptible, Pending, SUSPENSIONS, Store, Suspension,
    };

    #[derive(Clone, Copy)]
    pub struct Saved {
        stamp: climb_identity::Stamp,
        boundary: willclimb_stack::Boundary,
        resume: Resume,
    }

    // One issued position and one discriminant fit the original storage charge.
    const _: [(); willclimb_task::Issued::<Saved>::BYTES] = [(); size_of::<Suspended>()];

    impl Interruptible for Saved {
        type Request = (Resume, willclimb_stack::Boundary);
        type Ticket = Suspension;

        fn prepare(
            base: usize,
            (resume, boundary): Self::Request,
        ) -> Result<(Self, Suspension), Error> {
            let id = SUSPENSIONS.issue().ok_or(Error::Exhaustion)?;
            let saved = Self {
                stamp: id.stamp(),
                boundary,
                resume,
            };
            Ok((saved, Suspension { id, base }))
        }

        fn matches(&self, index: usize, ticket: &Suspension) -> bool {
            ticket.base == index && ticket.id.matches(&SUSPENSIONS, self.stamp)
        }
    }

    #[derive(Clone, Copy)]
    pub enum Resume {
        ReturnCall(FuncAddr, usize),
        ReturnNotify(u32, usize),
        StartCall(FuncAddr, usize),
        StartNotify(u32, usize),
    }

    /// Decode a saved operation only while the stack still contains its
    /// entire caller. Keep the ticket, window and continuation inseparable.
    pub struct Suspended {
        operation: Pending,
        completion: Completion,
        stamp: climb_identity::Stamp,
        boundary: willclimb_stack::Boundary,
    }

    impl Suspended {
        pub(super) const fn operation(&self) -> Pending {
            self.operation
        }

        pub(super) const fn finish(self) -> Completion {
            self.completion
        }

        pub(super) const fn boundary(&self) -> willclimb_stack::Boundary {
            self.boundary
        }

        pub(super) fn matches(&self, ticket: &Suspension) -> bool {
            ticket.id.matches(&SUSPENSIONS, self.stamp)
        }
    }

    impl<H: Host> Store<'_, H> {
        pub(super) async fn save_call(
            &mut self,
            operation: Pending,
            completion: Completion,
            boundary: willclimb_stack::Boundary,
        ) -> Result<Suspension, Error> {
            let resume = match (operation, completion) {
                (Pending::Call(f), Completion::Return(n)) => Resume::ReturnCall(f, n),
                (Pending::Notify(k), Completion::Return(n)) => Resume::ReturnNotify(k, n),
                (Pending::Call(f), Completion::Instance(i)) => Resume::StartCall(f, i),
                (Pending::Notify(k), Completion::Instance(i)) => Resume::StartNotify(k, i),
            };
            self.suspended
                .issue(&mut self.task, (resume, boundary))
                .await
        }

        pub(super) fn innermost(&self) -> Result<Option<Suspended>, Error> {
            let Some(saved) = self.suspended.last(&self.task)? else {
                return Ok(None);
            };
            // Replacement can truncate operands before a retiring host
            // allocation unwinds. Only abandon may discard that caller.
            if !self.stack.boundary().contains(saved.boundary) {
                return Err(Error::InvalidState);
            }
            let (operation, completion) = match saved.resume {
                Resume::ReturnCall(f, n) => (Pending::Call(f), Completion::Return(n)),
                Resume::ReturnNotify(k, n) => (Pending::Notify(k), Completion::Return(n)),
                Resume::StartCall(f, i) => (Pending::Call(f), Completion::Instance(i)),
                Resume::StartNotify(k, i) => (Pending::Notify(k), Completion::Instance(i)),
            };
            Ok(Some(Suspended {
                operation,
                completion,
                stamp: saved.stamp,
                boundary: saved.boundary,
            }))
        }
    }
}

#[expect(
    clippy::inline_modules,
    reason = "only a store may issue its instances and grants"
)]
mod handles {
    use super::{
        Binding, Error, Extern, FuncAddr, GlobalAddr, Host, Item, MemoryAddr, Store, TableAddr,
        TagId,
    };

    /// A named function exported by one store. Reacquire after restore.
    pub type CallEntry = Entry<FuncAddr>;

    /// A named tag for constructing exceptions. Reacquire after restore.
    pub type TagEntry = Entry<TagId>;

    /// A named memory. Reacquire after restore.
    pub type MemoryEntry = Entry<MemoryAddr>;

    /// A named global. Reacquire after restore.
    pub type GlobalEntry = Entry<GlobalAddr>;

    /// A named table. Reacquire after restore.
    pub type TableEntry = Entry<TableAddr>;

    #[derive(Clone, Copy, Eq, PartialEq)]
    pub struct Entry<A> {
        store: climb_identity::Identity,
        address: A,
    }

    impl<A: core::fmt::Debug> core::fmt::Debug for Entry<A> {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_tuple("Entry").field(&self.address).finish()
        }
    }

    impl CallEntry {
        /// A function reference can outlive the borrow that selected this export.
        pub fn value(self) -> super::HostValue {
            willclimb_task::function(self.store, self.address)
        }
    }

    impl GlobalEntry {
        /// Local address for persistence, not a handle for another store.
        pub const fn address(self) -> GlobalAddr {
            self.address
        }
    }

    impl TableEntry {
        /// Local address for persistence, not a handle for another store.
        pub const fn address(self) -> TableAddr {
            self.address
        }
    }

    /// A missing name permits fallback. A failed lookup never does.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum ExportError {
        Missing,
        WrongKind,
        Runtime(Error),
    }

    impl From<ExportError> for Error {
        fn from(error: ExportError) -> Self {
            match error {
                ExportError::Missing | ExportError::WrongKind => Self::Argument,
                ExportError::Runtime(error) => error,
            }
        }
    }

    /// Only absence can select another provider through optional lookup.
    /// A present result must be handled before a grant is usable.
    /// Forwarded exceptions must come from the store receiving the import.
    /// A foreign exception fails the link with `Error::Argument`.
    pub type ImportResolution<'link> = Option<Result<ImportGrant<'link>, Error>>;

    /// A host import decision bound to the issuing store.
    #[derive(Clone, Copy)]
    pub struct ImportGrant<'link> {
        scope: core::marker::PhantomData<&'link ()>,
        store: climb_identity::Identity,
        binding: Source,
    }

    #[derive(Clone, Copy)]
    pub enum Source {
        Granted(Binding),
        HostAlias(FuncAddr, u32),
    }

    /// A published instance in one store. After restore, ask the new store
    /// for its handle using the saved index. Raw addresses and reference
    /// values still belong to the host's selected store.
    #[derive(Clone, Copy, Eq, PartialEq)]
    pub struct Instance {
        store: climb_identity::Identity,
        index: usize,
    }

    impl Instance {
        pub const fn index(self) -> usize {
            self.index
        }
    }

    impl core::fmt::Debug for Instance {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str("Instance { .. }")
        }
    }

    impl<'a, H: Host> Store<'a, H> {
        /// Resolve a callable export without losing its store of origin.
        pub fn entry(&self, instance: Instance, name: &str) -> Result<CallEntry, ExportError> {
            self.named(instance, name, super::Extern::func)
        }

        /// Resolve a tag export without losing its store of origin.
        pub fn tag_entry(&self, instance: Instance, name: &str) -> Result<TagEntry, ExportError> {
            self.named(instance, name, super::Extern::tag)
        }

        /// Resolve a memory export without losing its store of origin.
        pub fn memory_entry(
            &self,
            instance: Instance,
            name: &str,
        ) -> Result<MemoryEntry, ExportError> {
            self.named(instance, name, super::Extern::memory)
        }

        /// Instantiate a one-global module using a host-supplied initial value.
        /// Its module defines the type and participates in ordinary persistence.
        /// Export the global to reacquire its entry after restoring a checkpoint.
        pub async fn new_global(
            &mut self,
            module: &'a super::Module<H>,
            value: super::HostValue,
        ) -> Result<GlobalEntry, Error> {
            self.check()?;
            let store = self.identity.ok_or(Error::Exhaustion)?;
            let value = willclimb_task::resolve(store, value)?;
            let address = self.admit(module)?.global(value).await?;
            Ok(GlobalEntry { store, address })
        }

        /// Resolve a global export without losing its store of origin.
        pub fn global_entry(
            &self,
            instance: Instance,
            name: &str,
        ) -> Result<GlobalEntry, ExportError> {
            self.named(instance, name, super::Extern::global)
        }

        /// Resolve a table export without losing its store of origin.
        pub fn table_entry(
            &self,
            instance: Instance,
            name: &str,
        ) -> Result<TableEntry, ExportError> {
            self.named(instance, name, super::Extern::table)
        }

        fn named<A>(
            &self,
            instance: Instance,
            name: &str,
            kind: impl FnOnce(super::Extern) -> Option<A>,
        ) -> Result<Entry<A>, ExportError> {
            let address = kind(self.export(instance, name)?).ok_or(ExportError::WrongKind)?;
            Ok(Entry {
                store: instance.store,
                address,
            })
        }

        pub(super) fn select<A>(&self, entry: Entry<A>) -> Result<A, Error> {
            if Some(entry.store) != self.identity {
                return Err(Error::Argument);
            }
            Ok(entry.address)
        }

        /// Grant one named export. The grant can be cached across links
        /// in this store. Restore requires a new grant in the new store.
        pub fn grant_export(&self, instance: Instance, name: &str) -> ImportResolution<'static> {
            let export = self
                .resolve_export(instance, Selector::Name(name))
                .transpose()?;
            Some(
                export
                    .and_then(|address| self.issue_grant(Source::Granted(Binding::Store(address)))),
            )
        }

        /// Grant a global, including one created without a named export.
        pub fn grant_global(&self, entry: GlobalEntry) -> ImportResolution<'static> {
            Some(self.select(entry).and_then(|address| {
                self.issue_grant(Source::Granted(Binding::Store(super::Extern::Global(
                    address,
                ))))
            }))
        }

        /// Grant a new host function under the import's declared type.
        pub fn grant_host(&self, key: u32) -> ImportResolution<'_> {
            Some(self.issue_grant(Source::Granted(Binding::Host(key))))
        }

        /// Reuse a host function, including one staged earlier in this link.
        /// Linking requires both the authorized host key and a compatible type.
        /// The borrow keeps provisional grants from outliving a failed link.
        pub fn grant_host_alias(&self, address: FuncAddr, key: u32) -> ImportResolution<'_> {
            Some(self.issue_grant(Source::HostAlias(address, key)))
        }

        fn issue_grant(&self, binding: Source) -> Result<ImportGrant<'static>, Error> {
            self.task.check()?;
            Ok(ImportGrant {
                scope: core::marker::PhantomData,
                store: self.identity.ok_or(Error::Exhaustion)?,
                binding,
            })
        }

        pub(super) fn granted(&self, grant: ImportGrant<'_>) -> Option<Source> {
            (Some(grant.store) == self.identity).then_some(grant.binding)
        }

        pub(super) fn handle(&self, index: usize) -> Result<Instance, Error> {
            if index >= self.published {
                return Err(Error::Argument);
            }
            Ok(Instance {
                store: self.identity.ok_or(Error::Exhaustion)?,
                index,
            })
        }

        pub fn export(&self, instance: Instance, name: &str) -> Result<Extern, ExportError> {
            self.resolve_export(instance, Selector::Name(name))
                .map_err(ExportError::Runtime)?
                .ok_or(ExportError::Missing)
        }

        /// Preserve a failed host loan or cancellation across the adapter boundary.
        pub fn export_at(&self, instance: Instance, index: usize) -> Result<Extern, Error> {
            self.resolve_export(instance, Selector::Index(index))?
                .ok_or(Error::Argument)
        }

        fn resolve_export(
            &self,
            instance: Instance,
            selector: Selector<'_>,
        ) -> Result<Option<Extern>, Error> {
            // Import resolution may inspect earlier published exports during
            // registration, before the provisional row is ready for reentry.
            if self.identity != Some(instance.store) || instance.index >= self.published {
                return Err(Error::Argument);
            }
            self.task.check()?;
            let row = self.modules.at(instance.index);
            // The next host loan could clear a stop raised by this one.
            self.task.check()?;
            let row = row?;
            let view = &row.view;
            let export = match selector {
                Selector::Name(name) => {
                    let mut found = None;
                    for export in view.exports {
                        if view.name(export.name)? == name {
                            found = Some(export);
                            break;
                        }
                    }
                    found
                }
                Selector::Index(index) => view.exports.get(index),
            };
            let Some(export) = export else {
                self.task.check()?;
                return Ok(None);
            };
            let item = export.item;
            let addr = self.addresses.get(&self.task, row.slot(item)?)?;
            Ok(Some(match item {
                Item::Func(_) => Extern::Func(FuncAddr(addr)),
                Item::Global(_) => Extern::Global(GlobalAddr(addr)),
                Item::Memory(_) => Extern::Memory(MemoryAddr(addr)),
                Item::Table(_) => Extern::Table(TableAddr(addr)),
                Item::Tag(_) => Extern::Tag(TagId(addr)),
            }))
        }
    }

    #[derive(Clone, Copy)]
    enum Selector<'a> {
        Name(&'a str),
        Index(usize),
    }

    /// Publish names and addresses from the same linked instance, even if
    /// a start function returned through a reentrant JavaScript callback.
    pub struct BridgeExports<'a> {
        instance: Instance,
        bytes: &'a [u8],
        exports: &'a [willclimb_types::Export],
    }

    impl<'a> BridgeExports<'a> {
        pub fn new<H>(
            store: &Store<'a, H>,
            instance: Instance,
            catalog: usize,
        ) -> Result<Self, Error>
        where
            H: Host,
        {
            store.check()?;
            if store.handle(instance.index)? != instance {
                return Err(Error::Argument);
            }
            let row = store.module_row(instance.index)?;
            if row.image.catalog_id() != Some(catalog) {
                return Err(Error::InvalidState);
            }
            Ok(Self {
                instance,
                bytes: row.view.bytes,
                exports: row.view.exports,
            })
        }

        pub const fn count(&self) -> usize {
            self.exports.len()
        }

        pub async fn read<H>(
            &self,
            store: &mut Store<'_, H>,
            index: usize,
        ) -> Result<(&'a str, Extern), Error>
        where
            H: Host,
        {
            let address = store.export_at(self.instance, index)?;
            let export = self.exports.get(index).ok_or(Error::Argument)?;
            let name = export.name.slice(self.bytes)?;
            store
                .charge(u64::try_from(name.len()).map_err(|_| Error::Overflow)?)
                .await?;
            let key = core::str::from_utf8(name).map_err(|_| super::ParseError::Malformed)?;
            Ok((key, address))
        }
    }

    /// Adapter storage belongs to one store even when several share a host.
    /// Import exposes the fresh payer only after verifying the saved store.
    pub struct BridgePayer(climb_identity::Stamp);

    impl BridgePayer {
        pub(super) fn open<H>(task: super::Task<'_, H>) -> Result<(Store<'_, H>, Self), Error>
        where
            H: Host,
        {
            let store = Store::open(task)?;
            let payer = Self(store.identity.ok_or(Error::Exhaustion)?.stamp());
            Ok((store, payer))
        }

        pub fn check<H>(&self, store: &Store<'_, H>) -> Result<(), Error>
        where
            H: Host,
        {
            if store
                .identity
                .is_some_and(|id| id.matches(&super::STORES, self.0))
            {
                Ok(())
            } else {
                Err(Error::InvalidState)
            }
        }
    }

    /// The authorized JS adapter supplies indices in its own store.
    fn local_entry<H, A>(
        store: &Store<'_, H>,
        address: A,
        published: bool,
    ) -> Result<Entry<A>, Error>
    where
        H: Host,
    {
        store.check()?;
        if !published {
            return Err(Error::Argument);
        }
        Ok(Entry {
            store: store.identity.ok_or(Error::Exhaustion)?,
            address,
        })
    }

    pub fn bridge_tag<H>(store: &Store<'_, H>, address: TagId) -> Result<TagEntry, Error>
    where
        H: Host,
    {
        local_entry(store, address, store.granted_tag(address)?.is_some())
    }

    pub fn bridge_memory<H>(store: &Store<'_, H>, address: MemoryAddr) -> Result<MemoryEntry, Error>
    where
        H: Host,
    {
        local_entry(store, address, store.granted_memory(address.0)?.is_some())
    }

    pub fn bridge_global<H>(store: &Store<'_, H>, address: GlobalAddr) -> Result<GlobalEntry, Error>
    where
        H: Host,
    {
        local_entry(store, address, store.granted_global(address.0)?.is_some())
    }

    pub fn bridge_table<H>(store: &Store<'_, H>, address: TableAddr) -> Result<TableEntry, Error>
    where
        H: Host,
    {
        local_entry(store, address, store.granted_table(address.0)?.is_some())
    }
}

// Only this module may pair the backing storage with its write log.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod linear {
    use super::SyncDirection;
    use super::{
        Block, BlockAccess, Error, Growth, Host, List, MemoryAddr, MemoryBounds, Task, Writes,
        grow, transfer,
    };
    use climb_buffer_bytes::{Pairing, Publication};
    use climb_mirror::{MemoryId, MirrorId, MirrorPayer, MirrorTransfer};
    use willclimb_memory::Modified;
    use willclimb_snapshot::MirrorBinding;
    use willclimb_snapshot::{InitialEpoch, Input, SnapshotError, SnapshotReader};
    use willclimb_task::BlockOwner;

    // A host cache can change peers. A bound JS block has exclusive
    // access to the pending writes until successful private growth.
    enum Peer {
        Host(Pairing),
        Bound {
            extent: core::num::NonZeroUsize,
            id: climb_mirror::MirrorId,
            epoch: usize,
        },
    }

    // A mirror covers whole pages. Its length plus one leaves zero for
    // host pairing and frees one word for the minimum without a new charge.
    const _: [(); size_of::<Option<MirrorBinding>>()] =
        [(); size_of::<Peer>() + size_of::<usize>()];

    impl Peer {
        fn bound(binding: MirrorBinding) -> Result<Self, Error> {
            Ok(Self::Bound {
                extent: core::num::NonZeroUsize::MIN
                    .checked_add(binding.len)
                    .ok_or(Error::Overflow)?,
                id: binding.id,
                epoch: binding.epoch,
            })
        }

        const fn binding(&self) -> Option<MirrorBinding> {
            match self {
                Self::Host(_) => None,
                Self::Bound { extent, id, epoch } => Some(MirrorBinding {
                    id: *id,
                    epoch: *epoch,
                    len: extent.get().abs_diff(1),
                }),
            }
        }
    }

    /// Retain the declaration from the image whose export names this slot.
    pub struct Declaration<'a>(&'a willclimb_types::Memory);

    impl<'a> Declaration<'a> {
        pub(super) fn new(view: &super::View<'a>, slot: u32) -> Result<Self, Error> {
            let memory = view
                .memories
                .get(willclimb_types::size(slot)?)
                .ok_or(Error::InvalidState)?;
            memory.check_slot(slot)?;
            if let Some(witness) = memory.export()
                && view.exports.get(witness).ok_or(Error::InvalidState)?.item
                    != super::Item::Memory(slot)
            {
                return Err(Error::InvalidState);
            }
            Ok(Self(memory))
        }

        pub(super) const fn bounds(&self) -> MemoryBounds {
            self.0.bounds()
        }
    }

    pub struct Memories<'a, H: Host> {
        rows: List<H, Memory<'a, H>>,
        owner: Option<BlockOwner>,
    }

    impl<'a, H: Host> Memories<'a, H> {
        pub(super) fn new(host: &H) -> Self {
            Self {
                rows: List::new(host),
                owner: None,
            }
        }
        pub(super) const fn capacity(&self) -> usize {
            self.rows.capacity()
        }
        pub(super) const fn count(&self) -> usize {
            self.rows.count()
        }
        pub(super) fn check(&self) -> Result<(), Error> {
            self.rows.read().map(|_| ())
        }
        pub(super) fn reserve(
            &mut self,
            task: &mut Task<'_, H>,
            capacity: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.rows.reserve(task, capacity)
        }
        pub(super) async fn allocate(
            &mut self,
            task: &mut Task<'_, H>,
            declaration: Declaration<'a>,
        ) -> Result<MemoryAddr, Error> {
            let len = super::mul(super::extent(declaration.bounds().minimum())?, super::PAGE)?;
            task.charge(len).await?;
            let bytes = Block::reserve(task, len).await?.fill(0)?;
            self.check()?;
            self.rows.room(task, 1).await?;
            self.put(declaration, bytes, InitialEpoch::NEW, task)
        }
        pub(super) async fn restore(
            &mut self,
            task: &mut Task<'_, H>,
            declaration: Declaration<'a>,
            input: &mut Input<'_, H, impl SnapshotReader>,
        ) -> Result<MemoryAddr, SnapshotError> {
            let saved = input.memory(task, declaration.bounds())?;
            let (epoch, bytes) = saved.restore().await?;
            Ok(self.put(declaration, bytes, epoch, task)?)
        }
        fn put(
            &mut self,
            declaration: Declaration<'a>,
            bytes: Block<H, u8>,
            epoch: InitialEpoch,
            task: &mut Task<'_, H>,
        ) -> Result<MemoryAddr, Error> {
            bytes.check_owner(*self.owner.get_or_insert(task.block_owner()?))?;
            let addr = MemoryAddr(self.count());
            let (epoch, saved) = epoch.into_parts();
            let (peer, modified) = match saved {
                None => (Peer::Host(Pairing::default()), Modified::default()),
                Some((binding, pending)) => (Peer::bound(binding)?, Modified::restored(pending)),
            };
            self.rows.insert_reserved(
                task,
                Memory {
                    modified,
                    minimum: super::retirement::Minimum::new(declaration.bounds())?,
                    epoch,
                    peer,
                    declaration,
                    bytes: bytes.publish(addr),
                },
            )?;
            self.at(addr.0)?;
            Ok(addr)
        }

        fn at(&self, i: usize) -> Result<&Memory<'a, H>, Error> {
            let row = self.rows.at(i)?;
            row.check(i, self.owner)?;
            Ok(row)
        }
        pub(super) fn import(
            &mut self,
            task: &Task<'_, H>,
            i: usize,
            bounds: MemoryBounds,
        ) -> Result<(), Error> {
            let row = self.rows.edit(task, i)?;
            row.check(i, self.owner)?;
            task.check()?;
            row.minimum.import(bounds)
        }

        fn edit<'b>(
            &'b mut self,
            task: &BlockAccess<'b, '_, H>,
            i: usize,
        ) -> Result<&'b mut Memory<'a, H>, Error> {
            self.edit_paired(task, (), i)
        }

        fn edit_paired<'b>(
            &'b mut self,
            task: &BlockAccess<'b, '_, H>,
            peer: impl MirrorPayer,
            i: usize,
        ) -> Result<&'b mut Memory<'a, H>, Error> {
            let row = self
                .rows
                .paired_rows(task, peer)?
                .get_mut(i)
                .ok_or(Error::InvalidState)?;
            row.check(i, self.owner)?;
            Ok(row)
        }
        pub(super) fn writes<'b>(
            &'b mut self,
            task: &BlockAccess<'b, '_, H>,
            i: usize,
        ) -> Result<Writes<'b, u8>, Error> {
            self.edit(task, i)?.writes(task)
        }
        pub(super) async fn grow(
            &mut self,
            i: usize,
            task: &mut Task<'_, H>,
            delta: usize,
        ) -> Result<Growth, Error> {
            let task = task.blocks();
            self.edit(&task, i)?.grow(task, delta).await
        }
        pub(super) async fn copy(
            &mut self,
            task: &mut Task<'_, H>,
            dst: (usize, usize),
            src: (usize, usize),
            n: usize,
        ) -> Result<(), Error> {
            let owner = self.owner;
            let task = task.blocks();
            let rows = self.rows.blocks(&task)?;
            for i in [dst.0, src.0] {
                rows.get(i).ok_or(Error::InvalidState)?.check(i, owner)?;
            }
            transfer(
                task,
                rows,
                Memory::writes,
                |m, task| m.bytes.source(task),
                dst,
                src,
                n,
            )
            .await
        }
    }

    pub struct Memory<'a, H: Host> {
        minimum: super::retirement::Minimum<super::MemoryPages>,
        modified: Modified,
        epoch: usize,
        peer: Peer,
        declaration: Declaration<'a>,
        bytes: Block<H, u8, MemoryAddr>,
    }

    impl<H: Host> Memory<'_, H> {
        pub(super) const fn minimum(&self) -> &super::retirement::Minimum<super::MemoryPages> {
            &self.minimum
        }

        fn check(&self, i: usize, owner: Option<BlockOwner>) -> Result<(), Error> {
            self.bytes.check_owner(owner.ok_or(Error::InvalidState)?)?;
            if self.bytes.address().0 != i {
                return Err(Error::InvalidState);
            }
            Ok(())
        }

        pub(super) const fn bounds(&self) -> MemoryBounds {
            self.declaration.bounds()
        }

        pub(super) const fn epoch(&self) -> usize {
            self.epoch
        }

        pub(super) fn binding(&self) -> Option<(MirrorBinding, core::ops::Range<usize>)> {
            self.peer
                .binding()
                .map(|binding| (binding, self.modified.range()))
        }

        pub(super) fn read<'b>(&'b self, task: &'b Task<'_, H>) -> Result<&'b [u8], Error> {
            self.bytes.read(task)
        }

        // Import matching and memory.size depend on the admitted extent,
        // not on a host borrow of the contents.
        pub(super) fn pages(&self) -> Result<usize, Error> {
            self.byte_length()
                .checked_div(super::PAGE)
                .ok_or(Error::InvalidState)
        }

        pub(super) const fn byte_length(&self) -> usize {
            self.bytes.count()
        }

        fn writes<'b>(
            &'b mut self,
            task: &BlockAccess<'b, '_, H>,
        ) -> Result<Writes<'b, u8>, Error> {
            Ok(Writes::memory(self.bytes.write(task)?, &mut self.modified))
        }

        async fn grow(
            &mut self,
            task: BlockAccess<'_, '_, H>,
            delta: usize,
        ) -> Result<Growth, Error> {
            let next = willclimb_task::Advance::new(&mut self.epoch)?;
            grow(
                task,
                &mut self.bytes,
                self.declaration.bounds(),
                delta,
                0,
                next,
            )
            .await
        }
    }

    /// Mirror numbers are local to the JavaScript heap. Only the adapter
    /// that checked the heap grant can pair a store entry with that heap.
    pub struct BridgeMemory<'a, 's, H: Host> {
        store: &'a mut super::Store<'s, H>,
        address: MemoryId,
    }

    impl<'a, 's, H: Host> BridgeMemory<'a, 's, H> {
        const fn transfer_error(error: climb_buffer_bytes::TransferError) -> Error {
            match error {
                climb_buffer_bytes::TransferError::Stopped => Error::Cancelled,
                climb_buffer_bytes::TransferError::Peer => Error::Argument,
                climb_buffer_bytes::TransferError::Capacity => Error::InvalidState,
            }
        }

        pub fn new(
            store: &'a mut super::Store<'s, H>,
            entry: super::MemoryEntry,
        ) -> Result<Self, Error> {
            let address =
                climb_mirror::memory_id(store.select(entry)?.0).ok_or(Error::InvalidState)?;
            Ok(Self { store, address })
        }

        /// Authorize a shared alias before the caller replaces its backing
        /// allocation. Only the latest view may be extended after growth.
        pub fn check_memory_alias(
            self,
            previous: Option<MirrorId>,
            len: usize,
        ) -> Result<MemoryId, Error> {
            let Self { store, address } = self;
            store.check()?;
            let addr = address.address();
            let memory = store.memory_row(addr)?;
            if !memory.bounds().shared()
                || memory.bytes.count() != len
                || memory.peer.binding().map(|m| m.id) != previous
                || memory
                    .peer
                    .binding()
                    .is_some_and(|m| m.epoch == memory.epoch)
            {
                return Err(Error::Argument);
            }
            Ok(address)
        }

        /// Only successful private growth permits the current mirror to detach.
        pub fn detach_memory_mirror<T>(
            self,
            id: MirrorId,
            release: impl for<'view> FnOnce(
                climb_mirror::ObsoleteMirror<'view>,
            )
                -> Result<climb_mirror::PreparedRetirement<'view, T>, Error>,
        ) -> Result<T, Error> {
            let Self { store, address } = self;
            store.check()?;
            let i = address.address();
            let task = store.task.blocks();
            let memory = store.memories.edit(&task, i)?;
            let mirror = memory.peer.binding().ok_or(Error::Argument)?;
            if memory.bounds().shared() || mirror.id != id || mirror.epoch == memory.epoch {
                return Err(Error::Argument);
            }
            let retirement = climb_mirror::retire(address, id, release)?;
            memory.peer = Peer::Host(Pairing::default());
            Ok(retirement)
        }

        /// Measure the view that would back a copy before charging for its bytes.
        pub fn extent(&self, mut peer: impl MirrorPayer) -> Result<(usize, bool), Error> {
            self.store.check()?;
            let task = &self.store.task;
            let row = task.inspect(&mut peer, || self.store.memories.at(self.address.address()))?;
            let bytes = row.bytes.read_paired(task, peer)?;
            Ok((bytes.len(), row.bounds().shared()))
        }

        pub async fn charge(&mut self, len: usize, peer: impl MirrorPayer) -> Result<(), Error> {
            self.store.check()?;
            self.store.task.charge_paired(len, peer).await
        }

        fn publish(
            self,
            mirror: climb_buffer_bytes::BoundMirror<'_, impl Copy, impl MirrorPayer>,
        ) -> Result<(), Error> {
            let Self { store, address } = self;
            let i = address.address();
            let shared = mirror.shared();
            let id = mirror.id();
            let len = mirror.byte_length();
            let admit = |memory: &Memory<'_, H>| {
                let (peer, pending) = memory.binding().ok_or(Error::Argument)?;
                if memory.bounds().shared() != shared
                    || peer.id != id
                    || peer.len != len
                    || (!shared && peer.epoch != memory.epoch)
                    || pending.start.min(len) < pending.end.min(len)
                {
                    return Err(Error::Argument);
                }
                Ok(())
            };
            match climb_buffer_bytes::publication(mirror, address).ok_or(Error::Argument)? {
                Publication::Clean(mut receipt) => {
                    let memory = store
                        .task
                        .inspect(receipt.payer(), || store.memories.at(i))?;
                    admit(memory)?;
                    let bytes = memory.bytes.read_paired(&store.task, receipt.payer())?;
                    receipt.confirm(bytes.get(..len).ok_or(Error::InvalidState)?)
                }
                Publication::Dirty(mut write) => {
                    let task = store.task.blocks();
                    let memory = store.memories.edit_paired(&task, write.payer(), i)?;
                    admit(memory)?;
                    let bytes = memory.bytes.write_paired(&task, write.payer())?;
                    write.copy_to(bytes.get_mut(..len).ok_or(Error::InvalidState)?)
                }
            }
            .map_err(Self::transfer_error)
        }

        /// Transfer with the sole mirror of this store address. Only a
        /// successful refresh acknowledges outstanding native writes.
        /// Return the range refreshed in the mirror, empty for publication.
        pub fn sync_bound(
            self,
            mut mirror: climb_buffer_bytes::BoundMirror<'_, impl Copy, impl MirrorPayer>,
            direction: SyncDirection,
        ) -> Result<core::ops::Range<usize>, Error> {
            self.store.check()?;
            if direction == SyncDirection::Publish {
                self.publish(mirror)?;
                return Ok(0..0);
            }
            let Self { store, address } = self;
            let i = address.address();
            let shared = mirror.shared();
            let len = mirror.byte_length();
            let id = mirror.id();
            let task = store.task.blocks();
            let memory = store.memories.edit_paired(&task, mirror.payer(), i)?;
            if shared != memory.bounds().shared() {
                return Err(Error::Argument);
            }
            let full = memory.bytes.count();
            let next = MirrorBinding {
                id,
                len,
                epoch: memory.epoch,
            };
            let pending = memory.modified.range();
            let visible = pending.start.min(len)..pending.end.min(len);
            let mut read = || memory.bytes.read_paired(task.payer(), mirror.payer());
            let (binding, action) = match memory.peer.binding() {
                None if id.is_original() && len == full => {
                    (next, MirrorTransfer::Initialize(read()?))
                }
                Some(m)
                    if memory.bounds().shared()
                        && m.epoch < memory.epoch
                        && id.extends(m.id)
                        && len == full =>
                {
                    // The newly visible suffix may contain writes made while
                    // the previous view exposed only a prefix.
                    let source = read()?;
                    let action = if pending.is_empty() || pending.start >= m.len {
                        MirrorTransfer::Extend {
                            suffix: source.get(m.len..).ok_or(Error::InvalidState)?,
                            previous: m.len,
                        }
                    } else {
                        MirrorTransfer::Refresh {
                            source,
                            modified: 0..len,
                        }
                    };
                    (next, action)
                }
                Some(m)
                    if m.id == id
                        && m.len == len
                        && (m.epoch == memory.epoch || memory.bounds().shared()) =>
                {
                    let action = MirrorTransfer::Refresh {
                        source: read()?.get(..len).ok_or(Error::InvalidState)?,
                        modified: visible,
                    };
                    (m, action)
                }
                _ => return Err(Error::Argument),
            };
            let peer = Peer::bound(binding)?;
            let refreshed = climb_buffer_bytes::transfer(mirror, address, action)
                .map_err(Self::transfer_error)?;
            memory.peer = peer;
            memory.modified = Modified::default();
            Ok(refreshed)
        }
    }

    impl<'a, H: Host> super::Store<'a, H> {
        /// A successful header read can stop the payer. Only lend from
        /// this store so no other task can authorize its metadata.
        pub(super) fn memory_row(&self, i: usize) -> Result<&Memory<'a, H>, Error> {
            self.task.check()?;
            let row = self.memories.at(i)?;
            self.task.check()?;
            Ok(row)
        }

        /// The block checks this same task before and after its byte loan.
        pub(super) fn memory_bytes(&self, i: usize) -> Result<&[u8], Error> {
            self.memory_row(i)?.read(&self.task)
        }

        pub(super) fn granted_memory(&self, i: usize) -> Result<Option<&Memory<'a, H>>, Error> {
            if i >= self.memories.count() {
                return Ok(None);
            }
            let row = self.memory_row(i)?;
            Ok(row.declaration.0.export().is_some().then_some(row))
        }

        /// Refresh this fixed host slice and acknowledge pending writes.
        /// A new pairing copies the entire prefix. Return the visible range
        /// of pending writes. An invalid extent leaves the log intact.
        pub fn sync_memory(
            &mut self,
            entry: super::MemoryEntry,
            mirror: &mut super::Mirror<'_>,
        ) -> Result<core::ops::Range<usize>, Error> {
            self.check()?;
            let address = self.select(entry)?;
            let task = self.task.blocks();
            let row = self.memories.edit(&task, address.0)?;
            let len = mirror.read().len();
            let bytes = row.bytes.read(task.payer())?;
            if !row.bounds().shared() && len != bytes.len() {
                return Err(Error::InvalidState);
            }
            // Older shared aliases expose only the prefix. A change of
            // visible length requires a complete copy of the new prefix.
            let prefix = bytes.get(..len).ok_or(Error::InvalidState)?;
            let modified = row.modified.range();
            let visible = modified.start.min(len)..modified.end.min(len);
            let Peer::Host(pairing) = &mut row.peer else {
                return Err(Error::Argument);
            };
            pairing
                .refresh_host(mirror, prefix, visible.clone())
                .map_err(|_| Error::InvalidState)?;
            row.modified = Modified::default();
            Ok(visible)
        }
    }
}

// Bind the direction and appended row to a single lookup. Neither caller
// can redirect the child to the root, an alias or an unrelated row.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod tree {
    use super::{Error, Lookup};
    use core::num::NonZeroUsize;

    #[derive(Clone, Copy, Default)]
    pub struct Children([Option<NonZeroUsize>; 2]);

    pub struct Edge {
        parent: usize,
        high: bool,
        child: NonZeroUsize,
    }

    impl Edge {
        // One bit per level plus a final identity check. Zero is the root
        // and cannot be a child. A miss gives the edge for the next row.
        pub(super) fn find<T>(
            rows: &[T],
            mut bits: usize,
            matches: impl Fn(usize, &T) -> Result<bool, Error>,
            children: impl Fn(&T) -> Children,
        ) -> Result<Lookup, Error> {
            let Some(child) = NonZeroUsize::new(rows.len()) else {
                return Ok(Lookup::Vacant(None));
            };
            let mut current = 0;
            for _ in 0..=usize::BITS {
                let node = rows.get(current).ok_or(Error::InvalidState)?;
                if matches(current, node)? {
                    return Ok(Lookup::Existing(current));
                }
                let high = bits & 1 != 0;
                bits >>= 1;
                let Children([zero, one]) = children(node);
                let next = if high { one } else { zero };
                let Some(next) = next else {
                    return Ok(Lookup::Vacant(Some(Self {
                        parent: current,
                        high,
                        child,
                    })));
                };
                current = next.get();
            }
            Err(Error::InvalidState)
        }

        pub(super) fn attach<T>(
            self,
            rows: &mut [T],
            children: impl FnOnce(usize, &mut T) -> Result<&mut Children, Error>,
        ) -> Result<(), Error> {
            let parent = rows.get_mut(self.parent).ok_or(Error::InvalidState)?;
            let Children([zero, one]) = children(self.parent, parent)?;
            let destination = if self.high { one } else { zero };
            *destination = Some(self.child);
            Ok(())
        }
    }
}

// Link slots are vacant until bound. Only installation issues a rollback
// point. Never infer a published prefix from the length of a host borrow.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod links {
    use super::{
        Admission, Completion, Error, Extern, FuncAddr, Function, Global, Host, HostCalls,
        Identities, ImportLink, Item, Linked, List, Lookup, Node, Registration, Resolver, Step,
        Store, Task, Value, add, sub,
    };
    use core::{num::NonZeroUsize, pin::pin};

    /// Only the provisional link can release an accepted registration,
    /// after retiring the staged identities against its own task.
    pub struct Accepted(Registration);

    impl Accepted {
        pub(super) const fn registration(&self) -> &Registration {
            &self.0
        }

        pub(super) const fn into_registration(self) -> Registration {
            self.0
        }
    }

    pub struct Addresses<H: Host> {
        rows: List<H, Binding>,
        next: usize,
    }

    /// A rejected link gives back its suffix, not its issue numbers.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct AddressBase {
        start: usize,
        first: usize,
    }

    impl AddressBase {
        pub(super) const fn start(self) -> usize {
            self.start
        }
        pub(super) fn slot(self, index: usize) -> Result<Slot, Error> {
            Ok(Slot {
                index,
                issued: add(self.first, sub(index, self.start)?)?,
            })
        }
    }

    #[derive(Clone, Copy)]
    pub struct Slot {
        index: usize,
        issued: usize,
    }

    // Slot numbers alone are not unique: a failed import can leave a
    // stale address at exactly the position of the next grant.
    struct Binding {
        issued: usize,
        address: Option<NonZeroUsize>,
    }

    struct Installed {
        start: usize,
        end: usize,
    }

    impl Installed {
        fn reject<H>(self, task: &Task<'_, H>, addresses: &mut Addresses<H>) -> Result<(), Error>
        where
            H: Host,
        {
            if addresses.count() != self.end {
                return Err(Error::InvalidState);
            }
            addresses.rows.truncate(task, self.start)?;
            addresses.check()
        }
    }

    impl<H: Host> Addresses<H> {
        pub(super) fn new(host: &H) -> Self {
            Self {
                rows: List::new(host),
                next: 0,
            }
        }

        pub(super) const fn base(&self) -> AddressBase {
            AddressBase {
                start: self.count(),
                first: self.next,
            }
        }

        pub(super) const fn capacity(&self) -> usize {
            self.rows.capacity()
        }

        pub(super) const fn count(&self) -> usize {
            self.rows.count()
        }

        pub(super) fn reserve(
            &mut self,
            task: &mut Task<'_, H>,
            capacity: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.rows.reserve(task, capacity)
        }

        pub(super) fn check(&self) -> Result<(), Error> {
            self.rows.read().map(|_| ())
        }

        async fn install(
            &mut self,
            task: &mut Task<'_, H>,
            linked: &Linked<'_>,
        ) -> Result<Installed, Error> {
            let base = self.base();
            if linked.funcs != base {
                return Err(Error::InvalidState);
            }
            self.check()?;
            let start = base.start;
            let end = linked.end()?;
            let count = sub(end, start)?;
            // Even an empty module needs a fresh registration identity.
            let next = add(self.next, count.max(1))?;
            self.rows.room(task, count).await?;
            for index in start..end {
                let slot = base.slot(index)?;
                self.rows.insert_reserved(
                    task,
                    Binding {
                        issued: slot.issued,
                        address: None,
                    },
                )?;
            }
            self.check()?;
            self.next = next;
            Ok(Installed { start, end })
        }

        // A second tag, export, or snapshot record may take another host
        // loan. Observe this slot's stop before exposing either state.
        fn slot(&self, task: &Task<'_, H>, slot: Slot) -> Result<Option<NonZeroUsize>, Error> {
            task.check()?;
            let row = self.rows.at(slot.index);
            task.check()?;
            let row = row?;
            if row.issued != slot.issued {
                return Err(Error::InvalidState);
            }
            Ok(row.address)
        }

        /// Instance and address selection take separate host loans. A later
        /// read may clear a stop, even when both rows have the expected shape.
        pub(super) fn resolve(
            &self,
            task: &Task<'_, H>,
            modules: &super::instances::Instances<'_, H>,
            owner: usize,
            item: Item,
        ) -> Result<Option<usize>, Error> {
            task.check()?;
            let linked = modules.at(owner);
            task.check()?;
            self.slot(task, linked?.slot(item)?)?
                .map(|value| sub(value.get(), 1))
                .transpose()
        }

        pub(super) fn get(&self, task: &Task<'_, H>, slot: Slot) -> Result<usize, Error> {
            let addr = self.slot(task, slot)?.ok_or(Error::InvalidState)?;
            sub(addr.get(), 1)
        }
    }

    impl<H: Host> Store<'_, H> {
        pub(super) fn bind(
            &mut self,
            owner: usize,
            index: u32,
            external: Extern,
        ) -> Result<(), Error> {
            // Choose the address space before erasing the address type.
            let (item, addr) = match external {
                Extern::Func(addr) => (Item::Func(index), addr.0),
                Extern::Global(addr) => (Item::Global(index), addr.0),
                Extern::Memory(addr) => (Item::Memory(index), addr.0),
                Extern::Table(addr) => (Item::Table(index), addr.0),
                Extern::Tag(addr) => (Item::Tag(index), addr.0),
            };
            let slot = self.module_row(owner)?.slot(item)?;
            let row = self.addresses.rows.edit(&self.task, slot.index)?;
            if row.issued != slot.issued || row.address.is_some() {
                return Err(Error::InvalidState);
            }
            // Lending the slot can cancel even the final binding.
            self.task.check()?;
            row.address = NonZeroUsize::new(add(addr, 1)?);
            Ok(())
        }
    }

    // Function and canonical type addresses survive every later rejection.
    // Only the registration that appended a provisional suffix can remove it.
    pub struct Rows<H: Host, T: Copy + Send + Sync> {
        rows: List<H, T>,
    }

    impl<H: Host, T: Copy + Send + Sync> Rows<H, T> {
        pub(super) fn new(host: &H) -> Self {
            Self {
                rows: List::new(host),
            }
        }

        pub(super) const fn count(&self) -> usize {
            self.rows.count()
        }

        pub(super) const fn capacity(&self) -> usize {
            self.rows.capacity()
        }

        pub(super) fn reserve(
            &mut self,
            task: &mut Task<'_, H>,
            capacity: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.rows.reserve(task, capacity)
        }

        pub(super) fn room(
            &mut self,
            task: &mut Task<'_, H>,
            count: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.rows.room(task, count)
        }

        pub(super) fn check(&self) -> Result<(), Error> {
            self.rows.read().map(|_| ())
        }

        fn put(&mut self, task: &mut Task<'_, H>, value: T) -> Result<usize, Error>
        where
            T: Eq,
        {
            let index = self.rows.insert_reserved(task, value)?;
            // A rejected link can reuse this exact slot. Its previous value
            // may still have a valid position and a different signature.
            if self.rows.read()?.get(index) != Some(&value) {
                return Err(Error::InvalidState);
            }
            task.check()?;
            Ok(index)
        }
    }

    impl<H: Host> Rows<H, Definition> {
        pub(super) fn rewind(&mut self, task: &Task<'_, H>, count: usize) -> Result<(), Error> {
            self.rows.truncate(task, count)
        }
    }

    // Only a rejected registration can reissue a function address.
    // Every live instance keeps its own round, including imported aliases.
    #[derive(Clone, Copy, Eq, PartialEq)]
    pub struct GrantRound(NonZeroUsize);

    impl GrantRound {
        pub(super) const FIRST: Self = Self(NonZeroUsize::MIN);

        fn retire(&mut self) -> Result<(), Error> {
            self.0 = self.0.checked_add(1).ok_or(Error::Overflow)?;
            Ok(())
        }
    }

    #[derive(Clone, Copy, Eq, PartialEq)]
    pub struct Definition {
        owner: usize,
        body: Body,
    }

    #[derive(Clone, Copy, Eq, PartialEq)]
    enum Body {
        Local(u32),
        Imported {
            index: u32,
            key: u32,
            round: GrantRound,
        },
    }

    const _: [(); size_of::<Function>()] = [(); size_of::<Definition>()];

    #[derive(Clone, Copy)]
    pub enum ReferenceSite {
        Import { owner: usize, key: Option<u32> },
        Value,
    }

    struct Selected<'s, 'a> {
        definition: Definition,
        linked: &'s Linked<'a>,
        index: u32,
    }

    impl<'a, H: Host> Store<'a, H> {
        pub(super) async fn install_function(
            &mut self,
            function: Function,
        ) -> Result<FuncAddr, Error> {
            let Function { owner, index, host } = function;
            let body = match host {
                Some(key) => Body::Imported {
                    index,
                    key,
                    round: self.grant_round,
                },
                None => Body::Local(index),
            };
            self.functions.room(&mut self.task, 1).await?;
            self.functions
                .put(&mut self.task, Definition { owner, body })
                .map(FuncAddr)
        }

        fn selected(
            &self,
            addr: FuncAddr,
            check_peer: &mut dyn FnMut() -> Result<(), Error>,
        ) -> Result<Option<Selected<'_, 'a>>, Error> {
            // A stop raised by any one of the three host loans must
            // retire the selection before the next loan can clear it.
            self.task.check()?;
            let definitions = self.functions.rows.read()?;
            self.task.check()?;
            check_peer()?;
            let Some(&definition) = definitions.get(addr.0) else {
                return Ok(None);
            };
            // Aliases share an address. Its original definition must still
            // point back to the selected row after a host moves storage.
            let linked = self.modules.at(definition.owner)?;
            self.task.check()?;
            check_peer()?;
            let index = match definition.body {
                Body::Local(index) | Body::Imported { index, .. } => index,
            };
            if self
                .addresses
                .get(&self.task, linked.slot(Item::Func(index))?)?
                != addr.0
            {
                return Err(Error::InvalidState);
            }
            Ok(Some(Selected {
                definition,
                linked,
                index,
            }))
        }

        pub(super) fn function(&self, addr: FuncAddr) -> Result<Function, Error> {
            self.function_with_peer(addr, &mut || Ok(()))
        }

        pub(super) fn function_with_peer(
            &self,
            addr: FuncAddr,
            check_peer: &mut dyn FnMut() -> Result<(), Error>,
        ) -> Result<Function, Error> {
            let Selected {
                definition,
                linked,
                index,
            } = self
                .selected(addr, check_peer)?
                .ok_or(Error::InvalidState)?;
            let host = match definition.body {
                Body::Local(_) => None,
                Body::Imported { key, round, .. } => {
                    if !linked.approved(round) {
                        return Err(Error::InvalidState);
                    }
                    Some(key)
                }
            };
            Ok(Function {
                owner: definition.owner,
                index,
                host,
            })
        }

        // The host may alias an earlier import of this provisional module.
        // Type checking needs only its signature, never a callable function.
        pub(super) fn reference_type(
            &self,
            addr: FuncAddr,
            site: ReferenceSite,
        ) -> Result<Option<(usize, u32)>, Error> {
            let Some(Selected {
                definition,
                linked,
                index,
            }) = self.selected(addr, &mut || Ok(()))?
            else {
                return Ok(None);
            };
            let host = match definition.body {
                Body::Local(_) => None,
                Body::Imported { key, round, .. } => {
                    let pending = matches!(site, ReferenceSite::Import { owner, .. } if owner == definition.owner)
                        && definition.owner == self.published
                        && linked.approval.is_none()
                        && round == self.grant_round;
                    if !pending && !linked.approved(round) {
                        return Err(Error::InvalidState);
                    }
                    Some(key)
                }
            };
            if let ReferenceSite::Import { key: Some(key), .. } = site
                && host != Some(key)
            {
                return Ok(None);
            }
            // A local function can escape only by export or ref.func.
            // Both require a declaration in the defining module. Hosts
            // can also grant aliases of unexported imported functions.
            let func = super::get(linked.view.funcs, index)?;
            if host.is_none() && !func.declared() {
                return Ok(None);
            }
            Ok(Some((definition.owner, func.ty())))
        }
    }

    // Only an original group head participates in rotations. Its canonical
    // address is its position, leaving room to bind every row to its slot.
    #[derive(Clone, Copy, Eq, PartialEq)]
    pub struct Identity {
        position: NonZeroUsize,
        role: Role,
    }

    #[derive(Clone, Copy, Eq, PartialEq)]
    enum Role {
        Head { owner: usize, node: Node },
        Member { canonical: usize },
    }

    const _: [(); size_of::<[usize; 6]>()] = [(); size_of::<Option<Identity>>()];

    impl Identity {
        fn at(rows: &[Option<Self>], index: usize) -> Result<&Role, Error> {
            let row = rows
                .get(index)
                .and_then(Option::as_ref)
                .ok_or(Error::InvalidState)?;
            if row.position.get().checked_sub(1) != Some(index) {
                return Err(Error::InvalidState);
            }
            Ok(&row.role)
        }

        fn head(rows: &[Option<Self>], index: usize) -> Result<(usize, &Node), Error> {
            match Self::at(rows, index)? {
                Role::Head { owner, node } => Ok((*owner, node)),
                Role::Member { .. } => Err(Error::InvalidState),
            }
        }
    }

    impl<H: Host> Rows<H, Option<Identity>> {
        // A provisional alias cannot survive into another module at the
        // same position, even if its former canonical head is still live.
        pub(super) fn rewind(&mut self, task: &Task<'_, H>, count: usize) -> Result<(), Error> {
            self.rows.revoke(task, count, |i, row| {
                row.position.get().checked_sub(1) == Some(i)
            })
        }

        pub(super) fn register(
            &mut self,
            task: &mut Task<'_, H>,
            owner: usize,
            first: usize,
            len: usize,
        ) -> Result<(), Error> {
            for k in 0..len {
                let position = self.count();
                let role = if k == 0 && first == position {
                    Role::Head {
                        owner,
                        node: Node::new(),
                    }
                } else {
                    Role::Member {
                        canonical: add(first, k)?,
                    }
                };
                let position = NonZeroUsize::new(add(position, 1)?).ok_or(Error::Overflow)?;
                self.put(task, Some(Identity { position, role }))?;
            }
            Ok(())
        }

        pub(super) fn canonical(&self, index: usize) -> Result<usize, Error> {
            match Identity::at(self.rows.read()?, index)? {
                Role::Head { .. } => Ok(index),
                Role::Member { canonical } => Ok(*canonical),
            }
        }

        pub(super) fn head(&self, index: usize) -> Result<(usize, &Node), Error> {
            Identity::head(self.rows.read()?, index)
        }

        pub(super) fn nodes<'b>(&'b mut self, task: &'b Task<'_, H>) -> Result<Nodes<'b>, Error> {
            Ok(Nodes(self.rows.write(task)?))
        }
    }

    // Rotate the index through one checked host view. Tree edits cannot change
    // a group's canonical address or the image that declared it.
    pub struct Nodes<'a>(&'a mut [Option<Identity>]);

    impl Nodes<'_> {
        pub(super) fn at(&self, index: usize) -> Result<&Node, Error> {
            Ok(Identity::head(self.0, index)?.1)
        }

        pub(super) fn edit(&mut self, index: usize) -> Result<&mut Node, Error> {
            let row = self
                .0
                .get_mut(index)
                .and_then(Option::as_mut)
                .ok_or(Error::InvalidState)?;
            if row.position.get().checked_sub(1) != Some(index) {
                return Err(Error::InvalidState);
            }
            match &mut row.role {
                Role::Head { node, .. } => Ok(node),
                Role::Member { .. } => Err(Error::InvalidState),
            }
        }
    }

    // Only binding issues this right to initialize. The same store stays
    // exclusively borrowed until initialization or abandonment.
    pub struct BoundInstance<'s, 'a, H: Host> {
        store: &'s mut Store<'a, H>,
        owner: usize,
        start: Option<u32>,
    }

    impl<'s, 'a, H: Host> BoundInstance<'s, 'a, H> {
        pub(super) async fn link(
            admission: &'s mut Admission<'_, 'a, H>,
            resolve: &mut Resolver<'_, 'a, H>,
        ) -> Result<Self, Error> {
            let pending = admission.register().await?;
            let owner = pin!(pending.resolve_imports(resolve)).await?;
            Ok(Self {
                store: admission.store,
                owner,
                start: admission.module.view().start,
            })
        }

        pub(super) async fn initialize(self, calls: HostCalls) -> Result<Step, Error> {
            let Self {
                store,
                owner,
                start,
            } = self;
            // Keep declarations and segment bases from the same admitted
            // image through every allocation and initializer.
            {
                let linked = *store.module_row(owner)?;
                pin!(store.allocate(&linked)).await?;
                pin!(store.initialize(&linked)).await?;
            }
            if let Some(start) = start {
                let addr = store.func_addr(owner, start)?;
                return pin!(store.run(Some(addr), Completion::Instance(owner), calls)).await;
            }
            store.task.check()?;
            Ok(Step::Instance(store.handle(owner)?))
        }
    }

    pub struct Provisional<'s, 'a, H: Host> {
        image: &'s super::module::CheckedImage<'a>,
        store: &'s mut Store<'a, H>,
        registration: Registration,
        installed: Installed,
        functions: usize,
        identities: usize,
        globals: usize,
        wrappers: usize,
    }

    impl<'s, 'a, H: Host> Provisional<'s, 'a, H> {
        pub(super) async fn install(
            store: &'s mut Store<'a, H>,
            image: &'s super::module::CheckedImage<'a>,
            registration: Registration,
            linked: &Linked<'a>,
        ) -> Result<Self, Error> {
            let installed = store.addresses.install(&mut store.task, linked).await?;
            store.modules.push(&mut store.task, linked).await?;
            Ok(Self {
                image,
                registration,
                installed,
                functions: store.functions.count(),
                identities: store.identities.count(),
                globals: store.globals.count(),
                wrappers: store.wrapped.count(),
                store,
            })
        }

        async fn resolve_imports(self, resolve: &mut Resolver<'_, 'a, H>) -> Result<usize, Error> {
            let registration = &self.registration;
            let store = &mut *self.store;
            let owner = registration.owner;
            // Host authorization must name the imports from preflight.
            // A failed registration can reuse both the owner and source index.
            let v = self.image.view();
            store.modules.at(owner)?.check_pending(&v)?;
            let stage = matches!(registration.source, Lookup::Vacant(_)) && !v.imports.is_empty();
            if stage {
                store.identify(Identities::Stage(registration)).await?;
            }
            for (ordinal, import) in willclimb_types::indexed(v.imports) {
                store.task.check()?;
                let resolved =
                    resolve(store, ordinal, v.name(import.module)?, v.name(import.name)?);
                store.task.check()?;
                // A recoverable resolver fault must retire the provisional
                // instance and earlier grants before the store can reopen.
                let link = match resolved {
                    Ok(Some(source)) => store.bind_source(owner, import.item, source).await?,
                    Ok(None) => ImportLink::Rejected,
                    Err(error) => {
                        if matches!(super::Reentry::after(&resolved), super::Reentry::Ready) {
                            self.reject()?;
                        }
                        return Err(error);
                    }
                };
                match link {
                    ImportLink::Bound => {}
                    ImportLink::Rejected => {
                        self.reject()?;
                        return Err(Error::Unlinkable);
                    }
                }
            }
            pin!(self.publish()).await
        }

        pub(super) async fn validate_global(
            self,
            ty: Global,
            value: Value,
        ) -> Result<usize, Error> {
            if !self
                .store
                .accept(self.registration.owner, value, ty.ty())
                .await?
            {
                self.reject()?;
                return Err(Error::Argument);
            }
            pin!(self.publish()).await
        }

        fn reject(self) -> Result<(), Error> {
            self.store
                .modules
                .reject(&self.store.task, self.registration)?;
            self.store.grant_round.retire()?;
            self.store
                .functions
                .rewind(&self.store.task, self.functions)?;
            self.store.globals.rewind(&self.store.task, self.globals)?;
            self.store
                .wrapped
                .reject_imports(&self.store.task, self.wrappers)?;
            self.store
                .identities
                .rewind(&self.store.task, self.identities)?;
            self.installed
                .reject(&self.store.task, &mut self.store.addresses)
        }

        pub(super) async fn publish(self) -> Result<usize, Error> {
            // Staged groups must be indexed in their original order at publication.
            self.store
                .identities
                .rewind(&self.store.task, self.identities)?;
            pin!(
                self.store
                    .publish_source(Accepted(self.registration), self.image)
            )
            .await
        }
    }
}

// Registration owns the last provisional instance until it is either
// accepted or rejected. Host views cannot change the number of instances.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod instances {
    use core::num::NonZeroUsize;

    use super::{
        Accepted, Edge, Error, Host, Item, Linked, List, Lookup, Registration, Store, Task,
        ValType, index,
    };

    const PEER_BITS: usize = 2;
    const PREVIOUS: usize = 2;

    // Only a later instance can inherit verified expressions. The proof
    // names that instance and is issued anew after its imports are bound.
    // Instance storage costs more than four bytes per row, so two low bits
    // can identify the original or preceding peer and matching fields without
    // increasing the metered size of Linked.
    #[derive(Clone, Copy)]
    pub struct SameIntegers(NonZeroUsize);

    // Only the comparison against the original can issue this prefix.
    pub struct Difference {
        owner: usize,
        index: usize,
    }

    const _: [(); size_of::<usize>()] = [(); size_of::<Option<SameIntegers>>()];

    impl Linked<'_> {
        pub(super) fn shares_integers(&self) -> bool {
            self.same_integers.is_some_and(|proof| {
                proof.0.get() >> PEER_BITS == self.owner && proof.0.get() & PREVIOUS == 0
            })
        }

        pub(super) fn matches_previous(&self) -> bool {
            self.same_integers.is_some_and(|proof| {
                proof.0.get() >> PEER_BITS == self.owner && proof.0.get() & PREVIOUS != 0
            })
        }

        pub(super) fn sibling_inputs(&self) -> Option<SiblingInputs> {
            if self.view.globals.first().is_none_or(|g| g.init().is_some()) {
                return Some(SiblingInputs(Fields::Closed));
            }
            let proof = self.same_integers?;
            self.shares_integers()
                .then_some(SiblingInputs(if proof.0.get() & 1 != 0 {
                    Fields::Scalars
                } else {
                    Fields::Integers
                }))
        }
    }

    // Every projection fixes array lengths. Imported non-integer fields
    // require matching numeric bits. Only an image with no imported
    // globals can project reference captures by allocation distance.
    #[derive(Clone, Copy)]
    pub struct SiblingInputs(Fields);

    #[derive(Clone, Copy)]
    enum Fields {
        Integers,
        Scalars,
        Closed,
    }

    impl SiblingInputs {
        pub(super) const fn fixes(self, value: super::Value) -> bool {
            match value {
                super::Value::I32(_) | super::Value::I64(_) => true,
                super::Value::F32(_) | super::Value::F64(_) | super::Value::V128(_) => {
                    !matches!(self.0, Fields::Integers)
                }
                super::Value::Ref(_) => matches!(self.0, Fields::Closed),
            }
        }
    }

    impl<H: Host> Store<'_, H> {
        pub(super) fn compare_scalar_imports(
            &mut self,
            owner: usize,
            difference: &mut Option<Difference>,
        ) -> Result<(), Error> {
            let (row, source) = self.registry()?.pair(owner)?;
            let first = source.owner;
            if first >= owner {
                return Ok(());
            }
            let image = row.view.bytes;
            if !core::ptr::eq(image, source.view.bytes) {
                return Err(Error::InvalidState);
            }
            // The per-instance slot debit covers one comparison per import.
            // Integer expressions only read immutable integers, including
            // earlier local definitions computed from these same inputs.
            let mut peer = first;
            let mut scalars = true;
            for (i, ty) in willclimb_types::indexed(row.view.globals) {
                if ty.init().is_some() {
                    break;
                }
                if !ty.mutable() && !matches!(ty.ty(), ValType::Ref(_)) {
                    let item = Item::Global(index(i)?);
                    let a = self.addr(peer, item)?;
                    let b = self.addr(owner, item)?;
                    if a != b && self.variable(a)?.value != self.variable(b)?.value {
                        if matches!(ty.ty(), ValType::I32 | ValType::I64) {
                            if peer != first {
                                return Ok(());
                            }
                            let Some(last) = difference.replace(Difference { owner, index: i })
                            else {
                                return Ok(());
                            };
                            if last.index != i || last.owner != super::sub(owner, 1)? {
                                return Ok(());
                            }
                            peer = last.owner;
                            let previous = self.modules.at(peer)?;
                            if previous.source() != first
                                || !core::ptr::eq(previous.view.bytes, image)
                                || !self.equal_integer(owner, peer, index(i)?)?
                            {
                                return Ok(());
                            }
                            // Both prefixes agree with the original. Compare
                            // the remaining imports against this peer only.
                        }
                        scalars = false;
                    }
                }
            }
            let row = self.modules.rows.edit(&self.task, owner)?;
            row.published(owner)?;
            if row.source() != first || !core::ptr::eq(image, row.view.bytes) {
                return Err(Error::InvalidState);
            }
            self.task.check()?;
            let kind = if peer == first {
                usize::from(scalars)
            } else {
                PREVIOUS
            };
            row.same_integers = Some(SameIntegers(
                NonZeroUsize::new(super::mul(owner, 1 << PEER_BITS)? | kind)
                    .ok_or(Error::InvalidState)?,
            ));
            Ok(())
        }
    }

    // A grant round identifies a link attempt. Only publication can
    // authorize a host function issued in that round.
    #[derive(Clone, Copy, Eq, PartialEq)]
    pub struct Approval(super::links::GrantRound);

    const _: [(); size_of::<usize>()] = [(); size_of::<Option<Approval>>()];

    impl Linked<'_> {
        pub(super) fn approved(&self, round: super::links::GrantRound) -> bool {
            self.approval == Some(Approval(round))
        }
    }

    /// Only the store can pair a published extent with its payer and
    /// registry. Individual positions still need their own ownership checks.
    pub struct Registry<'s, 'a>(&'s [Linked<'a>]);

    impl<'a, H: Host> Store<'a, H> {
        pub(super) fn registry(&self) -> Result<Registry<'_, 'a>, Error> {
            if self.modules.pending.is_some() || self.modules.rows.count() != self.published {
                return Err(Error::InvalidState);
            }
            self.modules.read().map(Registry)
        }
    }

    impl<'s, 'a> Registry<'s, 'a> {
        pub(super) fn ordered(self) -> Result<&'s [Linked<'a>], Error> {
            let rows = self.0;
            for (index, row) in rows.iter().enumerate() {
                row.published(index)?;
            }
            Ok(rows)
        }

        pub(super) fn pair(self, owner: usize) -> Result<(&'s Linked<'a>, &'s Linked<'a>), Error> {
            let rows = self.0;
            let current = rows
                .get(owner)
                .ok_or(Error::InvalidState)?
                .published(owner)?;
            let source = rows
                .get(current.source())
                .ok_or(Error::InvalidState)?
                .published(current.source())?;
            Ok((current, source))
        }

        pub(super) fn source(self, bytes: &[u8]) -> Result<Lookup, Error> {
            Edge::find(
                self.0,
                bytes.as_ptr().addr(),
                |index, row| Ok(core::ptr::eq(bytes, row.published(index)?.view.bytes)),
                |row| row.children,
            )
        }
    }

    pub struct Instances<'a, H: Host> {
        host: &'a H,
        rows: List<H, Linked<'a>>,
        pending: Option<super::links::AddressBase>,
    }

    impl<'a, H: Host> Instances<'a, H> {
        pub(super) fn new(host: &'a H) -> Self {
            Self {
                host,
                rows: List::new(host),
                pending: None,
            }
        }

        pub(super) const fn capacity(&self) -> usize {
            self.rows.capacity()
        }

        pub(super) fn reserve(
            &mut self,
            task: &mut Task<'_, H>,
            capacity: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.rows.reserve(task, capacity)
        }

        pub(super) fn at(&self, index: usize) -> Result<&Linked<'a>, Error> {
            let row = self
                .read()?
                .get(index)
                .ok_or(Error::InvalidState)?
                .owned(index)?;
            // Only the current registration may resolve an unpublished
            // module. A retried link can reuse both owner and image.
            if row.approval.is_none() && self.pending != Some(row.funcs) {
                return Err(Error::InvalidState);
            }
            Ok(row)
        }

        pub(super) fn remember(
            &mut self,
            task: &Task<'_, H>,
            failure: super::retirement::Failure<'_>,
        ) -> Result<(), Error> {
            let first = failure.first();
            let row = self.rows.edit(task, first)?;
            row.published(first)?;
            task.check()?;
            failure.remember(row)
        }

        // A second loan can clear a stop raised by the first. Bind reads to
        // the host that lent the directory, including while the instruction
        // cursor has exclusive use of the task.
        fn read(&self) -> Result<&[Linked<'a>], Error> {
            if self.host.cancelled() {
                return Err(Error::Cancelled);
            }
            let rows = self.rows.read();
            if self.host.cancelled() {
                return Err(Error::Cancelled);
            }
            rows
        }

        pub(super) fn get(&self, index: usize) -> Result<Linked<'a>, Error> {
            self.at(index).copied()
        }

        pub(super) async fn push(
            &mut self,
            task: &mut Task<'_, H>,
            row: &Linked<'a>,
        ) -> Result<(), Error> {
            self.rows.room(task, 1).await?;
            self.rows
                .insert_reserved(task, *row.owned(self.rows.count())?)?;
            self.pending = Some(row.funcs);
            self.at(row.owner)?.check_pending(&row.view)
        }

        #[expect(
            clippy::needless_pass_by_value,
            reason = "rejected registrations cannot be published"
        )]
        pub(super) fn reject(
            &mut self,
            task: &Task<'_, H>,
            registration: Registration,
        ) -> Result<(), Error> {
            if self.rows.count().checked_sub(1) != Some(registration.owner) {
                return Err(Error::InvalidState);
            }
            self.pending = None;
            self.rows.truncate(task, registration.owner)
        }

        pub(super) fn publish(
            &mut self,
            task: &Task<'_, H>,
            accepted: Accepted,
            image: &super::module::CheckedImage<'a>,
            round: super::links::GrantRound,
        ) -> Result<usize, Error> {
            let registration = accepted.into_registration();
            if self.rows.count().checked_sub(1) != Some(registration.owner) {
                return Err(Error::InvalidState);
            }
            let rows = self.rows.write(task)?;
            // A discarded instance never authorizes even its own host
            // functions. Check the actual row receiving the approval.
            let row = rows.last_mut().ok_or(Error::InvalidState)?;
            row.owned(registration.owner)?
                .check_pending(&image.view())?;
            // A resolver destructor can clear a stop raised by this writable loan.
            task.check()?;
            if self.pending.take() != Some(row.funcs) {
                return Err(Error::InvalidState);
            }
            row.approval = Some(Approval(round));
            if let Lookup::Vacant(Some(edge)) = registration.source {
                edge.attach(rows, |index, row| {
                    row.published(index)?;
                    Ok(&mut row.children)
                })?;
            }
            Ok(registration.owner)
        }
    }
}

#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod imports {
    use super::{Error, Host, Import, Item, Store, View, add, ix};

    impl<'a, H: Host> Store<'a, H> {
        /// A matching extent cannot prove that the host kept earlier images
        /// in order. Resolve both rows on one borrow and check their binary
        /// identity before using a shared slot for host authorization.
        pub(super) fn restored_imports<'s>(
            &self,
            owner: usize,
            image: &'s View<'a>,
        ) -> Result<impl Iterator<Item = Site<'s, 'a>> + use<'s, 'a, H>, Error> {
            let (current, source) = self.registry()?.pair(owner)?;
            if !core::ptr::eq(current.view.bytes, image.bytes)
                || !core::ptr::eq(source.view.bytes, image.bytes)
            {
                return Err(Error::InvalidState);
            }
            let base = source.funcs.start();
            Ok(image.imports.iter().map(move |import| Site {
                base,
                image,
                import,
            }))
        }
    }

    /// Keep the first instance's slot and the validated image's import together.
    pub struct Site<'s, 'a> {
        base: usize,
        image: &'s View<'a>,
        import: &'a Import,
    }

    impl<'a> Site<'_, 'a> {
        pub(super) const fn item(&self) -> Item {
            self.import.item
        }

        pub(super) fn slot(&self) -> Result<usize, Error> {
            let Item::Func(index) = self.item() else {
                return Err(Error::InvalidState);
            };
            add(self.base, ix(index)?)
        }

        pub(super) const fn image(&self) -> &'a [u8] {
            self.image.bytes
        }

        pub(super) fn bytes(&self) -> Result<usize, Error> {
            add(self.import.module.len, self.import.name.len)
        }

        pub(super) fn names(&self) -> Result<(&'a str, &'a str), Error> {
            Ok((
                self.image.name(self.import.module)?,
                self.image.name(self.import.name)?,
            ))
        }
    }
}

// A host can move opaque rows while preserving their count. Bind the
// payload to its address on the very view used to resolve or save it.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod wrappers {
    use super::{
        EqRef, Error, Host, Input, Reference, SnapshotError, SnapshotReader, Store, Value,
        WrappedId,
    };

    use willclimb_task::{Published, WrapperRow as Row};

    impl<H: Host> Store<'_, H> {
        pub(super) fn unwrap_extern(&self, id: WrappedId) -> Result<EqRef, Error> {
            Row::at(
                self.wrapped
                    .read(&self.task)?
                    .get(id.0)
                    .and_then(Published::value),
                id.0,
            )
        }

        pub(super) fn wrappers(
            &self,
        ) -> Result<impl ExactSizeIterator<Item = Result<EqRef, Error>>, Error> {
            let rows = self.wrapped.read(&self.task)?;
            Ok((0..rows.len())
                .zip(rows)
                .map(|(id, row)| Row::at(row.value(), id)))
        }

        fn insert_wrapper(&mut self, value: EqRef) -> Result<WrappedId, Error> {
            self.wrapped.insert_wrapper(&mut self.task, value)
        }

        pub(super) fn read_wrappers(
            &mut self,
            issued: willclimb_snapshot::WrapperCount,
            input: &mut Input<'_, H, impl SnapshotReader>,
        ) -> Result<(), SnapshotError> {
            if self.wrapped.count() != 0 {
                return Err(Error::InvalidState.into());
            }
            let count = issued.into_count();
            if count > self.wrapped.capacity() {
                return Err(SnapshotError::Identity);
            }
            // Each supplied wrapper must later pass one charged type check.
            // Bound those checks before admitting any values from the reader.
            self.task.bound(
                super::Resource::VerifyWork,
                super::add(self.task.spent(), count)?,
            )?;
            for _ in 0..count {
                let value = input.value()?;
                let Value::Ref(Reference::Eq(r)) = value else {
                    return Err(SnapshotError::Identity);
                };
                self.insert_wrapper(r)?;
            }
            Ok(())
        }

        pub(super) async fn wrap(&mut self, value: EqRef) -> Result<WrappedId, Error> {
            match self.reserve_wrapper(value).await? {
                Some(id) => Ok(id),
                None => self.insert_wrapper(value),
            }
        }

        pub(super) async fn reserve_wrapper(
            &mut self,
            value: EqRef,
        ) -> Result<Option<WrappedId>, Error> {
            self.task.charge(self.wrapped.count()).await?;
            for (id, previous) in self.wrappers()?.enumerate() {
                if previous? == value {
                    return Ok(Some(WrappedId(id)));
                }
            }
            self.wrapped.room_for_one(&mut self.task).await?;
            Ok(None)
        }
    }

    // Different reference kinds never alias. Attempt to certify
    // uniqueness during the existing paid walk over issued slots.
    #[derive(Default)]
    pub struct Order {
        integers: Run,
        structures: Run,
        arrays: Run,
        collisions: Collisions,
    }

    impl Order {
        pub(super) fn observe<H>(
            &mut self,
            store: &Store<'_, H>,
            id: WrappedId,
        ) -> Result<EqRef, Error>
        where
            H: Host,
        {
            let reference = store.unwrap_extern(id)?;
            self.record(id, reference)?;
            Ok(reference)
        }

        fn record(&mut self, id: WrappedId, reference: EqRef) -> Result<bool, Error> {
            let fresh = match reference {
                EqRef::I31(n) => self.integers.observe(super::ix(n.unsigned())?),
                EqRef::Struct(i) => self.structures.observe(i),
                EqRef::Array(i) => self.arrays.observe(i),
            };
            if !fresh {
                let end = super::add(id.0, 1)?;
                self.collisions = match self.collisions {
                    Collisions::None => Collisions::One(end),
                    Collisions::One(n) => Collisions::Many {
                        prefix: n.max(end),
                        scans: n.checked_add(end),
                    },
                    Collisions::Many { prefix, scans } => Collisions::Many {
                        prefix: prefix.max(end),
                        scans: scans.and_then(|n| n.checked_add(end)),
                    },
                };
            }
            Ok(fresh)
        }

        pub(super) fn finish<H>(self, store: &mut Store<'_, H>) -> Result<(), SnapshotError>
        where
            H: Host,
        {
            // Each ambiguous address could repeat an earlier key. Every
            // fresh address differs from all its predecessors.
            match self.collisions {
                Collisions::None => Ok(()),
                Collisions::One(n) => {
                    store.task.charge_restore(n)?;
                    let rows = store.wrapped.read(&store.task)?;
                    check_last(rows.get(..n).ok_or(Error::InvalidState)?)
                }
                Collisions::Many { prefix: n, scans } => {
                    let suffix = store
                        .wrapped
                        .count()
                        .checked_sub(n)
                        .ok_or(Error::InvalidState)?;
                    let sort = super::add(verification_work(n)?, suffix)?;
                    if let Some(scans) = scans
                        && let Some(work) = n.checked_add(scans)
                        && work <= sort
                    {
                        store.task.charge_restore(work)?;
                        let rows = store.wrapped.read(&store.task)?;
                        return check_sparse(rows.get(..n).ok_or(Error::InvalidState)?, scans);
                    }
                    store.task.charge_restore(sort)?;
                    let mut order = Self::default();
                    let distinct =
                        store
                            .wrapped
                            .distinct_prefix(&store.task, n, |id, reference| {
                                if suffix != 0 && !order.record(id, reference)? && id.0 >= n {
                                    return Err(Error::InvalidState);
                                }
                                Ok(())
                            })?;
                    if !distinct {
                        return Err(SnapshotError::Identity);
                    }
                    Ok(())
                }
            }
        }
    }

    /// Prefix ending at the last ambiguous ordinal.
    #[derive(Default)]
    enum Collisions {
        #[default]
        None,
        One(usize),
        Many {
            prefix: usize,
            scans: Option<usize>,
        },
    }

    #[derive(Default)]
    enum Run {
        #[default]
        Empty,
        Range {
            low: usize,
            high: usize,
            interior: Interior,
        },
    }

    impl Run {
        fn observe(&mut self, next: usize) -> bool {
            let (low, high, interior) = match self {
                Self::Empty => {
                    *self = Self::Range {
                        low: next,
                        high: next,
                        interior: Interior::Empty,
                    };
                    return true;
                }
                Self::Range {
                    low,
                    high,
                    interior,
                } => (low, high, interior),
            };
            if next == *low || next == *high {
                return false;
            }
            if *low != *high {
                // A new endpoint is fresh by construction. Its predecessor
                // becomes interior and must be remembered even if marks agree.
                let address = next.max(*low).min(*high);
                if !interior.insert(address) && next == address {
                    return false;
                }
            }
            *low = next.min(*low);
            *high = next.max(*high);
            true
        }
    }

    #[derive(Clone, Copy)]
    enum Interior {
        Empty,
        One(usize),
        Two([u32; 2]),
        Three([u32; 3]),
        // Keep the four fields inline. Nesting a padded Marks here would
        // add a machine word to each run on 64-bit hosts.
        Many {
            offset: u64,
            group: u32,
            short: u16,
            long: u64,
        },
    }

    impl Interior {
        const fn from_marks(
            Marks {
                offset,
                group,
                short,
                long,
            }: Marks,
        ) -> Self {
            Self::Many {
                offset,
                group,
                short,
                long,
            }
        }
        // Three compact interiors fit in the space of the mixed marks.
        // Every stored value came from a successful narrowing of usize.
        fn widen(address: u32) -> usize {
            usize::try_from(address).unwrap_or(usize::MAX)
        }

        fn insert(&mut self, address: usize) -> bool {
            match self {
                Self::Empty => {
                    *self = Self::One(address);
                    true
                }
                Self::One(old) => {
                    if *old == address {
                        return false;
                    }
                    if let (Ok(a), Ok(b)) = (u32::try_from(*old), u32::try_from(address)) {
                        *self = Self::Two([a, b]);
                        return true;
                    }
                    // Comparing the sole prior interior proves freshness
                    // even when every mark of the two addresses agrees.
                    let mut marks = Marks::new(*old);
                    marks.insert(address);
                    *self = Self::from_marks(marks);
                    true
                }
                Self::Two([a, b]) => {
                    if let Ok(c) = u32::try_from(address) {
                        if c == *a || c == *b {
                            return false;
                        }
                        *self = Self::Three([*a, *b, c]);
                    } else {
                        let mut marks = Marks::new(Self::widen(*a));
                        marks.insert(Self::widen(*b));
                        marks.insert(address);
                        *self = Self::from_marks(marks);
                    }
                    true
                }
                Self::Three(values) => {
                    let [a, b, c] = values.map(Self::widen);
                    if address == a || address == b || address == c {
                        return false;
                    }
                    let mut marks = Marks::new(a);
                    marks.insert(b);
                    marks.insert(c);
                    marks.insert(address);
                    *self = Self::from_marks(marks);
                    true
                }
                Self::Many {
                    offset,
                    group,
                    short,
                    long,
                } => {
                    let mut marks = Marks {
                        offset: *offset,
                        group: *group,
                        short: *short,
                        long: *long,
                    };
                    let fresh = marks.insert(address);
                    *self = Self::from_marks(marks);
                    fresh
                }
            }
        }
    }

    // Retain both prime residues even when a group changes. A binary
    // stride permutes either modulus independently of the offset.
    struct Marks {
        offset: u64,
        group: u32,
        short: u16,
        long: u64,
    }

    impl Marks {
        const fn new(address: usize) -> Self {
            const OFFSET_BITS: u32 = u64::BITS.ilog2();
            const SHORT: usize = 13;
            const LONG: usize = 61;
            let [lo, hi, ..] = address.to_le_bytes();
            let bits = u32::from_le_bytes([lo, hi, 0, 0]);
            Self {
                offset: 1_u64.rotate_left(bits),
                group: 1_u32.rotate_left(bits >> OFFSET_BITS),
                short: 1_u16 << address.rem_euclid(SHORT),
                long: 1_u64 << address.rem_euclid(LONG),
            }
        }

        // Always mark an interior even if it matches all four projections.
        const fn insert(&mut self, address: usize) -> bool {
            let r = Self::new(address);
            let fresh = (self.offset & r.offset == 0)
                || (self.group & r.group == 0)
                || (self.short & r.short == 0)
                || (self.long & r.long == 0);
            self.offset |= r.offset;
            self.group |= r.group;
            self.short |= r.short;
            self.long |= r.long;
            fresh
        }
    }

    // The sole ambiguous key needs one read-only scan. Check the
    // positions again on this view before trusting the comparison.
    fn check_last(rows: &[Published<Row>]) -> Result<(), SnapshotError> {
        let (last, others) = rows.split_last().ok_or(Error::InvalidState)?;
        let key = Row::at(last.value(), others.len())?;
        for (i, row) in willclimb_types::indexed(others) {
            if Row::at(row.value(), i)? == key {
                return Err(SnapshotError::Identity);
            }
        }
        Ok(())
    }

    // Replay the proof on one shared loan, scanning only ambiguous keys.
    // A different view must never increase the prepaid comparison bound.
    fn check_sparse(rows: &[Published<Row>], mut scans: usize) -> Result<(), SnapshotError> {
        let mut order = Order::default();
        for (id, row) in willclimb_types::indexed(rows) {
            if !order.record(WrappedId(id), Row::at(row.value(), id)?)? {
                let prefix = rows.get(..=id).ok_or(Error::InvalidState)?;
                scans = scans.checked_sub(prefix.len()).ok_or(Error::InvalidState)?;
                check_last(prefix)?;
            }
        }
        Ok(())
    }

    // Sort once, check positions and compare neighbors. Restoring the
    // permutation takes at most n - 1 probes and n - 1 extra swaps.
    fn verification_work(count: usize) -> Result<usize, Error> {
        const PASSES: usize = 2;
        let levels = count
            .checked_next_power_of_two()
            .ok_or(Error::Overflow)?
            .trailing_zeros();
        let verify = super::mul(count, super::add(super::ix(levels)?, PASSES)?)?;
        let positions = count.checked_sub(1).ok_or(Error::InvalidState)?;
        super::add(verify, super::mul(positions, PASSES)?)
    }
}

// Only a checked definition supplies a tag signature. The defining
// module index takes the place of the cached type in charged storage.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod tags {
    use super::{
        Error, Extern, Host, HostException, Item, List, Store, Tag, TagId, Task, Value, View, add,
        bridge_exception_tag, get, index,
    };

    // Only the first instance of each image indexes its exports. Short
    // image aliases in a checkpoint must not rescan the full vector.
    pub struct Definitions<H: Host>(List<H, Definition>);

    impl<H: Host> Definitions<H> {
        pub(super) fn new(host: &H) -> Self {
            Self(List::new(host))
        }

        pub(super) const fn capacity(&self) -> usize {
            self.0.capacity()
        }

        pub(super) fn reserve(
            &mut self,
            task: &mut Task<'_, H>,
            capacity: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.0.reserve(task, capacity)
        }
    }

    #[derive(Clone, Copy)]
    struct Definition {
        owner: usize,
        site: Site,
    }

    // An export already identifies its local tag. Keep exactly one
    // ordinal: the tag before publication, the export afterwards.
    // Indices in either nonempty record slice fit below the high bit.
    #[derive(Clone, Copy)]
    struct Site(usize);

    impl Site {
        const EXPORTED: usize = isize::MIN.cast_unsigned();

        const fn export(self) -> Option<usize> {
            self.0.checked_sub(Self::EXPORTED)
        }

        fn index(self, view: &View<'_>) -> Result<u32, Error> {
            let Some(export) = self.export() else {
                return index(self.0);
            };
            let Item::Tag(slot) = view.exports.get(export).ok_or(Error::InvalidState)?.item else {
                return Err(Error::InvalidState);
            };
            Ok(slot)
        }
    }

    const _: [(); size_of::<Tag>()] = [(); size_of::<Definition>()];

    impl<'a, H: Host> Store<'a, H> {
        pub(super) async fn define_tags(
            &mut self,
            linked: &super::Linked<'a>,
        ) -> Result<(), Error> {
            let owner = linked.owner;
            let first = self.tags.0.count();
            for i in 0..linked.view.tags.len() {
                let index = index(i)?;
                if self.bound(owner, Item::Tag(index))? {
                    continue;
                }
                self.tags.0.room(&mut self.task, 1).await?;
                let id = self.tags.0.insert_reserved(
                    &mut self.task,
                    Definition {
                        owner,
                        site: Site(i),
                    },
                )?;
                self.bind(owner, index, Extern::Tag(TagId(id)))?;
            }
            if self.tags.0.count() != first && linked.source() == owner {
                self.publish_tag_exports(linked, first)?;
            }
            Ok(())
        }

        fn publish_tag_exports(
            &mut self,
            linked: &super::Linked<'a>,
            first: usize,
        ) -> Result<(), Error> {
            let owner = linked.owner;
            self.task.check()?;
            let tags = self.tags.0.write(&self.task)?;
            for (i, export) in willclimb_types::indexed(linked.view.exports) {
                let Item::Tag(slot) = export.item else {
                    continue;
                };
                let id = self.addresses.get(&self.task, linked.slot(export.item)?)?;
                // Re-exports already designate an exposed definition.
                if id < first {
                    continue;
                }
                let row = tags.get_mut(id).ok_or(Error::InvalidState)?;
                if row.owner != owner || row.site.index(&linked.view)? != slot {
                    // Never authorize a misplaced row. Resolution rejects
                    // it individually, leaving the other tags usable.
                    continue;
                }
                row.site = Site(i | Site::EXPORTED);
            }
            Ok(())
        }

        pub(super) fn tag(&self, id: TagId) -> Result<Tag, Error> {
            Ok(self.select_tag(id)?.ok_or(Error::InvalidState)?.tag)
        }

        pub(super) fn granted_tag(&self, id: TagId) -> Result<Option<Tag>, Error> {
            let Some(selected) = self.select_tag(id)? else {
                return Ok(None);
            };
            selected.grant()
        }

        fn select_tag(&self, id: TagId) -> Result<Option<Selected<'_, 'a, H>>, Error> {
            self.task.check()?;
            let rows = self.tags.0.read()?;
            self.task.check()?;
            let Some(&Definition { owner, site }) = rows.get(id.0) else {
                return Ok(None);
            };
            // A host can move opaque rows without changing the registry length.
            let linked = self.modules.at(owner)?;
            self.task.check()?;
            let local = site.index(&linked.view)?;
            if self
                .addresses
                .get(&self.task, linked.slot(Item::Tag(local))?)?
                != id.0
            {
                return Err(Error::InvalidState);
            }
            Ok(Some(Selected {
                store: self,
                linked,
                rows,
                local,
                site,
                tag: Tag {
                    owner,
                    ty: get(linked.view.tags, local)?,
                },
            }))
        }
    }

    // Keep the issuing instance and tag directory borrowed until the
    // export witness is checked. No independent store can supply it.
    struct Selected<'s, 'a, H: Host> {
        store: &'s Store<'a, H>,
        linked: &'s super::Linked<'a>,
        rows: &'s [Definition],
        local: u32,
        site: Site,
        tag: Tag,
    }

    impl<H: Host> Selected<'_, '_, H> {
        fn grant(self) -> Result<Option<Tag>, Error> {
            let first = self.linked.source();
            let item = Item::Tag(self.local);
            let site = if first == self.tag.owner {
                self.site
            } else {
                let source = self.store.modules.at(first)?;
                self.store.task.check()?;
                let addr = self
                    .store
                    .addresses
                    .get(&self.store.task, source.slot(item)?)?;
                let witness = self.rows.get(addr).ok_or(Error::InvalidState)?;
                if witness.owner != first || witness.site.index(&source.view)? != self.local {
                    return Err(Error::InvalidState);
                }
                witness.site
            };
            let Some(i) = site.export() else {
                return Ok(None);
            };
            if self
                .linked
                .view
                .exports
                .get(i)
                .ok_or(Error::InvalidState)?
                .item
                != item
            {
                return Err(Error::InvalidState);
            }
            Ok(Some(self.tag))
        }
    }

    /// An exception selected for field access through an exposed tag.
    /// An opaque exception can still be compared and rethrown without this grant.
    pub struct BridgePayload(HostException);

    pub fn bridge_payload<H>(
        store: &Store<'_, H>,
        exception: HostException,
    ) -> Result<BridgePayload, Error>
    where
        H: Host,
    {
        let tag = bridge_exception_tag(store, exception)?;
        store.granted_tag(tag)?.ok_or(Error::Argument)?;
        Ok(BridgePayload(exception))
    }

    /// Read only the requested cell when the bridge decodes a large payload
    /// one field at a time.
    pub fn bridge_exception_value<H>(
        store: &Store<'_, H>,
        selected: &BridgePayload,
        index: usize,
    ) -> Result<Value, Error>
    where
        H: Host,
    {
        store.check()?;
        let exception = selected.0;
        willclimb_task::issuer(store.identity, exception)?;
        let row = store.exceptions.select(&store.task, exception.id().0)?;
        let payload = row.header().payload;
        if index >= payload.len {
            return Err(Error::Argument);
        }
        row.field(add(payload.start, index)?)
    }
}

// Aliases point at definitions. Only this module has mutable access to
// their storage, and it never returns a mutable definition to a caller.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod globals {
    use core::pin::pin;

    use super::{
        Error, Extern, Global, GlobalAddr, GlobalOrigin, Host, Input, IntegerInputs, IntegerSite,
        Item, List, ScalarInitializer, SnapshotError, SnapshotReader, Span, Store, Task, Value,
        ValueSource, Variable, VerifiedInteger, View, add, host_global, index,
    };

    // Keep the original checkpoint charge while borrowing the module's
    // validated export witness with the rest of the declaration.
    const RESERVED: usize =
        size_of::<Global>() - size_of::<(GlobalAddr, &Global)>() - size_of::<Provenance>();

    #[derive(Clone, Copy)]
    pub enum Origin {
        Defined(GlobalOrigin),
        Imported,
    }

    pub struct Globals<'a, H: Host>(List<H, Option<Definition<'a>>>);

    struct Definition<'a> {
        addr: GlobalAddr,
        owner: usize,
        ty: &'a Global,
        value: Value,
        origin: Provenance,
        _reserved: [u8; RESERVED],
    }

    // The only overridden images have a single global and no imports.
    // Keep any computed scalar distinct from the authoritative host value.
    #[derive(Clone, Copy)]
    enum Provenance {
        Imported,
        Module,
        Host(Option<VerifiedInteger>),
    }

    const _: [(); size_of::<Variable>()] = [(); size_of::<Option<Definition<'_>>>()];

    impl<'a, H: Host> Globals<'a, H> {
        pub(super) fn new(host: &H) -> Self {
            Self(List::new(host))
        }

        pub(super) const fn count(&self) -> usize {
            self.0.count()
        }

        pub(super) const fn capacity(&self) -> usize {
            self.0.capacity()
        }

        pub(super) fn reserve(
            &mut self,
            task: &mut Task<'_, H>,
            capacity: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.0.reserve(task, capacity)
        }

        pub(super) async fn push(
            &mut self,
            task: &mut Task<'_, H>,
            owner: usize,
            ty: &'a Global,
            value: Value,
        ) -> Result<(), Error> {
            self.0.room(task, 1).await?;
            self.put(
                task,
                owner,
                ty,
                Origin::Defined(GlobalOrigin::Module),
                value,
            )
        }

        pub(super) fn rewind(&mut self, task: &Task<'_, H>, count: usize) -> Result<(), Error> {
            // A later link can reuse the same module, owner and address.
            // Invalidate exactly the issued imports on the loan being retired.
            self.0.revoke(task, count, |i, g| {
                g.addr.0 == i && matches!(g.origin, Provenance::Imported)
            })
        }

        fn put(
            &mut self,
            task: &mut Task<'_, H>,
            owner: usize,
            ty: &'a Global,
            origin: Origin,
            value: Value,
        ) -> Result<(), Error> {
            if ty.init().is_some() != matches!(origin, Origin::Defined(_))
                || matches!(origin, Origin::Imported) && ty.mutable()
            {
                return Err(Error::InvalidState);
            }
            self.0.insert_reserved(
                task,
                Some(Definition {
                    addr: GlobalAddr(self.count()),
                    owner,
                    ty,
                    value,
                    origin: match origin {
                        Origin::Imported => Provenance::Imported,
                        Origin::Defined(GlobalOrigin::Module) => Provenance::Module,
                        Origin::Defined(GlobalOrigin::Host) => Provenance::Host(None),
                    },
                    _reserved: [0; RESERVED],
                }),
            )?;
            Ok(())
        }
    }

    impl<'a, H: Host> super::Admission<'_, 'a, H> {
        pub(super) async fn global(mut self, value: Value) -> Result<GlobalAddr, Error> {
            let ty = host_global(&self.module.view()).ok_or(Error::Argument)?;
            self.store.reentry = super::Reentry::Stopped;
            let result = self.create_global(ty, value).await;
            self.store.finish(result)
        }

        async fn create_global(
            &mut self,
            ty: &'a Global,
            value: Value,
        ) -> Result<GlobalAddr, Error> {
            let pending = self.register().await?;
            let owner = pin!(pending.validate_global(*ty, value)).await?;
            let store = &mut *self.store;
            let addr = GlobalAddr(store.globals.count());
            store.globals.0.room(&mut store.task, 1).await?;
            store.globals.put(
                &mut store.task,
                owner,
                ty,
                Origin::Defined(GlobalOrigin::Host),
                value,
            )?;
            store.bind(owner, 0, Extern::Global(addr))?;
            Ok(addr)
        }
    }

    // A checked initializer and the store where its inputs matched. A
    // consumer cannot supply a different expression or a different store.
    struct IntegerPeer<'s, 'a, H: Host> {
        store: &'s mut Store<'a, H>,
        view: &'s View<'s>,
        owner: usize,
        global: u32,
        pc: usize,
    }

    impl<H: Host> IntegerPeer<'_, '_, H> {
        // A host override skipped the initializer. Its previously unused
        // verification allowance belongs to the first module-origin copy.
        fn read(self) -> Result<Value, Error> {
            let Self {
                store,
                view,
                owner: first,
                global,
                pc,
            } = self;
            let slot = store.addr(first, Item::Global(global))?;
            let row = store.global_row(slot)?;
            let ty = view
                .globals
                .get(super::ix(global)?)
                .ok_or(Error::InvalidState)?;
            if row.owner != first || row.ty != ty {
                return Err(Error::InvalidState);
            }
            match row.origin {
                Provenance::Imported => return Err(Error::InvalidState),
                Provenance::Module => return Ok(row.value),
                Provenance::Host(Some(n)) => return Ok(n.value()),
                Provenance::Host(None) => {}
            }
            let verified = store.integer_expression(first, view.bytes, pc)?;
            let row = store
                .globals
                .0
                .edit(&store.task, slot)?
                .as_mut()
                .ok_or(Error::InvalidState)?;
            if row.addr.0 != slot
                || row.owner != first
                || row.ty != ty
                || !matches!(row.origin, Provenance::Host(None))
            {
                return Err(Error::InvalidState);
            }
            store.task.check()?;
            row.origin = Provenance::Host(Some(verified));
            Ok(verified.value())
        }
    }

    impl<'a, H: Host> Store<'a, H> {
        pub(super) fn install_import(
            &mut self,
            owner: usize,
            index: u32,
            ty: &'a Global,
            value: Value,
        ) -> Result<(), Error> {
            let addr = GlobalAddr(self.globals.count());
            self.globals
                .put(&mut self.task, owner, ty, Origin::Imported, value)?;
            self.bind(owner, index, Extern::Global(addr))
        }

        pub(super) async fn import_global(
            &mut self,
            owner: usize,
            item: Item,
            value: Value,
        ) -> Result<super::ImportLink, Error> {
            let Item::Global(index) = item else {
                return Ok(super::ImportLink::Rejected);
            };
            let ty = self
                .view(owner)?
                .globals
                .get(super::ix(index)?)
                .ok_or(Error::InvalidState)?;
            if ty.mutable() || !self.accept(owner, value, ty.ty()).await? {
                return Ok(super::ImportLink::Rejected);
            }
            self.globals.0.room(&mut self.task, 1).await?;
            self.install_import(owner, index, ty, value)?;
            Ok(super::ImportLink::Bound)
        }

        // Admit the defining row before an export or initializer lookup
        // asks the host for another view and can clear its stop.
        fn global_row(&self, slot: usize) -> Result<&Definition<'a>, Error> {
            let row = self.globals.0.at(slot)?;
            self.task.check()?;
            let row = row.as_ref().ok_or(Error::InvalidState)?;
            if row.addr.0 != slot {
                return Err(Error::InvalidState);
            }
            Ok(row)
        }

        pub(super) fn variable(&self, slot: usize) -> Result<Variable, Error> {
            self.global_definition(slot).map(|(var, _)| var)
        }

        pub(super) fn global_definition(&self, slot: usize) -> Result<(Variable, Origin), Error> {
            let row = self.global_row(slot)?;
            Ok((
                Variable {
                    owner: row.owner,
                    ty: *row.ty,
                    value: row.value,
                },
                match row.origin {
                    Provenance::Imported => Origin::Imported,
                    Provenance::Module => Origin::Defined(GlobalOrigin::Module),
                    Provenance::Host(_) => Origin::Defined(GlobalOrigin::Host),
                },
            ))
        }

        pub(super) fn granted_global(&self, addr: usize) -> Result<Option<Variable>, Error> {
            if addr >= self.globals.count() {
                return Ok(None);
            }
            self.task.check()?;
            let (var, origin) = self.global_definition(addr)?;
            // A host can expose a different view after module validation.
            // Resolve the witness on the very image kept by this instance.
            let linked = self.modules.at(var.owner)?;
            self.task.check()?;
            let image = linked.view;
            let slot = match var.ty.export() {
                Some(witness) => {
                    let export = image.exports.get(witness).ok_or(Error::InvalidState)?;
                    let Item::Global(slot) = export.item else {
                        return Err(Error::InvalidState);
                    };
                    slot
                }
                None if matches!(origin, Origin::Defined(GlobalOrigin::Host))
                    && host_global(&image).is_some() =>
                {
                    0
                }
                None => return Ok(None),
            };
            if self
                .addresses
                .get(&self.task, linked.slot(Item::Global(slot))?)?
                != addr
            {
                return Err(Error::InvalidState);
            }
            Ok(Some(var))
        }

        pub async fn global_set(
            &mut self,
            entry: super::GlobalEntry,
            value: super::HostValue,
        ) -> Result<(), Error> {
            self.check()?;
            let export = self.select(entry)?;
            let value = self.resolve_value(value)?;
            let var = self.variable(export.0)?;
            if !var.ty.mutable() {
                return Err(Error::Argument);
            }
            self.task.charge(1).await?;
            if !self.accept(var.owner, value, var.ty.ty()).await? {
                return Err(Error::Argument);
            }
            self.commit_global(export, value)
        }

        /// The validated instruction supplies the type and operand.
        pub(super) fn assign_global(&mut self, owner: usize, index: u32) -> Result<(), Error> {
            let slot = self.addr(owner, Item::Global(index))?;
            let value = self.stack.values_mut().pop(&self.task)?;
            self.commit_global(GlobalAddr(slot), value)
        }

        fn commit_global(&mut self, addr: GlobalAddr, value: Value) -> Result<(), Error> {
            // A host buffer can expose different rows through AsRef and
            // AsMut. Check the very borrow through which we will write.
            let row = self
                .globals
                .0
                .edit(&self.task, addr.0)?
                .as_mut()
                .ok_or(Error::InvalidState)?;
            if row.addr != addr || !row.ty.mutable() {
                return Err(Error::InvalidState);
            }
            self.task.check()?;
            row.value = value;
            Ok(())
        }

        // With no constructor, a compound eqref or i31ref initializer
        // reduces an integer to an immediate. It cannot allocate or read
        // mutable globals. Instantiation already funded its peak operand depth.
        // Use only restored slots and verification work, without guest execution.
        pub(super) fn integer_initializer(
            &mut self,
            owner: usize,
            view: &View<'_>,
            site: IntegerSite,
            inputs: IntegerInputs,
            pc: usize,
        ) -> Result<Value, Error> {
            if let Some(peer) = self.integer_peer(owner, view, inputs, pc)? {
                let global = match site {
                    IntegerSite::Element(element, item) => {
                        // A dropped vector still retains every original reference.
                        let prior = self.modules.get(peer)?;
                        let e = view.elements.get(element).ok_or(Error::InvalidState)?;
                        let span =
                            self.elements
                                .element(&self.task, add(prior.elements, element)?, e)?;
                        return self
                            .items
                            .segment(
                                &self.task,
                                Span {
                                    start: span.start,
                                    len: e.items.len,
                                },
                            )?
                            .at(item);
                    }
                    IntegerSite::Direct(i) => i,
                    IntegerSite::Wrapped(addr) => self.local_definition(owner, view, addr)?,
                };
                return IntegerPeer {
                    store: self,
                    view,
                    owner: peer,
                    global,
                    pc,
                }
                .read();
            }
            Ok(self.integer_expression(owner, view.bytes, pc)?.value())
        }

        fn integer_peer(
            &mut self,
            owner: usize,
            view: &View<'_>,
            inputs: IntegerInputs,
            pc: usize,
        ) -> Result<Option<usize>, Error> {
            let linked = self.modules.at(owner)?;
            let first = linked.source();
            if linked.matches_previous()
                && matches!(
                    inputs,
                    IntegerInputs::Globals
                        | IntegerInputs::Consecutive(..)
                        | IntegerInputs::Subset { .. }
                )
            {
                // The import slots paid for all but the comparison at
                // the first mismatch. Debit one when replacing a replay.
                self.task.charge_restore(1)?;
                return Ok(Some(super::sub(owner, 1)?));
            }
            // Imported globals precede all definitions. With no imported globals
            // every immutable integer read is fixed by the image itself.
            if first < owner
                && (inputs == IntegerInputs::Image
                    || linked.shares_integers()
                    || view.globals.first().is_none_or(|g| g.init().is_some())
                    || self.same_integer_inputs(owner, first, view.bytes, pc, inputs)?)
            {
                return Ok(Some(first));
            }
            // A later run of the same image may repeatedly read a different
            // integer. Limit the fallback to one peer and one comparison.
            if first < owner
                && matches!(
                    inputs,
                    IntegerInputs::LeadingGlobal | IntegerInputs::SingleGlobal(_)
                )
            {
                let prior = super::sub(owner, 1)?;
                if first < prior {
                    let previous = self.modules.at(prior)?;
                    if previous.source() == first
                        && core::ptr::eq(previous.view.bytes, view.bytes)
                        && self.same_integer_inputs(owner, prior, view.bytes, pc, inputs)?
                    {
                        // On a miss the full replay pays for the read.
                        self.task.charge_restore(1)?;
                        return Ok(Some(prior));
                    }
                }
            }
            Ok(None)
        }

        pub(super) fn read_globals(
            &mut self,
            owner: usize,
            v: &View<'a>,
            input: &mut Input<'_, H, impl SnapshotReader>,
        ) -> Result<(), SnapshotError> {
            for (i, ty) in willclimb_types::indexed(v.globals) {
                if let Some(init) = ty.init() {
                    let pc = init.pc();
                    let (origin, saved) = input.global(owner)?;
                    if matches!(origin, GlobalOrigin::Host) && host_global(v).is_none() {
                        return Err(SnapshotError::Identity);
                    }
                    let source = if ty.mutable() {
                        ValueSource::Saved
                    } else if matches!(origin, GlobalOrigin::Host) {
                        ValueSource::HostGlobal {
                            functions: self.functions.count(),
                        }
                    } else {
                        match (
                            self.initializer_source(owner, v.bytes, pc)?,
                            ty.scalar_initializer(),
                        ) {
                            (ValueSource::Saved, Some(ScalarInitializer::Integer(inputs))) => {
                                let expected = self.integer_initializer(
                                    owner,
                                    v,
                                    IntegerSite::Direct(index(i)?),
                                    inputs,
                                    pc,
                                )?;
                                ValueSource::Fixed(expected)
                            }
                            (
                                source @ (ValueSource::Fixed(_)
                                | ValueSource::HostGlobal { .. }
                                | ValueSource::Saved),
                                _,
                            ) => source,
                        }
                    };
                    let value = source.admit(saved)?;
                    self.bind(
                        owner,
                        index(i)?,
                        Extern::Global(GlobalAddr(self.globals.count())),
                    )?;
                    self.globals
                        .put(&mut self.task, owner, ty, Origin::Defined(origin), value)?;
                }
            }
            Ok(())
        }
    }
}

// A host table update borrows the selected table and budget. Its only
// operations consume the value admitted against that table's module.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod elements {
    use super::{
        Block, BlockAccess, Error, Growth, Host, List, Span, Store, TableAddr, TableBounds, Task,
        Trap, ValType, Value, Writes, grow, range, transfer,
    };

    use climb_identity::Stamp;
    use willclimb_types::Table;

    // Borrow the immutable bounds. The payer, address and strongest
    // imported minimum fit within the original table charge.
    const RESERVED: usize = size_of::<TableBounds>() - size_of::<(Stamp, TableAddr)>();

    /// Assign a store address once. Neither the slot's location nor its
    /// defining type distinguishes records exchanged in place by the host.
    pub struct Tables<'a, H: Host> {
        rows: List<H, Entry<'a, H>>,
    }

    impl<'a, H: Host> Tables<'a, H> {
        pub(super) fn new(host: &H) -> Self {
            Self {
                rows: List::new(host),
            }
        }

        pub(super) const fn indices(&self) -> core::ops::Range<usize> {
            0..self.rows.count()
        }

        pub(super) fn check(&self) -> Result<(), Error> {
            self.rows.read().map(|_| ())
        }

        pub(super) const fn capacity(&self) -> usize {
            self.rows.capacity()
        }

        pub(super) fn reserve(
            &mut self,
            task: &mut Task<'_, H>,
            capacity: usize,
        ) -> impl Future<Output = Result<(), Error>> {
            self.rows.reserve(task, capacity)
        }

        pub(super) async fn push(
            &mut self,
            task: &mut Task<'_, H>,
            owner: usize,
            table: &'a Table,
            items: Block<H, Value>,
        ) -> Result<TableAddr, Error> {
            self.rows.room(task, 1).await?;
            self.put(task, owner, table, items)
        }

        pub(super) async fn restore(
            &mut self,
            task: &mut Task<'_, H>,
            owner: usize,
            table: &'a Table,
            input: &mut super::Input<'_, H, impl super::SnapshotReader>,
        ) -> Result<TableAddr, super::SnapshotError> {
            let saved = input.table(task, table.bounds)?;
            let items = saved.restore().await?;
            Ok(self.put(task, owner, table, items)?)
        }

        fn put(
            &mut self,
            task: &mut Task<'_, H>,
            owner: usize,
            table: &'a Table,
            items: Block<H, Value>,
        ) -> Result<TableAddr, Error> {
            self.check()?;
            let addr = TableAddr(self.rows.count());
            self.rows.insert_reserved(
                task,
                Entry {
                    owner,
                    minimum: super::retirement::Minimum::new(table.bounds)?,
                    declaration: table,
                    _reserved: [0; RESERVED],
                    items: items.publish(addr),
                },
            )?;
            self.at(addr.0)?;
            Ok(addr)
        }

        fn at(&self, i: usize) -> Result<&Entry<'a, H>, Error> {
            let entry = self.rows.at(i)?;
            entry.check(i)?;
            Ok(entry)
        }

        pub(super) fn import(
            &mut self,
            task: &Task<'_, H>,
            i: usize,
            bounds: TableBounds,
        ) -> Result<(), Error> {
            let row = self.rows.edit(task, i)?;
            row.check(i)?;
            task.check()?;
            row.minimum.import(bounds)
        }

        fn edit<'b>(
            &'b mut self,
            task: &BlockAccess<'b, '_, H>,
            i: usize,
        ) -> Result<&'b mut Entry<'a, H>, Error> {
            let entry = self
                .rows
                .blocks(task)?
                .get_mut(i)
                .ok_or(Error::InvalidState)?;
            entry.check(i)?;
            Ok(entry)
        }

        fn items<'b>(
            &'b mut self,
            task: &BlockAccess<'b, '_, H>,
            i: usize,
        ) -> Result<&'b mut [Value], Error> {
            self.edit(task, i)?.items.write(task)
        }

        pub(super) async fn copy(
            &mut self,
            task: &mut Task<'_, H>,
            dst: (usize, usize),
            src: (usize, usize),
            n: usize,
        ) -> Result<(), Error> {
            let task = task.blocks();
            let entries = self.rows.blocks(&task)?;
            for i in [dst.0, src.0] {
                entries.get(i).ok_or(Error::InvalidState)?.check(i)?;
            }
            transfer(
                task,
                entries,
                |t, task| Ok(Writes::table(t.items.write(task)?)),
                |t, task| t.items.source(task),
                dst,
                src,
                n,
            )
            .await
        }
    }

    pub struct Entry<'a, H: Host> {
        minimum: super::retirement::Minimum<super::TableElements>,
        pub(super) owner: usize,
        pub(super) declaration: &'a Table,
        _reserved: [u8; RESERVED],
        pub(super) items: Block<H, Value, TableAddr>,
    }

    impl<H: Host> Entry<'_, H> {
        pub(super) const fn minimum(&self) -> &super::retirement::Minimum<super::TableElements> {
            &self.minimum
        }

        const fn check(&self, i: usize) -> Result<(), Error> {
            if self.items.address().0 != i {
                return Err(Error::InvalidState);
            }
            Ok(())
        }
    }

    pub struct Update<'s, 'a, H: Host> {
        table: &'s mut Entry<'a, H>,
        task: BlockAccess<'s, 'a, H>,
        value: Value,
    }

    impl<H: Host> Update<'_, '_, H> {
        pub(super) fn set(self, slot: usize) -> Result<(), Error> {
            *self
                .table
                .items
                .write(&self.task)?
                .get_mut(slot)
                .ok_or(Trap::TableBounds)? = self.value;
            Ok(())
        }

        pub(super) fn grow(
            self,
            delta: usize,
            publish: Option<willclimb_task::Advance<'_>>,
        ) -> impl Future<Output = Result<Growth, Error>> {
            grow(
                self.task,
                &mut self.table.items,
                self.table.declaration.bounds,
                delta,
                self.value,
                publish,
            )
        }
    }

    impl<'a, H: Host> Store<'a, H> {
        /// Type validation can borrow another host view and clear a stop
        /// published by this header. Admit the table before that lookup.
        pub(super) fn table_row(&self, i: usize) -> Result<&Entry<'a, H>, Error> {
            let table = self.tables.at(i)?;
            self.task.check()?;
            Ok(table)
        }

        pub(super) fn table_items(&self, i: usize) -> Result<&[Value], Error> {
            self.tables.at(i)?.items.read(&self.task)
        }

        /// Collect the operands before requesting the writable block.
        /// A host operand read can cancel the task.
        pub(super) fn set_element(
            &mut self,
            addr: usize,
            slot: usize,
            value: Value,
        ) -> Result<(), Error> {
            let task = self.task.blocks();
            Update {
                table: self.tables.edit(&task, addr)?,
                task,
                value,
            }
            .set(slot)
        }

        pub(super) fn get_element(&self, addr: usize, slot: usize) -> Result<Value, Error> {
            let items = self.table_items(addr)?;
            Ok(*items.get(slot).ok_or(Trap::TableBounds)?)
        }

        pub(super) async fn fill_table(
            &mut self,
            addr: usize,
            dst: usize,
            n: usize,
            value: Value,
        ) -> Result<(), Error> {
            let access = self.task.blocks();
            let items = self.tables.items(&access, addr)?;
            let to = range(dst, n, items.len(), Trap::TableBounds)?;
            access.charge(n).await?;
            items.get_mut(to).ok_or(Error::InvalidState)?.fill(value);
            Ok(())
        }

        pub(super) async fn init_table(
            &mut self,
            addr: usize,
            span: Span,
            dst: usize,
            src: usize,
            n: usize,
        ) -> Result<(), Error> {
            let items = self.items.segment(&self.task, span)?;
            let access = self.task.blocks();
            let table = self.tables.items(&access, addr)?;
            let from = range(src, n, items.len(), Trap::TableBounds)?;
            let to = range(dst, n, table.len(), Trap::TableBounds)?;
            access.charge(n).await?;
            let source = items.slice(from)?.values()?;
            let target = table.get_mut(to).ok_or(Error::InvalidState)?;
            for (slot, value) in target.iter_mut().zip(source) {
                *slot = value;
            }
            Ok(())
        }

        pub(super) fn table_size(&self, addr: usize) -> Result<Value, Error> {
            let table = self.table_row(addr)?;
            Ok(super::size(
                table.items.count(),
                table.declaration.bounds.wide(),
            )?)
        }

        pub(super) async fn grow_table(&mut self, addr: usize) -> Result<Value, Error> {
            let task = self.task.blocks();
            let table = self.tables.edit(&task, addr)?;
            let wide = table.declaration.bounds.wide();
            let count =
                super::GrowthDelta::operand(self.stack.values_mut().pop(task.payer())?, wide)?;
            let v = self.stack.values_mut().pop(task.payer())?;
            let super::GrowthDelta::Units(count) = count else {
                return Ok(Growth::Refused.instruction(wide)?);
            };
            let outcome = grow(
                task,
                &mut table.items,
                table.declaration.bounds,
                count,
                v,
                None,
            )
            .await?;
            Ok(outcome.instruction(wide)?)
        }

        pub(super) async fn table_value(
            &mut self,
            export: TableAddr,
            value: Value,
        ) -> Result<Update<'_, 'a, H>, Error> {
            self.check()?;
            self.task.charge(1).await?;
            let t = self.table_row(export.0)?;
            let (owner, ty, location) = (t.owner, t.declaration.ty, core::ptr::from_ref(t).addr());
            if !self.accept(owner, value, ValType::Ref(ty)).await? {
                return Err(Error::Argument);
            }
            // Checking a reference may suspend, but never reserves or moves
            // table storage. Confirm that the mutable host view exposes the
            // same slot and defining type, then keep the writable borrow.
            let task = self.task.blocks();
            let table = self.tables.edit(&task, export.0)?;
            if (
                table.owner,
                table.declaration.ty,
                core::ptr::from_ref(table).addr(),
            ) != (owner, ty, location)
            {
                return Err(Error::InvalidState);
            }
            Ok(Update { table, task, value })
        }
    }
}

#[expect(clippy::inline_modules, reason = "seal the checked operand pair")]
mod inputs {
    use super::{
        Completion, Error, FuncAddr, Host, HostCalls, Step, Store, ValType, Value, add, links, pin,
    };
    use climb_identity::Identity;
    use willclimb_task::{HostRef, HostValue, RawValues, bound};

    /// Authenticate the immutable host slice before disturbing the running
    /// store. The paired JS adapter already owns the store that decoded its
    /// indices. Guest stacks and snapshots never contain host identities.
    #[derive(Clone, Copy)]
    pub struct Arguments<'a>(Source<'a>);

    #[derive(Clone, Copy)]
    pub enum Source<'a> {
        Host(&'a [HostValue]),
        Local(RawValues<'a>),
    }

    impl<'a> Arguments<'a> {
        /// Check arity before walking host operands, so work depends only
        /// on the declared types even for an arbitrarily oversized reply.
        pub(super) fn admit(
            owner: Option<Identity>,
            source: Source<'a>,
            arity: usize,
        ) -> Result<Self, Error> {
            let values = Self(source);
            if values.len() != arity {
                return Err(Error::Argument);
            }
            if let Source::Host(args) = source {
                let owner = owner.ok_or(Error::Exhaustion)?;
                for value in args {
                    if let Value::Ref(r) = value {
                        bound(owner, *r)?;
                    }
                }
            }
            Ok(values)
        }

        pub(super) const fn len(self) -> usize {
            match self.0 {
                Source::Host(args) => args.len(),
                Source::Local(args) => args.len(),
            }
        }

        pub(super) fn get(self, index: usize) -> Result<Value, Error> {
            match self.0 {
                Source::Host(args) => args.get(index).map(|value| value.map_ref(HostRef::raw)),
                Source::Local(args) => args.get(index),
            }
            .ok_or(Error::InvalidState)
        }
    }

    /// The host reports an unsigned waiter count in a Wasm i32.
    /// Admit it against the pending request before consuming the ticket.
    pub struct Woken(i32);

    impl Woken {
        const ARITY: usize = 1;

        pub(super) fn admit(
            store: Option<Identity>,
            values: Source<'_>,
            limit: u32,
        ) -> Result<Self, Error> {
            let Value::I32(count) = Arguments::admit(store, values, Self::ARITY)?.get(0)? else {
                return Err(Error::Argument);
            };
            if count.cast_unsigned() > limit {
                return Err(Error::Argument);
            }
            Ok(Self(count))
        }

        pub(super) const fn value(self) -> Value {
            Value::I32(self.0)
        }
    }

    /// Only a fully checked entry may displace the last return or callback.
    /// Its arguments, target and result arity stay with their original store.
    pub struct Invocation<'s, 'm, 'a, H: Host> {
        store: &'s mut Store<'m, H>,
        addr: FuncAddr,
        inputs: Checked<'a>,
        arity: usize,
    }

    impl<'s, 'm: 'a, 'a, H: Host> Invocation<'s, 'm, 'a, H> {
        pub(super) async fn admit(
            store: &'s mut Store<'m, H>,
            addr: FuncAddr,
            args: Source<'a>,
        ) -> Result<Self, Error> {
            store.check()?;
            // An adapter's numeric address must denote a function that
            // could have escaped its module.
            let (owner, ty) = store
                .reference_type(addr, links::ReferenceSite::Value)?
                .ok_or(Error::Argument)?;
            let (params, results) = store.view(owner)?.signature(ty)?;
            let inputs = Inputs::new(store.identity, owner, args, params)?;
            // Fuel waits here have not touched any frames or result slots.
            let inputs = match inputs.entry(store).await {
                Ok(checked) => checked,
                Err(Error::Argument) => return Err(Error::Argument),
                Err(error) => {
                    store.reentry = super::Reentry::Stopped;
                    return store.finish(Err(error));
                }
            };
            Ok(Self {
                store,
                addr,
                inputs,
                arity: results.len(),
            })
        }

        pub(super) async fn direct(self) -> Result<super::Values<'s>, Error> {
            let complete = pin!(self.start(HostCalls::Direct)).await?;
            complete.results()
        }

        pub(super) async fn step(self) -> Result<Step, Error> {
            let complete = pin!(self.start(HostCalls::Suspend)).await?;
            Ok(complete.publish())
        }

        async fn start(self, calls: HostCalls) -> Result<Completed<'s, 'm, H>, Error> {
            let store = self.store;
            pin!(store.prepare_entry(self.inputs.0.len())).await?;
            let result = match self.inputs.put(store) {
                Ok(()) => {
                    pin!(store.run(Some(self.addr), Completion::Return(self.arity), calls)).await
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(step) => Ok(Completed { store, step }),
                Err(error) => store.finish(Err(error)),
            }
        }
    }

    /// Keep the store unavailable until the caller can observe completion.
    /// A rejected return must not leave completed guest effects open to retry.
    struct Completed<'s, 'm, H: Host> {
        store: &'s mut Store<'m, H>,
        step: Step,
    }

    impl<'s, H: Host> Completed<'s, '_, H> {
        const fn publish(self) -> Step {
            self.store.reentry = super::Reentry::Ready;
            self.step
        }

        fn results(self) -> Result<super::Values<'s>, Error> {
            let Step::Return = self.step else {
                return Err(Error::InvalidState);
            };
            let store = self.store;
            let values =
                Store::visible_values(&store.stack, &store.task, store.visible, store.identity)?;
            store.reentry = super::Reentry::Ready;
            Ok(values)
        }
    }

    /// One entry or callback reply with the arity of its Wasm signature.
    struct Inputs<'a> {
        owner: usize,
        values: Arguments<'a>,
        types: &'a [ValType],
    }

    impl<'a> Inputs<'a> {
        fn new(
            store: Option<Identity>,
            owner: usize,
            values: Source<'a>,
            types: &'a [ValType],
        ) -> Result<Self, Error> {
            let values = Arguments::admit(store, values, types.len())?;
            Ok(Self {
                owner,
                values,
                types,
            })
        }

        async fn entry<H>(self, store: &mut Store<'_, H>) -> Result<Checked<'a>, Error>
        where
            H: Host,
        {
            store.task.charge(add(self.values.len(), 1)?).await?;
            self.check(store).await
        }

        async fn check<H>(self, store: &mut Store<'_, H>) -> Result<Checked<'a>, Error>
        where
            H: Host,
        {
            for (index, ty) in willclimb_types::indexed(self.types) {
                let value = self.values.get(index)?;
                if !store.accept(self.owner, value, *ty).await? {
                    return Err(Error::Argument);
                }
            }
            Ok(Checked(self.values))
        }
    }

    /// Keep the exact immutable slice that passed every result type check.
    /// In particular, no prefix may reach the stack while a later reference
    /// still needs a potentially suspending subtype check.
    struct Checked<'a>(Arguments<'a>);

    impl Checked<'_> {
        fn put<H>(self, store: &mut Store<'_, H>) -> Result<(), Error>
        where
            H: Host,
        {
            for index in 0..self.0.len() {
                store
                    .stack
                    .values_mut()
                    .put(&store.task, self.0.get(index)?)?;
            }
            Ok(())
        }
    }

    /// Keep the selected ticket and its arguments live across all result
    /// credit waits. Consume that selection before installing any value.
    pub async fn deliver<H>(
        selection: super::Reply<'_, '_, H>,
        values: Source<'_>,
    ) -> Result<Step, Error>
    where
        H: Host,
    {
        let store = selection.store;
        let super::Pending::Call(addr) = selection.call.operation() else {
            return Err(Error::InvalidState);
        };
        let f = store.function(addr)?;
        let view = store.view(f.owner)?;
        let (params, results) = view.signature(super::get(view.funcs, f.index)?.ty())?;
        let inputs = Inputs::new(store.identity, f.owner, values, results)?;
        let admitted = inputs.check(store).await?;
        let start = super::sub(selection.call.boundary().values(), params.len())?;
        let room = store
            .stack
            .replace_arguments(
                &mut store.task,
                selection.call.boundary(),
                start,
                admitted.0.len(),
            )
            .await;
        // Cancellation during reservation precedes argument replacement.
        if matches!(room, Err(Error::Cancelled)) {
            return Err(Error::Cancelled);
        }
        store.reentry = if room.is_err() {
            super::Reentry::Stopped
        } else if start < selection.call.boundary().values() {
            super::Reentry::Abandon
        } else {
            super::Reentry::Ready
        };
        store.visible.len = 0;
        store.retire_reply(selection.base)?;
        let result = match room.and_then(|()| admitted.put(store)) {
            Ok(()) => pin!(store.run(None, selection.call.finish(), HostCalls::Suspend)).await,
            Err(error) => Err(error),
        };
        store.finish(result)
    }
}

use core::cmp::Ordering;
use core::pin::pin;

use callbacks::Suspended;
use climb_credit::{Limit, Policy, Resource};
use willclimb_aggregate::{Context, Heap, ObjectLayout, packed};
use willclimb_decode::{Reader, decode};
use willclimb_memory::{PAGE, Writes, address, range, size, zero};
use willclimb_module::{self as module, Error as ParseError, Layout, Limits, Module};
use willclimb_numeric::numeric;
use willclimb_snapshot::{
    Checkpoint, GlobalOrigin, Image, Input, Output, Record, Segment, SnapshotError, SnapshotReader,
    SnapshotWriter, Verification,
};
use willclimb_stack::{Handler, Stack};
use willclimb_storage::Buffer;
use willclimb_task::{
    Block, BlockAccess, EmptyBuffers, Error, Expansion, Host, HostException, HostRef, HostValue,
    Interruptible, List, PendingCallbacks, RawValues, RecordExtent, Records, Registry, Reservation,
    Task, Values, add, ix, mul, resolve, sub,
};
use willclimb_types::{
    AllocationOrdinal, Bounds, Composite, Global, HeapType, Immediate, Import, Init, Instruction,
    IntegerInputs, Item, LimitKind, MemoryBounds, MemoryPages, Mode, Packed, RefType,
    ScalarInitializer, Span, TableBounds, TableElements, TableInit, Type, ValType, indexed,
    opcode as op,
};
use willclimb_value::{
    Binding, EqRef, ExceptionId, Extern, FuncAddr, GlobalAddr, I31, MemoryAddr, Reference,
    SignatureAddr, TableAddr, TagId, Trap, TypeOwner, Value, WrappedId,
};
use willclimb_view::View;

use self::inputs::{Arguments, Source};
use self::links::{Accepted, Identity};
use self::tree::{Children, Edge};

pub use climb_buffer_bytes::HostMirror as Mirror;
pub use climb_mirror::{MemoryId, MirrorId, MirrorPayer, MirrorTransfer};

pub use self::handles::{
    BridgeExports, BridgePayer, CallEntry, ExportError, GlobalEntry, ImportGrant, ImportResolution,
    Instance, MemoryEntry, TableEntry, TagEntry, bridge_global, bridge_memory, bridge_table,
    bridge_tag,
};
pub use self::linear::BridgeMemory;
pub use self::tags::{BridgePayload, bridge_exception_value, bridge_payload};

// The snapshot reader and writer must agree on the order of every list.
// Keep reusable capacity: losing it changes future grant requests.
macro_rules! capacities {
    ($($($path:ident).+ $(=> $kind:path)?),+ $(,)?) => {
        fn write_capacities(&self, out:&mut Output<'_,H,impl SnapshotWriter>) -> Result<(),SnapshotError> {
            $(out.count(self.$($path).+.capacity($($kind)?))?;)+
            Ok(())
        }
        async fn read_capacities(&mut self, input:&mut Input<'_,H,impl SnapshotReader>)->Result<(),SnapshotError>{
            $(self.$($path).+.reserve(&mut self.task,input.count()? $(, $kind)?).await?;)+
            Ok(())
        }
    };
}

// An AA tree of structural group representatives. Use indices into the
// already metered type list, never a host hash or a recursive tree walk.
// No valid list can contain an element at usize::MAX.
const NONE: usize = usize::MAX;
static STORES: climb_identity::Issuer = climb_identity::Issuer::new();
static SUSPENSIONS: climb_identity::Issuer = climb_identity::Issuer::new();

/// Couple storage cells, growth units and host quotas to the declaration.
trait StoreKind: LimitKind {
    type Address: Copy;
    type Cell: Copy + Send + Sync;
    type Epoch<'a>;

    const UNIT: usize;

    fn advance(epoch: Self::Epoch<'_>) -> Option<willclimb_task::Advance<'_>>;

    fn host_limit(host: &impl Host) -> usize;
}

impl StoreKind for MemoryPages {
    type Address = MemoryAddr;
    type Cell = u8;
    type Epoch<'a> = willclimb_task::Advance<'a>;
    const UNIT: usize = PAGE;

    fn advance(epoch: Self::Epoch<'_>) -> Option<willclimb_task::Advance<'_>> {
        Some(epoch)
    }

    fn host_limit(host: &impl Host) -> usize {
        host.limits().map_or(usize::MAX, |l| l.memory_pages)
    }
}

impl StoreKind for TableElements {
    type Address = TableAddr;
    type Cell = Value;
    type Epoch<'a> = Option<willclimb_task::Advance<'a>>;
    const UNIT: usize = 1;

    fn advance(epoch: Self::Epoch<'_>) -> Option<willclimb_task::Advance<'_>> {
        epoch
    }

    fn host_limit(host: &impl Host) -> usize {
        host.limits().map_or(usize::MAX, |l| l.table_elements)
    }
}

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

/// Synchronization is relative to the external mirror.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum SyncDirection {
    Publish,
    Refresh,
}

/// The next action after executing until return, an import or a notification.
/// Use `Store::arguments` for an import and `Store::values` for the last return.
#[derive(Debug, Eq, PartialEq)]
pub enum Step {
    Return,
    Instance(Instance),
    Call(Callback),
    /// Read the current wake request with `Store::notification` and
    /// resume with the number woken as an unsigned i32.
    Notify(Notification),
}

/// The selected import and its operands share one suspension, even if a
/// later call at the same depth targets the same import.
#[derive(Debug, Eq, PartialEq)]
pub struct Callback {
    suspension: Suspension,
    key: u32,
    function: FuncAddr,
    arity: usize,
}

impl Callback {
    pub const fn suspension(&self) -> &Suspension {
        &self.suspension
    }

    pub const fn key(&self) -> u32 {
        self.key
    }

    pub const fn function(&self) -> FuncAddr {
        self.function
    }
}

/// A notification and the suspension that issued it cannot be exchanged.
#[derive(Debug, Eq, PartialEq)]
pub struct Notification {
    suspension: Suspension,
    wake: Wake,
}

impl Notification {
    pub const fn suspension(&self) -> &Suspension {
        &self.suspension
    }
}

/// Wake at most `count` local asynchronous waiters at this byte address.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Wake {
    pub memory: usize,
    pub address: usize,
    pub count: u32,
}

/// Identifies one pending callback across reentry. A later callback can
/// reuse the same depth, function and arguments but not this identity.
#[derive(Eq, PartialEq)]
pub struct Suspension {
    id: climb_identity::Identity,
    base: usize,
}

impl core::fmt::Debug for Suspension {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Suspension { .. }")
    }
}

/// A callback can describe its own import, not authorize a new call to it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureEntry<'s> {
    Func(CallEntry),
    Tag(TagEntry),
    Callback(&'s Callback),
}

/// Concrete type indices are relative to the defining module.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TypeEntry<'s> {
    Signature(SignatureEntry<'s>),
    Global(GlobalEntry),
    Table(TableEntry),
}

/// Only the paired adapter resolves local wire addresses. Read the row once
/// so the type index space and the signature cannot come from different rows.
pub struct BridgeSignature<'a> {
    pub types: &'a [Type],
    pub params: &'a [ValType],
    pub results: &'a [ValType],
}

/// The destination of a value being converted by an adapter. The store
/// owns the concrete type indices; the adapter only needs the position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operand<'s> {
    Parameter(CallEntry, usize),
    Payload(TagEntry, usize),
    TableElement(TableEntry),
    CallbackResult(&'s Suspension, usize),
}

/// Only an equality reference can request an external wrapper.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BridgeValue {
    Value(Value),
    Wrap(EqRef),
}

/// The borrowed store cannot issue another wrapper while the write waits.
/// A cell keeps the new row only after publication. Growth advances this
/// count at the same point as the extent, before retiring host storage.
struct CellInput<'s, 'a, H: Host> {
    store: &'s mut Store<'a, H>,
    retained: usize,
    added: Option<willclimb_task::WrapperIssue>,
}

impl<H: Host> CellInput<'_, '_, H> {
    fn finish<T>(self, result: Result<T, Error>) -> Result<T, Error> {
        // Completed refusals still observe provider stops during revocation.
        // Drop handles abandoned writes and errors without hiding their cause.
        if self.added.is_some()
            && self.retained != self.store.wrapped.count()
            && matches!(
                result,
                Ok(_) | Err(Error::Argument | Error::Trap(Trap::TableBounds))
            )
        {
            self.store
                .wrapped
                .reject_imports(&self.store.task, self.retained)?;
        }
        result
    }
}

impl<H: Host> Drop for CellInput<'_, '_, H> {
    fn drop(&mut self) {
        if let Some(issue) = self.added.take()
            && self.retained != self.store.wrapped.count()
        {
            let _status = self
                .store
                .wrapped
                .abort_wrapper(&mut self.store.task, issue);
        }
    }
}

pub enum TableWrite {
    /// Check the operand before refusing an unrepresentable bridge index.
    OutOfRange,
    Set(usize),
    Grow(usize),
}

/// Indices decoded by the synchronous JS adapter in its own store.
/// Only the checked host API is re-exported to independent embedders.
pub enum BridgeOperand {
    Parameter(SignatureAddr, usize),
    TableElement(TableAddr),
    CallbackResult(FuncAddr, usize),
}

impl BridgeOperand {
    pub async fn check<H>(self, store: &mut Store<'_, H>, value: Value) -> Result<(), Error>
    where
        H: Host,
    {
        let (target, ty) = match self {
            Self::Parameter(target, index) => {
                let (params, _) = store.signature_at(target)?;
                (
                    TypeOwner::Signature(target),
                    *params.get(index).ok_or(Error::Argument)?,
                )
            }
            Self::TableElement(table) => {
                store.check()?;
                (
                    TypeOwner::Table(table),
                    ValType::Ref(store.table_row(table.0)?.declaration.ty),
                )
            }
            Self::CallbackResult(function, index) => {
                let target = SignatureAddr::Func(function);
                let (_, results) = store.signature_at(target)?;
                (
                    TypeOwner::Signature(target),
                    *results.get(index).ok_or(Error::Argument)?,
                )
            }
        };
        let owner = store.owner_index(target)?;
        store.task.charge(1).await?;
        if !store.accept(owner, value, ty).await? {
            return Err(Error::Argument);
        }
        Ok(())
    }
}

/// Replacing arguments can invalidate a live ticket before it is retired.
/// Only abandonment may cross that boundary.
#[derive(Clone, Copy)]
enum Reentry {
    Ready,
    Abandon,
    Stopped,
}

impl Reentry {
    const fn after<T>(result: &Result<T, Error>) -> Self {
        match result {
            Ok(_)
            | Err(
                Error::Trap(_)
                | Error::Exception(_)
                | Error::Exhaustion
                | Error::Unlinkable
                | Error::Argument,
            ) => Self::Ready,
            Err(
                Error::Cancelled
                | Error::Limit(_)
                | Error::Host(_)
                | Error::Allocation
                | Error::Overflow
                | Error::InvalidState
                | Error::Pump(_),
            ) => Self::Stopped,
        }
    }
}

/// The store retains instances, objects and exceptions until dropped.
/// Shared memories and atomics work within one agent. Blocking waits trap.
///
/// A trap ends the call and preserves completed writes. Dropping an
/// unfinished instantiation or invocation can retire the store.
pub struct Store<'a, H: Host> {
    identity: Option<climb_identity::Identity>,
    task: Task<'a, H>,
    reentry: Reentry,
    suspended: PendingCallbacks<H, callbacks::Saved>,
    visible: Span,
    retained: usize,
    published: usize,
    modules: instances::Instances<'a, H>,
    addresses: links::Addresses<H>,
    functions: links::Rows<H, links::Definition>,
    grant_round: links::GrantRound,
    imports: willclimb_task::ImportRows<H, ImportSource>,
    import_types: Option<ImportTypes<'a>>,
    globals: globals::Globals<'a, H>,
    memories: linear::Memories<'a, H>,
    tables: elements::Tables<'a, H>,
    tags: tags::Definitions<H>,
    data: Registry<H, willclimb_task::DataSegment>,
    elements: Registry<H, willclimb_task::ElementSegment>,
    items: Registry<H, willclimb_task::ElementCell>,
    identities: links::Rows<H, Option<Identity>>,
    groups: Groups,
    heap: Heap<H>,
    wrapped: willclimb_task::Wrappers<H>,
    exceptions: Records<H, Exception>,
    restored_exceptions: usize,
    stack: Stack<H>,
}
impl<'a, H: Host> Store<'a, H> {
    pub fn new(host: &'a H, policy: Policy) -> Self {
        Self::empty(Task::new(host, policy), &EmptyBuffers::new(host))
    }

    /// Issue the only authority to retain adapter storage alongside this store.
    /// A later borrow of the store cannot authorize unrecorded adapter bytes.
    pub fn with_retention(host: &'a H, policy: Policy) -> Result<(Self, BridgePayer), Error> {
        BridgePayer::open(Task::new(host, policy))
    }

    fn open(task: Task<'a, H>) -> Result<Self, Error> {
        EmptyBuffers::open(task, Self::empty)
    }

    fn empty(task: Task<'a, H>, source: &EmptyBuffers<'a, H>) -> Self {
        let identity = STORES.issue();
        Self {
            task,
            identity,
            reentry: Reentry::Ready,
            suspended: source.make(PendingCallbacks::new),
            visible: Span { start: 0, len: 0 },
            retained: 0,
            heap: Heap::empty(source),
            stack: Stack::empty(source),
            published: 0,
            modules: source.make(instances::Instances::new),
            addresses: source.make(links::Addresses::new),
            functions: source.make(links::Rows::new),
            grant_round: links::GrantRound::FIRST,
            imports: source.make(Registry::new),
            import_types: None,
            globals: source.make(globals::Globals::new),
            memories: source.make(linear::Memories::new),
            tables: source.make(elements::Tables::new),
            tags: source.make(tags::Definitions::new),
            data: source.make(Registry::new),
            elements: source.make(Registry::new),
            items: source.make(Registry::new),
            identities: source.make(links::Rows::new),
            groups: Groups { root: NONE },
            wrapped: source.make(willclimb_task::Wrappers::new),
            exceptions: Records::empty(source),
            restored_exceptions: 0,
        }
    }

    /// Only entering defined Wasm functions allocates frame slots. The store
    /// retains them across invocations and snapshots, even when idle.
    pub const fn entered_guest(&self) -> bool {
        self.stack.capacity(willclimb_stack::StackExtent::Frames) != 0
    }

    pub const fn spent(&self) -> usize {
        self.task.spent()
    }
    pub const fn live(&self) -> usize {
        self.task.live()
    }
    pub const fn policy(&self) -> &Policy {
        self.task.policy()
    }

    /// Pair each instance image with its catalog hint in restore order.
    /// The hint still needs checking against the host's module catalog.
    pub fn sources(
        &self,
    ) -> Result<impl ExactSizeIterator<Item = (&'a [u8], Option<usize>)>, Error> {
        Ok(self
            .instances()?
            .iter()
            .map(|row| (row.view.bytes, row.image.catalog_id())))
    }

    fn instances(&self) -> Result<&[Linked<'a>], Error> {
        self.check()?;
        self.registry()?.ordered()
    }

    /// Portion of live storage published by the store's adapter.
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
    ) -> Result<Result<Module<H>, ModuleRejection>, Error> {
        pin!(self.parse_parts(&[bytes], remaining)).await
    }

    /// Parse a binary from borrowed pieces under the same limits as `parse`.
    /// A generated module can frame a large payload without staging a copy.
    pub async fn parse_parts(
        &mut self,
        parts: &[&[u8]],
        remaining: &mut Limits,
    ) -> Result<Result<Module<H>, ModuleRejection>, Error> {
        self.check()?;
        let host = self.task.host();
        let mut credit = ParseCredit {
            limit: Resource::MemoryBytes,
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
        let limit = credit.limit;
        self.check()?;
        let rejection = match result {
            Ok(module) => return Ok(Ok(module)),
            Err(ParseError::Invalid) => ModuleRejection::Invalid,
            Err(ParseError::Malformed) => ModuleRejection::Malformed,
            Err(ParseError::Disallowed) => ModuleRejection::Disallowed,
            Err(ParseError::Limit) => return Err(Error::Limit(limit)),
            Err(ParseError::Cancelled) => return Err(Error::Cancelled),
            Err(ParseError::Capacity) => return Err(Error::Overflow),
            Err(ParseError::Allocation) => return Err(Error::Allocation),
        };
        Ok(Err(rejection))
    }
    /// Meter adapter work without retaining storage.
    pub async fn charge(&mut self, fuel: u64) -> Result<(), Error> {
        self.check()?;
        self.task.charge(extent(fuel)?).await
    }

    /// Meter work and admit storage for an object snapshotted alongside
    /// the store. Work already performed stays charged on failure.
    pub async fn admit_retention(
        &mut self,
        payer: &BridgePayer,
        fuel: u64,
        bytes: usize,
    ) -> Result<Retention<'_, H>, Error> {
        self.check()?;
        payer.check(self)?;
        let total = add(self.retained, bytes)?;
        self.task.charge(extent(fuel)?).await?;
        let host = self.task.host();
        let memory = self.task.admit_memory(bytes).await?;
        Ok(Retention {
            host,
            memory,
            retained: &mut self.retained,
            total,
        })
    }

    /// Capture one idle store. Authenticate the returned checkpoint and
    /// stream together. Code and host authority come from the restoring host.
    pub fn snapshot(&self, writer: &mut impl SnapshotWriter) -> Result<Checkpoint, SnapshotError> {
        self.check()?;
        if self.suspended.count() != 0 {
            return Err(Error::InvalidState.into());
        }
        if writer.peer_cancelled() {
            return Err(Error::Cancelled.into());
        }
        let instances = self.instances()?;
        let mut out = Output::new(&self.task, writer)?;
        out.count(instances.len())?;
        self.write_capacities(&mut out)?;
        out.count(self.retained)?;
        for (owner, linked) in indexed(instances) {
            self.write_instance(owner, linked, &mut out)?;
        }
        let objects = self.heap.capture(&self.task, &mut || out.check_peer())?;
        out.count(objects.len())?;
        for obj in objects {
            let record = obj?;
            let obj = record.header();
            out.count(obj.owner)?;
            out.count(ix(obj.ty)?)?;
            out.count(obj.fields.len)?;
            for value in record.values() {
                out.put(Record::Value(value))?;
            }
        }
        let wrapped = self.wrappers()?;
        out.count(wrapped.len())?;
        for r in wrapped {
            out.put(Record::Value(Value::Ref(Reference::Eq(r?))))?;
        }
        let exceptions = self
            .exceptions
            .capture(&self.task, &mut || out.check_peer())?;
        out.count(exceptions.len())?;
        for ex in exceptions {
            let ex = ex?;
            out.count(ex.header().tag.0)?;
            for value in ex.values() {
                out.put(Record::Value(value))?;
            }
        }
        out.finish()
    }

    fn write_instance(
        &self,
        owner: usize,
        linked: &Linked<'a>,
        out: &mut Output<'_, H, impl SnapshotWriter>,
    ) -> Result<(), SnapshotError> {
        // Import and resource lookup can make another host loan before
        // issuing a record. Admit the address on the same capture.
        let resolve = |item, out: &mut Output<'_, H, _>| -> Result<_, Error> {
            let addr = self.addresses.get(&self.task, linked.slot(item)?)?;
            out.check_peer()?;
            Ok(addr)
        };
        let v = linked.view;
        if linked.source() == owner {
            out.put(Record::Bytes(v.bytes))?;
        } else {
            out.count(linked.source())?;
        }
        let mut memories = 0;
        let mut tables = 0;
        for imp in v.imports {
            let addr = resolve(imp.item, out)?;
            let binding = match imp.item {
                Item::Func(i) => {
                    let f = self.function_with_peer(FuncAddr(addr), &mut || out.check_peer())?;
                    if f.owner == owner && f.index == i {
                        Binding::Host(f.host.ok_or(Error::InvalidState)?)
                    } else {
                        Binding::Store(Extern::Func(FuncAddr(addr)))
                    }
                }
                Item::Memory(_) => {
                    memories = add(memories, 1)?;
                    Binding::Store(Extern::Memory(MemoryAddr(addr)))
                }
                Item::Table(_) => {
                    tables = add(tables, 1)?;
                    Binding::Store(Extern::Table(TableAddr(addr)))
                }
                Item::Tag(_) => Binding::Store(Extern::Tag(TagId(addr))),
                Item::Global(_) => {
                    let (var, origin) = self.global_definition(addr)?;
                    if var.owner == owner {
                        if !matches!(origin, globals::Origin::Imported) {
                            return Err(Error::InvalidState.into());
                        }
                        out.put(Record::Value(var.value))?;
                        continue;
                    }
                    Binding::Store(Extern::Global(GlobalAddr(addr)))
                }
            };
            out.put(Record::Binding(binding))?;
        }
        for (i, global) in indexed(v.globals) {
            if global.init().is_some() {
                let addr = resolve(Item::Global(index(i)?), out)?;
                let (var, origin) = self.global_definition(addr)?;
                if matches!(origin, globals::Origin::Defined(GlobalOrigin::Host)) {
                    out.count(owner)?;
                }
                out.put(Record::Value(var.value))?;
            }
        }
        for i in memories..v.memories.len() {
            let addr = resolve(Item::Memory(index(i)?), out)?;
            let mem = self.memory_row(addr)?;
            let mirror = mem.binding();
            out.count(usize::from(mirror.is_some()))?;
            out.count(mem.epoch())?;
            if let Some((binding, pending)) = mirror {
                out.count(ix(binding.id.owner())?)?;
                out.count(ix(binding.id.view())?)?;
                out.count(binding.epoch)?;
                out.count(binding.len)?;
                out.count(pending.start)?;
                out.count(pending.end)?;
            }
            out.put(Record::Bytes(mem.read(&self.task)?))?;
        }
        for i in tables..v.tables.len() {
            let addr = resolve(Item::Table(index(i)?), out)?;
            let table = self.table_row(addr)?;
            out.check_peer()?;
            let items = table.items.read(&self.task)?;
            out.count(items.len())?;
            out.values(items)?;
        }
        for (i, data) in indexed(v.data) {
            out.segment(
                Segment::Data(data),
                self.data.dropped(&self.task, add(linked.data, i)?)?,
            )?;
        }
        for (i, e) in indexed(v.elements) {
            let seg = self
                .elements
                .element(&self.task, add(linked.elements, i)?, e)?;
            out.segment(Segment::Element(e), seg.len == 0)?;
            let span = Span {
                start: seg.start,
                len: e.items.len,
            };
            let items = self.items.segment(&self.task, span)?;
            // An empty segment has no value write to observe a stop.
            out.check_peer()?;
            for value in items.values()? {
                out.put(Record::Value(value))?;
            }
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
    /// The final instance needs no new entries. At the memory limit,
    /// name pairs that fit in one row may instead consume verification
    /// work per binding. For longer names a bounded, metered search
    /// can also show that the image has no later instance.
    #[expect(
        clippy::manual_async_fn,
        reason = "check Send here and expose the bound to every host callback"
    )]
    pub fn restore(
        host: &'a H,
        policy: Policy,
        checkpoint: &Checkpoint,
        modules: &[&'a Module<H>],
        reader: &mut impl SnapshotReader,
        mut authorize: impl FnMut(Instance, &str, &str, u32) -> Option<u32> + Send,
    ) -> impl Future<Output = Result<Self, SnapshotError>> + Send {
        async move {
            // Keep direct restore on one frame, without a nested catalog future.
            let (input, task) = Input::new(host, reader, checkpoint, policy)?;
            let mut store = Self::open(task)?;
            let result = pin!(store.read_snapshot(modules, input, &mut authorize)).await;
            store.end_restore(result, authorize)?;
            Ok(store)
        }
    }

    fn end_restore(
        &mut self,
        result: Result<(), SnapshotError>,
        authorize: impl FnMut(Instance, &str, &str, u32) -> Option<u32>,
    ) -> Result<(), SnapshotError> {
        if self.task.exceeded_saved_extent() {
            return Err(SnapshotError::Identity);
        }
        result?;
        self.task.end_restore().ok_or(SnapshotError::Identity)?;
        self.restored_exceptions = self.exceptions.rows().count();
        // Teardown of a host callback can change cancellation in either direction.
        self.task.check()?;
        drop(authorize);
        self.task.check()?;
        Ok(())
    }

    async fn read_snapshot(
        &mut self,
        modules: &[&'a Module<H>],
        mut input: Input<'_, H, impl SnapshotReader>,
        authorize: &mut Authorizer<'_>,
    ) -> Result<(), SnapshotError> {
        if input.count()? != modules.len() {
            return Err(SnapshotError::Identity);
        }
        self.task.bound(Resource::Modules, modules.len())?;
        pin!(self.read_capacities(&mut input)).await?;
        self.retained = input.count()?;
        self.task.admit_memory(self.retained).await?.commit();
        {
            let mut names = ImportNames::new(self.task.host(), modules);
            let mut alternate = None;
            let mut difference = None;
            while let Some(module) = names.next_instance() {
                pin!(self.read_instance(
                    module,
                    &mut input,
                    &mut names,
                    authorize,
                    &mut alternate,
                    &mut difference
                ))
                .await?;
            }
        }
        self.read_heap(&mut input)?;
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
        heap => RecordExtent::Rows,
        heap => RecordExtent::Cells,
        wrapped,
        exceptions => RecordExtent::Rows,
        exceptions => RecordExtent::Cells,
        stack => willclimb_stack::StackExtent::Operands,
        stack => willclimb_stack::StackExtent::Frames,
        stack => willclimb_stack::StackExtent::Labels,
        suspended,
        imports,
    );

    async fn read_instance(
        &mut self,
        module: &'a Module<H>,
        input: &mut Input<'_, H, impl SnapshotReader>,
        names: &mut ImportNames<'_, 'a, H>,
        authorize: &mut Authorizer<'_>,
        alternate: &mut Option<retirement::Alternate>,
        difference: &mut Option<instances::Difference>,
    ) -> Result<(), SnapshotError> {
        let admission = self.admit(module)?;
        let v = admission.module.view();
        let owner = pin!(admission.restore(input)).await?;
        let functions = self.functions.count();
        for site in self.restored_imports(owner, &v)? {
            let item = site.item();
            let binding = match input.binding(item)? {
                willclimb_snapshot::Import::Immutable(index, value) => {
                    let global = v.globals.get(ix(index)?).ok_or(SnapshotError::Identity)?;
                    if global.mutable() || global.init().is_some() {
                        return Err(SnapshotError::Identity);
                    }
                    // The payload can name objects decoded later. Check their
                    // types in check_values, but never allow a future function.
                    let value = ValueSource::HostGlobal { functions }.admit(value)?;
                    self.install_import(owner, index, global, value)?;
                    continue;
                }
                willclimb_snapshot::Import::Alias(alias) => Binding::Store(alias),
                willclimb_snapshot::Import::Host(revoked) => {
                    let (namespace, name) = names.get(&mut self.task, module, site).await?;
                    self.task.check()?;
                    let instance = self.handle(owner)?;
                    let renewed =
                        revoked.authorize(|key| authorize(instance, namespace, name, key));
                    self.task.check()?;
                    renewed?
                }
            };
            match self
                .bind_import(owner, item, handles::Source::Granted(binding))
                .await?
            {
                ImportLink::Bound => {}
                ImportLink::Rejected => return Err(SnapshotError::Identity),
            }
        }
        {
            let linked = *self.module_row(owner)?;
            self.define_functions(&linked).await?;
        }
        if v.globals.first().is_some_and(|g| g.init().is_none()) {
            self.compare_scalar_imports(owner, difference)?;
        }
        self.read_globals(owner, &v, input)?;
        self.read_blocks(owner, input).await?;
        retirement::read(owner, &v, self, input, alternate)
    }

    fn element_source(&self, owner: usize, bytes: &[u8], init: Init) -> Result<ValueSource, Error> {
        match init.function_index() {
            Some(index) => Ok(ValueSource::Fixed(Value::Ref(Reference::Func(
                self.func_addr(owner, index)?,
            )))),
            None if init.root().is_some() => Ok(ValueSource::Saved),
            None => self.initializer_source(owner, bytes, init.offset()),
        }
    }

    fn initializer_source(
        &self,
        owner: usize,
        bytes: &[u8],
        pc: usize,
    ) -> Result<ValueSource, Error> {
        let first = decode(bytes, pc)?;
        if bytes.get(first.next).copied().and_then(op::single) == Some(op::END) {
            return self.scalar_source(owner, first);
        }
        if let Some(operand) = self.fixed_operand(owner, bytes, first)?
            && bytes.get(operand.next).copied().and_then(op::single) == Some(op::END)
        {
            return Ok(ValueSource::Fixed(operand.value));
        }
        Ok(ValueSource::Saved)
    }

    // Dependencies may also name earlier verified definitions.
    fn same_integer_inputs(
        &mut self,
        owner: usize,
        first: usize,
        bytes: &[u8],
        pc: usize,
        inputs: IntegerInputs,
    ) -> Result<bool, Error> {
        let i = match inputs {
            IntegerInputs::LeadingGlobal => {
                let ins = decode(bytes, pc)?;
                let (op::GLOBAL_GET, Immediate::U32(i)) = (ins.op, ins.arg) else {
                    return Err(Error::InvalidState);
                };
                i
            }
            IntegerInputs::SingleGlobal(i) => u32::from(i),
            IntegerInputs::Consecutive(start, more) => {
                for offset in 0..=more.get() {
                    let index = u32::from(start).saturating_add(u32::from(offset));
                    if !self.equal_integer(owner, first, index)? {
                        return Ok(false);
                    }
                }
                self.task.charge_restore(usize::from(more.get()))?;
                return Ok(true);
            }
            IntegerInputs::Subset { first: base, later } => {
                let mut rest = (u32::from(later.get()) << 1) | 1;
                while rest != 0 {
                    let i = u32::from(base)
                        .checked_add(rest.trailing_zeros())
                        .ok_or(Error::InvalidState)?;
                    if !self.equal_integer(owner, first, i)? {
                        // Replay pays for every distinct global.get.
                        return Ok(false);
                    }
                    rest &= rest.wrapping_sub(1);
                }
                // A slot pays for one comparison. Charge the other reads
                // once each when they replace a longer verification walk.
                self.task.charge_restore(ix(later.get().count_ones())?)?;
                return Ok(true);
            }
            IntegerInputs::Image => return Ok(true),
            IntegerInputs::Globals => return Ok(false),
        };
        self.equal_integer(owner, first, i)
    }

    fn equal_integer(&self, owner: usize, first: usize, i: u32) -> Result<bool, Error> {
        let item = Item::Global(i);
        let current = self.variable(self.addr(owner, item)?)?;
        let source = self.variable(self.addr(first, item)?)?;
        self.task.check()?;
        Ok(current.value == source.value)
    }

    // Imports may alias any earlier address. Count back from the final
    // definition in this instance's contiguous suffix.
    fn local_definition(
        &self,
        owner: usize,
        view: &View<'_>,
        addr: GlobalAddr,
    ) -> Result<u32, Error> {
        let last = sub(view.globals.len(), 1)?;
        let end = self.addr(owner, Item::Global(index(last)?))?;
        index(sub(last, sub(end, addr.0)?)?)
    }

    fn integer_expression(
        &mut self,
        owner: usize,
        bytes: &[u8],
        mut pc: usize,
    ) -> Result<VerifiedInteger, Error> {
        let first = self.modules.get(owner)?.source();
        loop {
            // The binary pays for one walk of disjoint instructions. Aliases
            // with instance-specific inputs pay for any additional walks.
            if first != owner {
                self.task.charge_restore(1)?;
            }
            let ins = decode(bytes, pc)?;
            let value = match ins.op {
                op::END if self.stack.values().count() == 1 => {
                    return match self.stack.values_mut().pop(&self.task)? {
                        Value::I32(n) => Ok(VerifiedInteger::I32(n)),
                        Value::I64(n) => Ok(VerifiedInteger::I64(n)),
                        Value::Ref(_) | Value::F32(_) | Value::F64(_) | Value::V128(_) => {
                            Err(Error::InvalidState)
                        }
                    };
                }
                // Only inverse conversions can follow the immediate. Stop at
                // its payload without issuing or searching for a wrapper.
                op::REF_I31 if self.stack.values().count() == 1 => {
                    let bits = self.stack.values_mut().pop(&self.task)?.i32()?;
                    return Ok(VerifiedInteger::I31(I31::from_i32(bits)));
                }
                op::I32_CONST
                | op::I64_CONST
                | op::GLOBAL_GET
                | op::I32_ADD
                | op::I32_SUB
                | op::I32_MUL
                | op::I64_ADD
                | op::I64_SUB
                | op::I64_MUL => self.scalar_step(owner, ins)?.ok_or(Error::InvalidState)?,
                _ => return Err(Error::InvalidState),
            };
            self.stack.values_mut().put(&self.task, value)?;
            pc = ins.next;
        }
    }

    // Evaluate only deterministic, non-allocating initializer operations.
    // Instantiation paid for the peak stack depth before issuing the object.
    fn scalar_step(&mut self, owner: usize, ins: Instruction) -> Result<Option<Value>, Error> {
        let value = match ins.op {
            op::I32_ADD | op::I32_SUB | op::I32_MUL | op::I64_ADD | op::I64_SUB | op::I64_MUL => {
                let mut inputs = self.stack.values_mut().inputs(&self.task)?;
                numeric(ins.op, || inputs.take())?
            }
            op::REF_I31 => {
                let bits = self.stack.values_mut().pop(&self.task)?.i32()?;
                Value::Ref(Reference::Eq(EqRef::I31(I31::from_i32(bits))))
            }
            _ => {
                let ValueSource::Fixed(value) = self.scalar_source(owner, ins)? else {
                    return Ok(None);
                };
                value
            }
        };
        Ok(Some(value))
    }

    // Consume one scalar or binary integer expression and its optional
    // ref.i31 before considering a longer initializer walk.
    fn fixed_operand(
        &self,
        owner: usize,
        bytes: &[u8],
        left: Instruction,
    ) -> Result<Option<FixedOperand>, Error> {
        let ValueSource::Fixed(lhs) = self.scalar_source(owner, left)? else {
            return Ok(None);
        };
        let mut operand = FixedOperand {
            value: lhs,
            next: left.next,
        };
        let mut right = decode(bytes, operand.next)?;
        if matches!(lhs, Value::I32(_) | Value::I64(_))
            && matches!(right.op, op::I32_CONST | op::I64_CONST | op::GLOBAL_GET)
        {
            let binary = decode(bytes, right.next)?;
            if matches!(
                binary.op,
                op::I32_ADD | op::I32_SUB | op::I32_MUL | op::I64_ADD | op::I64_SUB | op::I64_MUL
            ) && let ValueSource::Fixed(rhs) = self.scalar_source(owner, right)?
            {
                let mut operands = [rhs, lhs].into_iter();
                let value = numeric(binary.op, || operands.next().ok_or(Trap::InvalidState))?;
                operand = FixedOperand {
                    value,
                    next: binary.next,
                };
                right = decode(bytes, operand.next)?;
            }
        }
        if let (op::REF_I31, Value::I32(n)) = (right.op, operand.value) {
            operand = FixedOperand {
                value: Value::Ref(Reference::Eq(EqRef::I31(I31::from_i32(n)))),
                next: right.next,
            };
        }
        Ok(Some(operand))
    }

    fn scalar_source(&self, owner: usize, ins: Instruction) -> Result<ValueSource, Error> {
        let value = match (ins.op, ins.arg) {
            (op::REF_FUNC, Immediate::U32(idx)) => {
                Value::Ref(Reference::Func(self.func_addr(owner, idx)?))
            }
            (op::GLOBAL_GET, Immediate::U32(idx)) => {
                let prior = self.variable(self.addr(owner, Item::Global(idx))?)?;
                if prior.ty.mutable() {
                    return Ok(ValueSource::Saved);
                }
                prior.value
            }
            _ => return Ok(literal(ins).map_or(ValueSource::Saved, ValueSource::Fixed)),
        };
        Ok(ValueSource::Fixed(value))
    }

    async fn read_blocks(
        &mut self,
        owner: usize,
        input: &mut Input<'_, H, impl SnapshotReader>,
    ) -> Result<(), SnapshotError> {
        let v = self.view(owner)?;
        for i in 0..v.memories.len() {
            let index = index(i)?;
            let declaration = linear::Declaration::new(&v, index)?;
            if self.bound(owner, Item::Memory(index))? {
                let addr = self.addr(owner, Item::Memory(index))?;
                self.memories
                    .import(&self.task, addr, declaration.bounds())?;
                continue;
            }
            let addr = self
                .memories
                .restore(&mut self.task, declaration, input)
                .await?;
            self.bind(owner, index, Extern::Memory(addr))?;
        }
        for (i, t) in indexed(v.tables) {
            let index = index(i)?;
            if self.bound(owner, Item::Table(index))? {
                let addr = self.addr(owner, Item::Table(index))?;
                self.tables.import(&self.task, addr, t.bounds)?;
                continue;
            }
            let addr = self.tables.restore(&mut self.task, owner, t, input).await?;
            self.bind(owner, index, Extern::Table(addr))?;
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
            let layout = ObjectLayout::decode(owner, self.view(owner)?, ty, len)
                .ok_or(SnapshotError::Identity)?;
            let mut fields = input.payload(len)?;
            self.heap
                .append(&mut self.task, &layout, SnapshotError::Identity, |_, _| {
                    fields.value()
                })?;
            fields.finish()?;
        }
        self.read_wrappers(input.wrapper_count()?, input)?;
        for _ in 0..input.count()? {
            let tag = TagId(input.count()?);
            let t = self.tag(tag)?;
            let len = self
                .view(t.owner)?
                .signature(t.ty)
                .map_err(Error::from)?
                .0
                .len();
            let mut arguments = input.payload(len)?;
            self.task
                .record(&mut self.exceptions, len, |_, _| arguments.value(), tag)?;
            arguments.finish()?;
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
        let mut globals = ConstructorPrefix::default();
        for i in 0..self.globals.count() {
            let (g, origin) = self.global_definition(i)?;
            self.expect_value(g.owner, g.value, g.ty.ty()).await?;
            if matches!(origin, globals::Origin::Defined(GlobalOrigin::Module)) {
                self.check_projection(
                    g.owner,
                    IntegerSite::Wrapped(GlobalAddr(i)),
                    g.ty.scalar_initializer().as_ref(),
                    g.value,
                )?;
            }
            if let Some(root) = g.ty.constructor() {
                globals = globals.advance(self, g.owner, root.root(), g.value)?;
            }
        }
        for i in self.tables.indices() {
            let t = self.table_row(i)?;
            let (owner, ty, len) = (t.owner, ValType::Ref(t.declaration.ty), t.items.count());
            for j in 0..len {
                self.expect_value(
                    owner,
                    *self.table_items(i)?.get(j).ok_or(Error::InvalidState)?,
                    ty,
                )
                .await?;
            }
        }
        let mut elements = ConstructorPrefix::default();
        for owner in 0..self.published {
            let m = self.modules.get(owner)?;
            for (i, e) in indexed(m.view.elements) {
                let span = self.elements.element(&self.task, add(m.elements, i)?, e)?;
                for (j, init) in indexed(m.view.items(e.items).map_err(Error::from)?) {
                    let value = self
                        .items
                        .segment(
                            &self.task,
                            Span {
                                start: span.start,
                                len: e.items.len,
                            },
                        )?
                        .at(j)?;
                    self.expect_value(owner, value, ValType::Ref(e.ty)).await?;
                    self.check_projection(
                        owner,
                        IntegerSite::Element(i, j),
                        init.scalar_initializer().as_ref(),
                        value,
                    )?;
                    if let Some(root) = init.root() {
                        elements = elements.advance(self, owner, root, value)?;
                    }
                }
            }
        }
        self.check_objects().await
    }

    // Each validated constant conversion preserves one payload. The saved
    // value already belongs to its declared hierarchy. Compare identities
    // across the two hierarchies without issuing or searching for wrappers.
    fn check_projection(
        &mut self,
        owner: usize,
        site: IntegerSite,
        source: Option<&ScalarInitializer>,
        value: Value,
    ) -> Result<(), SnapshotError> {
        let expected = match source {
            Some(ScalarInitializer::WrappedInteger(pc, inputs)) => {
                let v = self.view(owner)?;
                self.integer_initializer(owner, &v, site, *inputs, *pc)?
            }
            Some(ScalarInitializer::Converted(pc)) => {
                // Excluding constructors and ref.i31 leaves only ref.null
                // and an earlier immutable global as reference sources.
                let first = decode(self.view(owner)?.bytes, *pc).map_err(Error::from)?;
                let ValueSource::Fixed(source) = self.scalar_source(owner, first)? else {
                    return Err(SnapshotError::Identity);
                };
                source
            }
            Some(ScalarInitializer::Integer(_)) | None => return Ok(()),
        };
        if self.payload(expected)? != self.payload(value)? {
            return Err(SnapshotError::Identity);
        }
        Ok(())
    }

    fn payload(&self, value: Value) -> Result<Reference, Error> {
        Ok(match value.reference()? {
            Reference::InternalExtern(id) => Reference::Eq(self.unwrap_extern(id)?),
            Reference::Extern(key) => Reference::Host(key),
            reference @ (Reference::Eq(_) | Reference::Host(_) | Reference::Null) => reference,
            Reference::Func(_) | Reference::Exn(_) => return Err(Error::InvalidState),
        })
    }

    // The result type has already been checked. An external constructor
    // result must name the registered wrapper for this exact allocation.
    fn constructor_object(&self, value: Value) -> Result<usize, SnapshotError> {
        let Value::Ref(r) = value else {
            return Err(SnapshotError::Identity);
        };
        let reference = match r {
            Reference::Eq(reference) => reference,
            Reference::InternalExtern(id) => self.unwrap_extern(id)?,
            Reference::Null
            | Reference::Extern(_)
            | Reference::Host(_)
            | Reference::Func(_)
            | Reference::Exn(_) => return Err(SnapshotError::Identity),
        };
        match reference {
            EqRef::Struct(id) | EqRef::Array(id) => Ok(id),
            EqRef::I31(_) => Err(SnapshotError::Identity),
        }
    }

    // Fresh roots occupy strictly increasing ordinals. Merge direct
    // constructors into the existing interruptible object walk so each
    // field is fetched once and compared on the same charged read.
    fn next_constructor(
        &self,
        rows: &mut ConstructorRows,
    ) -> Result<Option<(usize, usize, PendingFields<'a>)>, SnapshotError> {
        while rows.owner < self.published {
            self.task.check()?;
            let owner = rows.owner;
            let v = self.view(owner)?;
            if let Some(tree) = &mut rows.tree {
                let (id, fields) = tree.advance(&v, || self.task.check())?;
                if tree.ids.is_empty() {
                    rows.tree = None;
                }
                return Ok(Some((id, owner, fields)));
            }
            // Raw imports occupy rows but have no constructors. Local
            // constructors precede this owner's elements.
            let global = if rows.item == 0 && rows.global < self.globals.count() {
                Some(self.variable(rows.global)?)
            } else {
                None
            };
            let (pc, terminal, value, site) = if let Some(g) = global
                && g.owner == owner
            {
                let addr = GlobalAddr(rows.global);
                rows.global = add(rows.global, 1)?;
                let Some((_, end)) = g.ty.allocation().map_err(Error::from)? else {
                    continue;
                };
                (
                    g.ty.init().ok_or(Error::InvalidState)?.pc(),
                    end,
                    g.value,
                    ConstructorSite::Global(addr),
                )
            } else if let Some(item) = v.items.get(rows.item) {
                let index = rows.item;
                rows.item = add(index, 1)?;
                let Some(end) = item.allocation().map_err(Error::from)? else {
                    continue;
                };
                // All vectors, including dropped ones, partition the
                // instance's flat declaration and saved reference slices.
                let span = Span {
                    start: rows.base,
                    len: v.items.len(),
                };
                (
                    item.offset(),
                    end,
                    self.items.segment(&self.task, span)?.at(index)?,
                    ConstructorSite::Item(index),
                )
            } else {
                rows.owner = add(owner, 1)?;
                rows.base = add(rows.base, v.items.len())?;
                rows.item = 0;
                continue;
            };
            let id = self.constructor_object(value)?;
            let body = {
                let mut operator = terminal;
                let mut ins = decode(v.bytes, terminal).map_err(Error::from)?;
                let object = self.heap.objects().get(&self.task, id)?;
                if matches!(ins.op, op::I32_CONST | op::GLOBAL_GET) {
                    let ValueSource::Fixed(Value::I32(length)) = self.scalar_source(owner, ins)?
                    else {
                        return Err(SnapshotError::Identity);
                    };
                    if ix(length.cast_unsigned())? != object.fields.len {
                        return Err(SnapshotError::Identity);
                    }
                    operator = ins.next;
                    ins = decode(v.bytes, operator).map_err(Error::from)?;
                }
                let ty = match (ins.op, ins.arg) {
                    (
                        op::STRUCT_NEW
                        | op::STRUCT_NEW_DEFAULT
                        | op::ARRAY_NEW
                        | op::ARRAY_NEW_DEFAULT,
                        Immediate::U32(ty),
                    ) => ty,
                    (op::ARRAY_NEW_FIXED, Immediate::Pair(ty, n))
                        if ix(n)? == object.fields.len =>
                    {
                        ty
                    }
                    _ => return Err(SnapshotError::Identity),
                };
                if object.ty != ty {
                    return Err(SnapshotError::Identity);
                }
                ConstructorBody { pc, operator }
            };
            let start = rows.end;
            if id < start {
                return Err(SnapshotError::Identity);
            }
            rows.end = add(id, 1)?;
            // Each literal in a constructor tree ends up in one field.
            // Successive roots admit disjoint ranges of saved object cells,
            // bounding even an unsuccessful scan of a computed initializer.
            let first = self.heap.objects().get(&self.task, start)?.fields.start;
            let last = self.heap.objects().get(&self.task, id)?.fields;
            let cells = sub(add(last.start, last.len)?, first)?;
            if let Some(tree) =
                ConstructorTree::read(&v, body, start, rows.end, cells, || self.task.check())?
            {
                rows.tree = Some(tree);
                continue;
            }
            return Ok(Some((id, owner, PendingFields::Computed(body, site))));
        }
        if rows.global != self.globals.count() || rows.base != self.items.count() {
            return Err(SnapshotError::Identity);
        }
        Ok(None)
    }

    // Without imported globals, numeric constructor inputs and array
    // lengths are fixed. Use the first allocation when another replay
    // would exceed the alias allowance. Even retired vectors retain their
    // references in the contiguous item list.
    fn sibling_fields(
        &self,
        owner: usize,
        site: ConstructorSite,
        ty: u32,
        length: usize,
    ) -> Result<Option<SiblingFields>, SnapshotError> {
        let image = self.modules.at(owner)?;
        let first = image.source();
        if first >= owner {
            return Ok(None);
        }
        let Some(inputs) = image.sibling_inputs() else {
            return Ok(None);
        };
        let value = match site {
            ConstructorSite::Global(address) => {
                let local = self.local_definition(owner, &image.view, address)?;
                self.variable(self.addr(first, Item::Global(local))?)?.value
            }
            ConstructorSite::Item(item) => {
                let declaration = image.view.elements.first().ok_or(SnapshotError::Identity)?;
                let prior = self.modules.get(first)?;
                let span = self
                    .elements
                    .element(&self.task, prior.elements, declaration)?;
                self.items
                    .segment(
                        &self.task,
                        Span {
                            start: span.start,
                            len: image.view.items.len(),
                        },
                    )?
                    .at(item)?
            }
        };
        let id = self.constructor_object(value)?;
        let obj = self.heap.objects().get(&self.task, id)?;
        if obj.owner != first || obj.ty != ty || obj.fields.len != length {
            return Err(SnapshotError::Identity);
        }
        Ok(Some(SiblingFields {
            id,
            fields: obj.fields,
            inputs,
        }))
    }

    // Replay only within the validated allocating operator. A nested
    // allocation or conversion ends the proof, without executing it.
    fn computed_fields(
        &mut self,
        owner: usize,
        ty: u32,
        length: usize,
        mut body: ConstructorBody,
    ) -> Result<Option<RootFields>, Error> {
        if self.stack.values().count() != 0 {
            return Err(Error::InvalidState);
        }
        let bytes = self.view(owner)?.bytes;
        let terminal = decode(bytes, body.operator)?.op;
        let array = matches!(terminal, op::ARRAY_NEW | op::ARRAY_NEW_DEFAULT);
        // One disjoint walk is covered by the binary. Subsequent instances
        // have only the original allowance for each fixed operand (two
        // reads, an integer operator and ref.i31). Replaying more could
        // make a genuine image exceed its saved verification ceiling.
        let alias = self.modules.get(owner)?.source() != owner;
        let mut included = mul(if array { 2 } else { length }, 4)?;
        while body.pc < body.operator {
            if alias {
                if included == 0 {
                    break;
                }
                included = sub(included, 1)?;
            }
            let ins = decode(bytes, body.pc)?;
            // These conversions preserve the payload and stack height.
            // The verified field type fixes the final reference hierarchy.
            // Resolve the saved wrapper when comparing, without interning
            // or charging fresh guest storage during restore.
            if matches!(ins.op, op::ANY_CONVERT_EXTERN | op::EXTERN_CONVERT_ANY) {
                self.task.check()?;
                body.pc = ins.next;
                continue;
            }
            let Some(value) = self.scalar_step(owner, ins)? else {
                break;
            };
            self.stack.values_mut().put(&self.task, value)?;
            body.pc = ins.next;
        }
        if body.pc != body.operator {
            self.stack.values_mut().truncate(&self.task, 0)?;
            return Ok(match terminal {
                op::ARRAY_NEW => Some(RootFields::Uniform(None)),
                op::ARRAY_NEW_DEFAULT => Some(RootFields::DefaultArray),
                _ => None,
            });
        }
        let fields = if array {
            let length = ix(self
                .stack
                .values_mut()
                .pop(&self.task)?
                .i32()?
                .cast_unsigned())?;
            let fill = if terminal == op::ARRAY_NEW {
                Some(self.stack.values_mut().pop(&self.task)?)
            } else {
                None
            };
            InitialFields::Repeated { ty, length, fill }
        } else {
            InitialFields::Scalars {
                ty,
                length: self.stack.values().count(),
            }
        };
        Ok(Some(RootFields::Direct(fields, None)))
    }

    /// At each object, advance both registries only as far as its immutable
    /// fields require. Exceptions can capture wrappers. Wrappers cannot
    /// capture exceptions, so no iteration or graph storage is necessary.
    async fn admit_captures(
        &mut self,
        objects: usize,
        admitted: &mut Captures,
        order: &mut CaptureOrder,
        mut needed: Captures,
    ) -> Result<(), SnapshotError> {
        for i in admitted.exceptions..needed.exceptions {
            self.task.check()?;
            let e = self.exceptions.rows().get(&self.task, i)?;
            let t = self.tag(e.tag)?;
            // An immutable exception global dates every earlier exception.
            // Globals are in registration order, so the first matching
            // capture gives the tightest bound. Passed rows stay irrelevant
            // because subsequent calls only admit larger exception indices.
            let mut owner = None;
            while order.global < self.globals.count() {
                self.task.check()?;
                let g = self.variable(order.global)?;
                if !g.ty.mutable()
                    && let Value::Ref(Reference::Exn(id)) = g.value
                    && id.0 >= i
                {
                    if t.owner > g.owner {
                        return Err(SnapshotError::Identity);
                    }
                    owner = Some(g.owner);
                    break;
                }
                order.global = add(order.global, 1)?;
            }
            let params = self.view(t.owner)?.signature(t.ty).map_err(Error::from)?.0;
            for (j, &ty) in indexed(params) {
                let value = self.exceptions.cell(&self.task, add(e.payload.start, j)?)?;
                // Exception payloads never change after issuance.
                if let Value::Ref(Reference::Exn(id)) = value
                    && id.0 >= i
                {
                    return Err(SnapshotError::Identity);
                }
                self.expect_value(t.owner, value, ty).await?;
                if let (Some(latest), Value::Ref(Reference::Func(addr))) = (owner, value)
                    && self.function(addr)?.owner > latest
                {
                    return Err(SnapshotError::Identity);
                }
                needed.require(objects, value)?;
            }
        }
        for i in admitted.wrappers..needed.wrappers {
            let reference = order.wrappers.observe(self, WrappedId(i))?;
            let value = Value::Ref(Reference::Eq(reference));
            self.expect_value(0, value, ValType::reference(false, HeapType::Eq))
                .await?;
            needed.require(objects, value)?;
        }
        *admitted = needed;
        Ok(())
    }

    async fn check_objects(&mut self) -> Result<(), SnapshotError> {
        let count = self.heap.objects().count();
        let mut admitted = Captures::default();
        let mut constructors = ConstructorRows::default();
        let mut pending = self.next_constructor(&mut constructors)?;
        let mut older = 0;
        let mut order = CaptureOrder::default();
        for i in 0..count {
            self.task.check()?;
            let mut needed = admitted;
            let obj = self.heap.objects().get(&self.task, i)?;
            // The first object from a newer instance bounds every immutable
            // global already installed, including its indirect captures. Global
            // owners are ordered. Object owners can return to earlier instances.
            while older < self.globals.count() {
                self.task.check()?;
                let g = self.variable(older)?;
                if g.owner >= obj.owner {
                    break;
                }
                if !g.ty.mutable() {
                    needed.require(i, g.value)?;
                }
                older = add(older, 1)?;
            }
            let layout =
                ObjectLayout::decode(obj.owner, self.view(obj.owner)?, obj.ty, obj.fields.len)
                    .ok_or(SnapshotError::Identity)?;
            let mut initial = None;
            let mut sibling = None;
            if let Some((_, owner, fields)) = pending.take_if(|(id, _, _)| *id == i) {
                if owner != obj.owner {
                    return Err(SnapshotError::Identity);
                }
                initial = match fields {
                    PendingFields::Computed(body, site) => {
                        let fields = self.computed_fields(owner, obj.ty, obj.fields.len, body)?;
                        if !matches!(fields, Some(RootFields::Direct(..))) {
                            sibling = self.sibling_fields(owner, site, obj.ty, obj.fields.len)?;
                        }
                        fields
                    }
                    PendingFields::Node(node, child) => Some(node.replay(self, child)?),
                };
                if let Some(RootFields::Direct(direct, _)) = &initial
                    && !direct.matches(obj.ty, obj.fields.len)
                {
                    return Err(SnapshotError::Identity);
                }
                pending = self.next_constructor(&mut constructors)?;
            }
            for j in 0..obj.fields.len {
                let field = layout.field(j).ok_or(SnapshotError::Identity)?;
                let val = self.heap.cell(&self.task, add(obj.fields.start, j)?)?;
                self.expect_value(obj.owner, val, field.ty.unpack()).await?;
                match &mut initial {
                    Some(RootFields::Direct(fields, _)) => {
                        if !field.mutable && !fields.accepts(self, j, field.ty, val)? {
                            return Err(SnapshotError::Identity);
                        }
                    }
                    Some(RootFields::DefaultArray) => {
                        if !field.mutable && val != zero(field.ty.unpack()) {
                            return Err(SnapshotError::Identity);
                        }
                    }
                    Some(RootFields::Uniform(first)) => {
                        if !field.mutable && *first.get_or_insert(val) != val {
                            return Err(SnapshotError::Identity);
                        }
                    }
                    None => {}
                }
                if !field.mutable {
                    if let Some((root, span)) = sibling.and_then(|proof| proof.span(val))
                        && ConstructorRef::project(self, i, val)?
                            != ConstructorRef::project(
                                self,
                                root,
                                self.heap.cell(&self.task, add(span.start, j)?)?,
                            )?
                    {
                        return Err(SnapshotError::Identity);
                    }
                    needed.require(i, val)?;
                }
                if (field.ty == Packed::I8
                    && u8::try_from(val.i32().map_err(Error::from)?).is_err())
                    || (field.ty == Packed::I16
                        && u16::try_from(val.i32().map_err(Error::from)?).is_err())
                {
                    return Err(SnapshotError::Identity);
                }
            }
            // A constructor-only initializer already paid for this operand
            // depth. Consume all children (including mutable destinations)
            // and retain only the new parent for the remaining constructors.
            if let Some(RootFields::Direct(
                InitialFields::Children { length, .. } | InitialFields::Scalars { length, .. },
                _,
            )) = initial
            {
                let depth = sub(self.stack.values().count(), length)?;
                self.stack.values_mut().truncate(&self.task, depth)?;
            }
            if let Some(RootFields::Direct(_, Some(reference))) = initial {
                if self.stack.values().count() >= self.stack.values().capacity() {
                    return Err(SnapshotError::Identity);
                }
                self.stack
                    .values_mut()
                    .put(&self.task, Value::Ref(Reference::Eq(reference)))?;
            } else if self.stack.values().count() != 0 {
                return Err(SnapshotError::Identity);
            }
            if needed != admitted {
                self.admit_captures(i, &mut admitted, &mut order, needed)
                    .await?;
            }
        }
        if pending.is_some() {
            return Err(SnapshotError::Identity);
        }
        let all = Captures {
            exceptions: self.exceptions.rows().count(),
            wrappers: self.wrapped.count(),
        };
        self.admit_captures(count, &mut admitted, &mut order, all)
            .await?;
        order.wrappers.finish(self)
    }

    /// Borrow packed UTF-16 units from a store-local (array (mut i16)).
    /// The caller meters consumption. Values retain lone surrogates.
    pub fn array16(
        &self,
        object: HostRef<EqRef>,
        start: usize,
        len: usize,
    ) -> Result<impl ExactSizeIterator<Item = Result<u16, Error>> + Send + '_, Error> {
        let (row, indices) = self.array16_range(object, start, len)?;
        row.halves(indices)
    }

    /// Validate the complete destination and fund the copy before writing.
    pub async fn write_array16(
        &mut self,
        object: HostRef<EqRef>,
        start: usize,
        units: &[u16],
    ) -> Result<(), Error> {
        let (row, indices) = self.array16_range(object, start, units.len())?;
        let slot = row.slot();
        self.task.charge(units.len()).await?;
        self.heap.write_halves(&self.task, slot, indices, units)
    }

    fn array16_range(
        &self,
        object: HostRef<EqRef>,
        start: usize,
        len: usize,
    ) -> Result<
        (
            willclimb_task::RecordRead<'_, H, willclimb_aggregate::Object>,
            core::ops::Range<usize>,
        ),
        Error,
    > {
        self.check()?;
        let owner = self.identity.ok_or(Error::Exhaustion)?;
        let EqRef::Array(slot) = willclimb_task::bound(owner, object)? else {
            return Err(Trap::TypeMismatch.into());
        };
        let row = self.heap.array(&self.task, slot)?;
        let obj = row.header();
        let ty = get(self.view(obj.owner)?.types, obj.ty)?;
        if !matches!(ty.kind, Composite::Array(field) if field.mutable && field.ty == Packed::I16) {
            return Err(Trap::TypeMismatch.into());
        }
        let window = range(start, len, obj.fields.len, Trap::ArrayBounds)?;
        let indices = add(obj.fields.start, window.start)?..add(obj.fields.start, window.end)?;
        Ok((row, indices))
    }

    fn view(&self, owner: usize) -> Result<View<'a>, Error> {
        Ok(self.modules.at(owner)?.view)
    }
    fn addr(&self, owner: usize, item: Item) -> Result<usize, Error> {
        self.addresses
            .resolve(&self.task, &self.modules, owner, item)?
            .ok_or(Error::InvalidState)
    }
    fn func_addr(&self, owner: usize, index: u32) -> Result<FuncAddr, Error> {
        self.addr(owner, Item::Func(index)).map(FuncAddr)
    }
    fn bound(&self, owner: usize, item: Item) -> Result<bool, Error> {
        Ok(self
            .addresses
            .resolve(&self.task, &self.modules, owner, item)?
            .is_some())
    }
    pub fn instance(&self, index: usize) -> Result<Instance, Error> {
        self.check()?;
        let handle = self.handle(index)?;
        self.registry()?.pair(index)?;
        Ok(handle)
    }
    /// The defining module supplies the type index space of an external.
    pub fn owner(&self, entry: TypeEntry<'_>) -> Result<View<'a>, Error> {
        let export = match entry {
            TypeEntry::Signature(sig) => TypeOwner::Signature(self.signature_address(sig)?),
            TypeEntry::Global(g) => TypeOwner::Global(self.select(g)?),
            TypeEntry::Table(t) => TypeOwner::Table(self.select(t)?),
        };
        self.view(self.owner_index(export)?)
    }
    fn owner_index(&self, export: TypeOwner) -> Result<usize, Error> {
        self.check()?;
        Ok(match export {
            TypeOwner::Signature(SignatureAddr::Func(i)) => self.function(i)?.owner,
            TypeOwner::Signature(SignatureAddr::Tag(i)) => self.tag(i)?.owner,
            TypeOwner::Global(i) => self.variable(i.0)?.owner,
            TypeOwner::Table(i) => self.table_row(i.0)?.owner,
        })
    }
    pub fn function_index(&self, entry: CallEntry) -> Result<u32, Error> {
        bridge_function_index(self, self.select(entry)?)
    }

    pub fn signature(
        &self,
        entry: SignatureEntry<'_>,
    ) -> Result<(&'a [ValType], &'a [ValType]), Error> {
        self.signature_at(self.signature_address(entry)?)
    }

    fn signature_address(&self, entry: SignatureEntry<'_>) -> Result<SignatureAddr, Error> {
        Ok(match entry {
            SignatureEntry::Func(f) => SignatureAddr::Func(self.select(f)?),
            SignatureEntry::Tag(t) => SignatureAddr::Tag(self.select(t)?),
            SignatureEntry::Callback(call) => {
                self.argument_span(call)?;
                SignatureAddr::Func(call.function)
            }
        })
    }

    fn signature_at(&self, export: SignatureAddr) -> Result<(&'a [ValType], &'a [ValType]), Error> {
        let sig = bridge_signature(self, export)?;
        Ok((sig.params, sig.results))
    }

    fn resolve_value(&self, value: HostValue) -> Result<Value, Error> {
        resolve(self.identity.ok_or(Error::Exhaustion)?, value)
    }

    fn expose(&self, value: Value) -> Result<HostValue, Error> {
        self.task
            .expose(self.identity.ok_or(Error::Exhaustion)?, value)
    }

    pub async fn imports(
        &mut self,
        module: &'a Module<H>,
    ) -> Result<ImportBuilder<'_, 'a, H>, Error> {
        self.check()?;
        pin!(self.admit(module)?.collect()).await
    }

    /// Abandoned getter sequences must not change the cost of the next
    /// collection. No provisional type or instance is included in a snapshot.
    pub fn begin_import_checks(&mut self, module: &'a Module<H>) -> Result<usize, Error> {
        self.check()?;
        self.discard_import_types()?;
        // Import getters run before instance bounds are checked. Merely
        // reading the list must not turn a guest RangeError into a host fault.
        Ok(self.metadata(module)?.view().imports.len())
    }

    fn provisional_link(
        &self,
        v: &View<'a>,
        catalog: Option<usize>,
    ) -> Result<(Registration, Linked<'a>), Error> {
        let owner = self.published;
        let lookup = self.source(v.bytes)?;
        let base = self.addresses.base();
        let (source, types) = match lookup {
            Lookup::Existing(source) => (source, self.modules.at(source)?.types),
            Lookup::Vacant(_) => (owner, self.committed_types()),
        };
        let linked = Linked::new(
            v,
            owner,
            retirement::Origin::new(source, catalog),
            base,
            types,
            self.data.count(),
            self.elements.count(),
        )?;
        Ok((
            Registration {
                owner,
                source: lookup,
            },
            linked,
        ))
    }

    fn committed_types(&self) -> usize {
        self.import_types
            .as_ref()
            .map_or_else(|| self.identities.count(), |t| t.base)
    }

    fn discard_import_types(&mut self) -> Result<(), Error> {
        if let Some(types) = &self.import_types {
            let result = self.identities.rewind(&self.task, types.base);
            // A stop after the cut must not leave the removed identities cached.
            if self.identities.count() == types.base {
                self.import_types = None;
            }
            result?;
        }
        Ok(())
    }

    /// Reject a mismatched reference before another getter can run. Linking
    /// checks again after all side effects, including nested instantiations.
    pub async fn check_import_global(
        &mut self,
        module: &'a Module<H>,
        ordinal: usize,
        value: HostValue,
    ) -> Result<(), Error> {
        self.check()?;
        let value = self.resolve_value(value)?;
        let metadata = self.metadata(module)?;
        let v = metadata.view();
        let Item::Global(i) = v.imports.get(ordinal).ok_or(Error::Argument)?.item else {
            return Err(Error::Argument);
        };
        let ty = get(v.globals, i)?.ty();
        let (registration, linked) = self.provisional_link(v, None)?;
        let owner = registration.owner;
        let accepted = if linked.source() < owner {
            self.accept(linked.source(), value, ty).await?
        } else {
            if self
                .import_types
                .as_ref()
                .is_some_and(|t| !core::ptr::eq(t.source, v.bytes))
            {
                self.discard_import_types()?;
            }
            self.reentry = Reentry::Stopped;
            self.modules.push(&mut self.task, &linked).await?;
            if self.import_types.is_none() {
                self.task.charge(v.types.len()).await?;
                self.identify(Identities::Stage(&registration)).await?;
                self.import_types = Some(ImportTypes {
                    source: v.bytes,
                    base: linked.types,
                });
            }
            let accepted = self.accept(owner, value, ty).await?;
            self.modules.reject(&self.task, registration)?;
            self.reentry = Reentry::Ready;
            accepted
        };
        if accepted {
            Ok(())
        } else {
            Err(Error::Argument)
        }
    }

    /// Validate a conversion before the adapter performs the next observable
    /// operation. Never consume the pending call or publish the converted value.
    /// The actual call or write must still check all its operands.
    pub async fn check_operand(
        &mut self,
        operand: Operand<'_>,
        value: HostValue,
    ) -> Result<(), Error> {
        let value = self.resolve_value(value)?;
        let target = match operand {
            Operand::Parameter(entry, index) => {
                BridgeOperand::Parameter(SignatureAddr::Func(self.select(entry)?), index)
            }
            Operand::Payload(entry, index) => {
                BridgeOperand::Parameter(SignatureAddr::Tag(self.select(entry)?), index)
            }
            Operand::TableElement(entry) => BridgeOperand::TableElement(self.select(entry)?),
            Operand::CallbackResult(ticket, index) => {
                let Pending::Call(function) = self.reply_to(ticket)?.call.operation() else {
                    return Err(Error::Argument);
                };
                BridgeOperand::CallbackResult(function, index)
            }
        };
        target.check(self, value).await
    }

    pub fn pending_call(&self) -> Result<FuncAddr, Error> {
        self.check()?;
        let call = self.innermost()?.ok_or(Error::Argument)?;
        match call.operation() {
            Pending::Call(addr) => Ok(addr),
            Pending::Notify(_) => Err(Error::Argument),
        }
    }

    pub fn global_type(&self, entry: GlobalEntry) -> Result<Global, Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        Ok(self.variable(i)?.ty)
    }
    pub fn global(&self, entry: GlobalEntry) -> Result<HostValue, Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        self.expose(self.variable(i)?.value)
    }
    fn granted_table(&self, addr: usize) -> Result<Option<&elements::Entry<'a, H>>, Error> {
        if !self.tables.indices().contains(&addr) {
            return Ok(None);
        }
        let table = self.table_row(addr)?;
        let Some(witness) = table.declaration.export() else {
            return Ok(None);
        };
        let image = self.view(table.owner)?;
        let export = image.exports.get(witness).ok_or(Error::InvalidState)?;
        if !matches!(export.item, Item::Table(_)) || self.addr(table.owner, export.item)? != addr {
            return Err(Error::InvalidState);
        }
        Ok(Some(table))
    }

    pub fn table_type(&self, entry: TableEntry) -> Result<(RefType, TableBounds, usize), Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        let t = self.table_row(i)?;
        Ok((t.declaration.ty, t.declaration.bounds, t.items.count()))
    }
    pub fn table_get(&self, entry: TableEntry, slot: usize) -> Result<HostValue, Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        self.expose(self.get_element(i, slot)?)
    }
    pub async fn table_set(
        &mut self,
        entry: TableEntry,
        slot: usize,
        value: HostValue,
    ) -> Result<(), Error> {
        self.table_value(self.select(entry)?, self.resolve_value(value)?)
            .await?
            .set(slot)
    }
    pub async fn table_grow(
        &mut self,
        entry: TableEntry,
        delta: usize,
        value: HostValue,
    ) -> Result<Growth, Error> {
        pin!(
            self.table_value(self.select(entry)?, self.resolve_value(value)?)
                .await?
                .grow(delta, None)
        )
        .await
    }
    pub fn memory_type(&self, entry: MemoryEntry) -> Result<MemoryBounds, Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        Ok(self.memory_row(i)?.bounds())
    }
    /// Successful growth invalidates external views even when the delta is zero.
    pub fn memory_epoch(&self, entry: MemoryEntry) -> Result<usize, Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        Ok(self.memory_row(i)?.epoch())
    }
    pub fn memory_mut(&mut self, entry: MemoryEntry) -> Result<&mut [u8], Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        Ok(self.memories.writes(&self.task.blocks(), i)?.into_mut())
    }

    pub async fn memory_grow(&mut self, entry: MemoryEntry, delta: usize) -> Result<Growth, Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        self.task.charge(1).await?;
        self.memories.grow(i, &mut self.task, delta).await
    }
    pub fn memory(&self, entry: MemoryEntry) -> Result<&[u8], Error> {
        self.check()?;
        let i = self.select(entry)?.0;
        self.memory_bytes(i)
    }
    /// Recheck readiness and cancellation after an adapter obtains writable host storage.
    pub fn check(&self) -> Result<(), Error> {
        if !matches!(self.reentry, Reentry::Ready) {
            return Err(Error::InvalidState);
        }
        self.task.check()
    }
    // Selecting a module can follow a record lookup and precede a second
    // module or identity loan. Preserve stops on either side of the read.
    fn module_row(&self, owner: usize) -> Result<&Linked<'a>, Error> {
        self.task.check()?;
        let module = self.modules.at(owner)?;
        self.task.check()?;
        Ok(module)
    }

    fn canonical(&self, owner: usize, ty: u32) -> Result<usize, Error> {
        let index = add(self.module_row(owner)?.types, ix(ty)?)?;
        let canonical = self.identities.canonical(index)?;
        self.task.check()?;
        Ok(canonical)
    }

    fn same(&self, a: usize, i: u32, b: usize, j: u32) -> Result<bool, Error> {
        Ok(self.canonical(a, i)? == self.canonical(b, j)?)
    }

    async fn subtype(
        &mut self,
        left: usize,
        a: ValType,
        right: usize,
        b: ValType,
    ) -> Result<bool, Error> {
        let v = self.module_row(left)?.view;
        if let ValType::Ref(RefType {
            heap: HeapType::Type(ty),
            ..
        }) = a
        {
            self.task.charge(ix(get(v.types, ty)?.depth)?).await?;
        }
        v.subtype(a, self.module_row(right)?.view, b, |i, j| {
            self.same(left, i, right, j)
        })
    }
    async fn identify(&mut self, mode: Identities<'_>) -> Result<(), Error> {
        let owner = match mode {
            Identities::Stage(registration) => registration.owner,
            Identities::Publish(accepted) => accepted.registration().owner,
        };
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
                self.find_group(owner, t.group).await?
            };
            let here = self.identities.count();
            let first = match pos {
                Position::Existing(id) => id,
                Position::Vacant { .. } => here,
            };
            self.identities
                .register(&mut self.task, owner, first, t.group.len)?;
            if let Identities::Publish(_) = mode
                && let Position::Vacant { parent, right } = pos
            {
                self.groups
                    .insert(&self.task, &mut self.identities, parent, right, here)?;
            }
        }
        Ok(())
    }

    async fn find_group(&mut self, owner: usize, group: Span) -> Result<Position, Error> {
        let view = self.view(owner)?;
        let cost = view.group_cost(group)?;
        let mut current = self.groups.root;
        let mut parent = NONE;
        let mut right = false;
        while current != NONE {
            // One structural comparison and at most one rebalance step on
            // the way back up. Only canonical group heads enter the tree.
            self.task.charge(add(cost, 1)?).await?;
            let (other, node) = self.identities.head(current)?;
            let image = self.module_row(other)?;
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
            current = node.child(right);
        }
        Ok(Position::Vacant { parent, right })
    }

    /// The callback resolves only explicitly granted names. Active segments
    /// and start functions may have visible effects even if instantiation traps.
    #[expect(
        clippy::manual_async_fn,
        reason = "check Send here and expose the bound to every host callback"
    )]
    pub fn instantiate(
        &mut self,
        module: &'a Module<H>,
        resolve: impl for<'s> FnMut(&'s Self, &str, &str) -> ImportResolution<'s> + Send,
    ) -> impl Future<Output = Result<Instance, Error>> + Send {
        async move {
            self.check()?;
            let Step::Instance(i) =
                pin!(self.admit(module)?.link(resolve, HostCalls::Direct)).await?
            else {
                return Err(Error::InvalidState);
            };
            Ok(i)
        }
    }

    /// Like instantiate, but return each imported host call in the start function.
    pub async fn begin_instantiate(
        &mut self,
        module: &'a Module<H>,
        resolve: impl for<'s> FnMut(&'s Self, &str, &str) -> ImportResolution<'s> + Send,
    ) -> Result<Step, Error> {
        self.check()?;
        pin!(self.admit(module)?.link(resolve, HostCalls::Suspend)).await
    }

    /// Borrow the complete module index for reflection on behalf of this store.
    pub fn metadata<'m>(&self, module: &'m Module<H>) -> Result<module::Metadata<'m>, Error> {
        self.metadata_with_peer(module, || false)
    }

    /// A peer can retire its capture while a Wasm host lends declarations.
    pub fn metadata_with_peer<'m>(
        &self,
        module: &'m Module<H>,
        peer: impl FnMut() -> bool,
    ) -> Result<module::Metadata<'m>, Error> {
        self.check()?;
        let metadata = module.metadata_with_peer(self.task.host(), peer);
        self.check()?;
        metadata.map_err(|cause| match cause {
            module::ReadError::Cancelled => Error::Cancelled,
            module::ReadError::Extent => Error::InvalidState,
        })
    }

    /// Check hard bounds before changing the store. Adapters can report
    /// these rejections to the guest without masking a later, fatal failure.
    pub fn admit(&mut self, module: &'a Module<H>) -> Result<Admission<'_, 'a, H>, Error> {
        self.identity.ok_or(Error::Exhaustion)?;
        let image = module
            .checked_image(self.task.host())
            .map_err(|cause| match cause {
                module::AdmissionError::Cancelled => Error::Cancelled,
                module::AdmissionError::Extent => Error::InvalidState,
                module::AdmissionError::Limit => Error::Limit(Resource::Modules),
                module::AdmissionError::InitialSize => Error::Limit(Resource::MemoryBytes),
            })?;
        self.task
            .bound(Resource::Modules, add(self.published, 1)?)?;
        let memory = InitialStorage::of::<MemoryPages>(module.defined_memories())?;
        let tables = InitialStorage::of::<TableElements>(module.defined_tables())?;
        add(self.live(), add(memory.bytes, tables.bytes)?)?;
        let work = add(image.view().bytes.len(), add(memory.cells, tables.cells)?)?;
        add(self.spent(), work)?;
        self.addresses.check()?;
        self.task.check()?;
        self.functions.check()?;
        self.task.check()?;
        self.identities.check()?;
        self.task.check()?;
        self.tables.check()?;
        self.task.check()?;
        self.memories.check()?;
        self.task.check()?;
        Ok(Admission {
            store: self,
            module: image,
        })
    }

    // Both linking a module and calling a function can enter guest code.
    // Cleanup rewinds ignore stops and are never an entry permission.
    async fn prepare_entry(&mut self, arguments: usize) -> Result<(), Error> {
        let to = match self.innermost() {
            Ok(pending) => pending.map(|c| c.boundary()),
            // No argument or control row has been displaced yet.
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => {
                self.reentry = Reentry::Stopped;
                return Err(error);
            }
        };
        // Reserve the arguments and validate the retained controls
        // against one boundary before displacing the previous result.
        let caller = to.unwrap_or(willclimb_stack::Boundary::EMPTY);
        let depth = caller.values();
        let room = self
            .stack
            .replace_arguments(&mut self.task, caller, depth, arguments)
            .await;
        if matches!(room, Err(Error::Cancelled)) {
            return Err(Error::Cancelled);
        }
        self.reentry = Reentry::Stopped;
        if let Err(error) = room {
            return self.finish(Err(error));
        }
        self.visible = Span {
            start: depth,
            len: 0,
        };
        Ok(())
    }

    // A nested entry owns only the suffix above the last suspended call.
    fn reset(&mut self) -> Result<(), Error> {
        self.reset_to(self.innermost()?.map(|c| c.boundary()))
    }

    fn reset_to(&mut self, to: Option<willclimb_stack::Boundary>) -> Result<(), Error> {
        if let Some(boundary) = to {
            self.visible.start = self.stack.rewind(&self.task, boundary)?;
        } else {
            self.stack.clear(&self.task)?;
            self.visible.start = 0;
        }
        self.visible.len = 0;
        Ok(())
    }
    fn floor(&self) -> Result<usize, Error> {
        Ok(self.innermost()?.map_or(0, |c| c.boundary().frames()))
    }

    fn finish<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        // Keep the entry unavailable until the caller's frames are intact.
        if result.is_err() {
            self.reset()?;
        }
        self.reentry = Reentry::after(&result);
        result
    }
    // A module owns a nonempty, immutable binary. Its address only
    // determines the search path, never record order, identity or fuel.
    fn source(&self, bytes: &[u8]) -> Result<Lookup, Error> {
        self.registry()?.source(bytes)
    }

    // Do not leave links into a suffix rolled back by a rejected import
    // or an incompatible global initializer.
    async fn publish_source(
        &mut self,
        accepted: Accepted,
        image: &module::CheckedImage<'a>,
    ) -> Result<usize, Error> {
        if matches!(accepted.registration().source, Lookup::Vacant(_)) {
            self.identify(Identities::Publish(&accepted)).await?;
        }
        let published = add(self.published, 1)?;
        if accepted.registration().owner != self.published {
            return Err(Error::InvalidState);
        }
        let owner = self
            .modules
            .publish(&self.task, accepted, image, self.grant_round)?;
        self.published = published;
        Ok(owner)
    }

    async fn bind_source(
        &mut self,
        owner: usize,
        item: Item,
        source: ImportSource,
    ) -> Result<ImportLink, Error> {
        let value = match source {
            ImportSource::External(external) => {
                return pin!(self.bind_import(owner, item, external)).await;
            }
            ImportSource::Immutable(value) => value,
            ImportSource::Wrapped(reference) => {
                let eq = ValType::reference(false, HeapType::Eq);
                if !self
                    .accept(owner, Value::Ref(Reference::Eq(reference)), eq)
                    .await?
                {
                    return Ok(ImportLink::Rejected);
                }
                Value::Ref(Reference::InternalExtern(self.wrap(reference).await?))
            }
        };
        pin!(self.import_global(owner, item, value)).await
    }
    // Host and snapshot addresses are local to this store. Missing rows
    // reject the import. Failures within an existing row remain errors.
    // Never return a checked address for the caller to bind to another item.
    async fn bind_import(
        &mut self,
        owner: usize,
        item: Item,
        source: handles::Source,
    ) -> Result<ImportLink, Error> {
        let (external, key) = match source {
            handles::Source::Granted(binding) => (binding, None),
            handles::Source::HostAlias(addr, key) => {
                (Binding::Store(Extern::Func(addr)), Some(key))
            }
        };
        let v = self.view(owner)?;
        let (index, external, valid) = match (item, external) {
            (Item::Func(i), Binding::Host(key)) => {
                let addr = self
                    .install_function(Function {
                        owner,
                        index: i,
                        host: Some(key),
                    })
                    .await?;
                (i, Extern::Func(addr), true)
            }
            (Item::Func(i), Binding::Store(external @ Extern::Func(addr))) => {
                let Some((origin, ty)) =
                    self.reference_type(addr, links::ReferenceSite::Import { owner, key })?
                else {
                    return Ok(ImportLink::Rejected);
                };
                (
                    i,
                    external,
                    self.subtype(origin, defined(ty), owner, defined(get(v.funcs, i)?.ty()))
                        .await?,
                )
            }
            (Item::Tag(i), Binding::Store(external @ Extern::Tag(addr))) => {
                let Some(tag) = self.granted_tag(addr)? else {
                    return Ok(ImportLink::Rejected);
                };
                (
                    i,
                    external,
                    self.same(tag.owner, tag.ty, owner, get(v.tags, i)?)?,
                )
            }
            (Item::Global(i), Binding::Store(external @ Extern::Global(GlobalAddr(addr)))) => {
                let Some(var) = self.granted_global(addr)? else {
                    return Ok(ImportLink::Rejected);
                };
                let g = get(v.globals, i)?;
                (
                    i,
                    external,
                    var.owner < owner
                        && var.ty.mutable() == g.mutable()
                        && self.subtype(var.owner, var.ty.ty(), owner, g.ty()).await?
                        && (!g.mutable()
                            || self.subtype(owner, g.ty(), var.owner, var.ty.ty()).await?),
                )
            }
            (Item::Memory(i), Binding::Store(external @ Extern::Memory(MemoryAddr(addr)))) => {
                let Some(mem) = self.granted_memory(addr)? else {
                    return Ok(ImportLink::Rejected);
                };
                (
                    i,
                    external,
                    compatible(
                        mem.bounds(),
                        linear::Declaration::new(&v, i)?.bounds(),
                        mem.pages()?,
                    )?,
                )
            }
            (Item::Table(i), Binding::Store(external @ Extern::Table(TableAddr(addr)))) => {
                let Some(t) = self.granted_table(addr)? else {
                    return Ok(ImportLink::Rejected);
                };
                let (other, ty, bounds, len) = (
                    t.owner,
                    ValType::Ref(t.declaration.ty),
                    t.declaration.bounds,
                    t.items.count(),
                );
                let table = get(v.tables, i)?;
                let target = ValType::Ref(table.ty);
                (
                    i,
                    external,
                    compatible(bounds, table.bounds, len)?
                        && self.subtype(other, ty, owner, target).await?
                        && self.subtype(owner, target, other, ty).await?,
                )
            }
            _ => return Ok(ImportLink::Rejected),
        };
        if !valid {
            return Ok(ImportLink::Rejected);
        }
        self.bind(owner, index, external)?;
        Ok(ImportLink::Bound)
    }

    async fn define_functions(&mut self, linked: &Linked<'a>) -> Result<(), Error> {
        let owner = linked.owner;
        let v = &linked.view;
        for (i, f) in indexed(v.funcs) {
            if f.body().is_some() {
                let index = index(i)?;
                let addr = self
                    .install_function(Function {
                        owner,
                        index,
                        host: None,
                    })
                    .await?;
                self.bind(owner, index, Extern::Func(addr))?;
            }
        }
        self.define_tags(linked).await
    }
    async fn allocate(&mut self, linked: &Linked<'a>) -> Result<(), Error> {
        self.define_functions(linked).await?;
        let owner = linked.owner;
        let v = &linked.view;
        for i in 0..v.memories.len() {
            let index = index(i)?;
            if self.bound(owner, Item::Memory(index))? {
                continue;
            }
            let declaration = linear::Declaration::new(v, index)?;
            let addr = self.memories.allocate(&mut self.task, declaration).await?;
            self.bind(owner, index, Extern::Memory(addr))?;
        }
        self.allocate_values(linked).await
    }
    async fn allocate_values(&mut self, linked: &Linked<'a>) -> Result<(), Error> {
        let owner = linked.owner;
        let v = &linked.view;
        for (i, ty) in indexed(v.globals) {
            if let Some(init) = ty.init() {
                let pc = init.pc();
                let value = pin!(self.expression(owner, pc)).await?;
                self.bind(
                    owner,
                    index(i)?,
                    Extern::Global(GlobalAddr(self.globals.count())),
                )?;
                self.globals.push(&mut self.task, owner, ty, value).await?;
            }
        }
        for (i, table) in indexed(v.tables) {
            let index = index(i)?;
            if self.bound(owner, Item::Table(index))? {
                continue;
            }
            let len = extent(table.bounds.minimum())?;
            let value = match table.init {
                TableInit::Import(_) => return Err(Error::InvalidState),
                TableInit::Null(_) => Value::Ref(Reference::Null),
                TableInit::Expr(pc) => pin!(self.expression(owner, pc)).await?,
            };
            self.task.charge(len).await?;
            let block = Block::reserve(&mut self.task, len).await?.fill(value)?;
            let addr = self
                .tables
                .push(&mut self.task, owner, table, block)
                .await?;
            self.bind(owner, index, Extern::Table(addr))?;
        }
        for _ in v.data {
            self.data.room_for_one(&mut self.task).await?;
            self.data.publish_data(&mut self.task, false)?;
        }
        for e in v.elements {
            let start = self.items.count();
            for elem in v.items(e.items)? {
                let value = match elem.function_index() {
                    Some(index) => Value::Ref(Reference::Func(self.func_addr(owner, index)?)),
                    None => pin!(self.expression(owner, elem.offset())).await?,
                };
                let reference = value.reference()?;
                self.items.room_for_one(&mut self.task).await?;
                self.items.publish_reference(&mut self.task, reference)?;
            }
            self.elements.room_for_one(&mut self.task).await?;
            self.elements
                .publish_element(&mut self.task, start, false)?;
        }
        Ok(())
    }
    async fn initialize(&mut self, linked: &Linked<'a>) -> Result<(), Error> {
        let owner = linked.owner;
        let v = &linked.view;
        for (i, e) in indexed(v.elements) {
            let slot = add(linked.elements, i)?;
            match e.mode() {
                Mode::Passive => continue,
                Mode::Declarative => (),
                Mode::Active(target) => {
                    let index = target.index();
                    let offset = target.offset();
                    let dst = address(pin!(self.expression(owner, offset)).await?)?;
                    let addr = self.addr(owner, Item::Table(index))?;
                    let span = self.elements.element(&self.task, slot, e)?;
                    self.init_table(addr, span, dst, 0, e.items.len).await?;
                }
            }
            self.elements.drop_segment(&self.task, slot)?;
        }
        for (i, d) in indexed(v.data) {
            if let Mode::Active(target) = d.mode {
                let index = target.index();
                let offset = target.offset();
                let dst = address(pin!(self.expression(owner, offset)).await?)?;
                let addr = self.addr(owner, Item::Memory(index))?;
                self.init_memory(addr, d.bytes.slice(v.bytes)?, dst, 0, d.bytes.len)
                    .await?;
                self.data.drop_data(&self.task, add(linked.data, i)?)?;
            }
        }
        Ok(())
    }
    fn data_span(&self, module: &Linked<'a>, index: usize) -> Result<Span, Error> {
        let mut bytes = module
            .view
            .data
            .get(index)
            .ok_or(Error::InvalidState)?
            .bytes;
        if self.data.dropped(&self.task, add(module.data, index)?)? {
            bytes.len = 0;
        }
        Ok(bytes)
    }

    fn element_span(&self, module: &Linked<'a>, index: usize) -> Result<Span, Error> {
        let declaration = module.view.elements.get(index).ok_or(Error::InvalidState)?;
        self.elements
            .element(&self.task, add(module.elements, index)?, declaration)
    }

    async fn init_memory(
        &mut self,
        addr: usize,
        bytes: &[u8],
        dst: usize,
        src: usize,
        n: usize,
    ) -> Result<(), Error> {
        let access = self.task.blocks();
        let mut memory = self.memories.writes(&access, addr)?;
        let from = range(src, n, bytes.len(), Trap::MemoryBounds)?;
        let to = range(dst, n, memory.read().len(), Trap::MemoryBounds)?;
        access.charge(n).await?;
        copy_slice(memory.get_mut(to), bytes.get(from))
    }

    async fn expression(&mut self, owner: usize, mut pc: usize) -> Result<Value, Error> {
        let v = self.view(owner)?;
        loop {
            self.task.charge(1).await?;
            let ins = decode(v.bytes, pc)?;
            if ins.op == op::END {
                return self.stack.values_mut().pop(&self.task);
            }
            pin!(self.operand(owner, ins)).await?;
            pc = ins.next;
        }
    }

    /// Run one top-level call. Results borrow the reusable operand stack.
    pub async fn invoke(
        &mut self,
        entry: CallEntry,
        args: &[HostValue],
    ) -> Result<Values<'_>, Error> {
        let addr = self.select(entry)?;
        let admitted = inputs::Invocation::admit(self, addr, Source::Host(args)).await?;
        pin!(admitted.direct()).await
    }

    /// Pause for imported calls and shared memory notifications. The embedder
    /// can reenter from a call and resume suspended operations in LIFO order.
    pub async fn begin_invoke(
        &mut self,
        entry: CallEntry,
        args: &[HostValue],
    ) -> Result<Step, Error> {
        pin!(self.enter(self.select(entry)?, Source::Host(args))).await
    }

    /// Read the active import's own arguments, not the result of a nested
    /// invocation. While another request is pending, resolve that one first.
    pub fn arguments(&self, callback: &Callback) -> Result<Values<'_>, Error> {
        let span = self.argument_span(callback)?;
        self.stack
            .values()
            .host_range(&self.task, self.identity.ok_or(Error::Exhaustion)?, span)
    }

    /// A synchronous adapter reading fields must not rescan the full list per field.
    pub fn argument(&self, callback: &Callback, index: usize) -> Result<HostValue, Error> {
        let span = self.argument_span(callback)?;
        if index >= span.len() {
            return Err(Error::Argument);
        }
        self.stack.values().host_value(
            &self.task,
            self.identity.ok_or(Error::Exhaustion)?,
            add(span.start, index)?,
        )
    }

    fn argument_span(&self, callback: &Callback) -> Result<core::ops::Range<usize>, Error> {
        let (_, call) = self.selected_suspension(callback.suspension())?;
        match call.operation() {
            Pending::Call(addr) if addr == callback.function => {
                let end = call.boundary().values();
                Ok(sub(end, callback.arity)?..end)
            }
            Pending::Notify(_) | Pending::Call(_) => Err(Error::InvalidState),
        }
    }

    /// Results or arguments of the last successful step, until the next entry.
    pub fn values(&self) -> Result<Values<'_>, Error> {
        self.check()?;
        Self::visible_values(&self.stack, &self.task, self.visible, self.identity)
    }

    fn visible_values<'v>(
        stack: &'v Stack<H>,
        task: &'v Task<'_, H>,
        visible: Span,
        identity: Option<climb_identity::Identity>,
    ) -> Result<Values<'v>, Error> {
        let end = stack.values().count();
        if end.checked_sub(visible.start) != Some(visible.len) {
            return Err(Error::InvalidState);
        }
        stack
            .values()
            .host_range(task, identity.ok_or(Error::Exhaustion)?, visible.start..end)
    }

    /// An adapter reading one field must not have to walk all results.
    pub fn value(&self, index: usize) -> Result<HostValue, Error> {
        self.check()?;
        if index >= self.visible.len {
            return Err(Error::Argument);
        }
        if add(self.visible.start, self.visible.len)? != self.stack.values().count() {
            return Err(Error::InvalidState);
        }
        self.stack.values().host_value(
            &self.task,
            self.identity.ok_or(Error::Exhaustion)?,
            add(self.visible.start, index)?,
        )
    }

    async fn enter(&mut self, addr: FuncAddr, args: Source<'_>) -> Result<Step, Error> {
        let admitted = inputs::Invocation::admit(self, addr, args).await?;
        pin!(admitted.step()).await
    }

    /// Number of suspended calls and notifications.
    pub const fn suspension_depth(&self) -> usize {
        self.suspended.count()
    }

    /// Discard this suspension and any nested entries. Earlier callers
    /// and all completed guest effects survive. Depth alone can be reused
    /// before a delayed cancellation arrives.
    pub fn abandon(&mut self, suspension: &Suspension) -> Result<(), Error> {
        self.check_abandon(suspension.base)?;
        if !self
            .suspended
            .matches(&self.task, suspension.base, suspension)?
        {
            return Err(Error::Argument);
        }
        self.abandon_to(suspension.base)
    }

    fn check_abandon(&self, depth: usize) -> Result<(), Error> {
        match self.reentry {
            Reentry::Stopped => Err(Error::InvalidState),
            Reentry::Abandon if depth >= self.suspended.count() => Err(Error::Argument),
            Reentry::Ready | Reentry::Abandon => self.task.check(),
        }
    }

    fn abandon_to(&mut self, depth: usize) -> Result<(), Error> {
        if depth > self.suspended.count() {
            return Err(Error::Argument);
        }
        self.retire_suspensions(depth)?;
        self.reset()?;
        self.reentry = Reentry::Ready;
        Ok(())
    }

    fn retire_suspensions(&mut self, depth: usize) -> Result<(), Error> {
        let reentry = self.reentry;
        self.reentry = Reentry::Stopped;
        match self.suspended.retire(&self.task, depth) {
            Ok(()) => Ok(()),
            Err(willclimb_task::RevocationError::Retry) => {
                self.reentry = reentry;
                Err(Error::Cancelled)
            }
            Err(willclimb_task::RevocationError::Stopped(error)) => Err(error),
        }
    }

    /// Borrow the innermost suspension. A foreign or stale answer leaves
    /// both the request and the interrupted invocation intact.
    pub fn reply_to(&mut self, suspension: &Suspension) -> Result<Reply<'_, 'a, H>, Error> {
        let (base, call) = self.selected_suspension(suspension)?;
        Ok(Reply {
            store: self,
            base,
            call,
        })
    }

    /// A nested call can cover this request, and a later notification can
    /// reuse the depth. Keep the store borrowed while reading the request.
    pub fn notification<'s>(&'s self, notice: &'s Notification) -> Result<&'s Wake, Error> {
        let (_, call) = self.selected_suspension(notice.suspension())?;
        match call.operation() {
            Pending::Notify(count) if count == notice.wake.count => Ok(&notice.wake),
            Pending::Notify(_) | Pending::Call(_) => Err(Error::InvalidState),
        }
    }

    fn selected_suspension(&self, suspension: &Suspension) -> Result<(usize, Suspended), Error> {
        let (base, call) = self.pending()?;
        if suspension.base != base || !call.matches(suspension) {
            return Err(Error::Argument);
        }
        Ok((base, call))
    }

    fn pending(&self) -> Result<(usize, Suspended), Error> {
        self.check()?;
        let call = self.innermost()?.ok_or(Error::Argument)?;
        Ok((sub(self.suspended.count(), 1)?, call))
    }

    fn retire_reply(&mut self, base: usize) -> Result<(), Error> {
        self.retire_suspensions(base)?;
        self.visible.start = self.innermost()?.map_or(0, |p| p.boundary().values());
        Ok(())
    }

    async fn reply(
        &mut self,
        c: Suspended,
        start: usize,
        reply: Result<inputs::Woken, CallbackError>,
    ) -> Result<Step, Error> {
        self.stack.values_mut().truncate(&self.task, start)?;
        match reply {
            Err(CallbackError::Exception(exception)) => {
                let id = exception.id();
                let thrown = self.thrown(id)?.ok_or(Error::InvalidState)?;
                match c.operation() {
                    Pending::Call(_) => pin!(self.unwind(thrown)).await?,
                    Pending::Notify(_) => return Err(Error::Exception(exception)),
                }
            }
            Err(CallbackError::Trap(trap)) => return Err(trap.into()),
            Err(CallbackError::Host(error)) => return Err(Error::Host(error)),
            Ok(count) => self.stack.values_mut().put(&self.task, count.value())?,
        }
        pin!(self.run(None, c.finish(), HostCalls::Suspend)).await
    }

    async fn suspend(
        &mut self,
        operation: Pending,
        completion: Completion,
        arity: usize,
    ) -> Result<Suspension, Error> {
        self.task
            .host()
            .allow_callback(self.suspended.count())
            .map_err(Error::Host)?;
        let boundary = self.stack.boundary();
        let start = sub(boundary.values(), arity)?;
        let suspension = self.save_call(operation, completion, boundary).await?;
        self.visible = Span { start, len: arity };
        Ok(suspension)
    }

    async fn call(
        &mut self,
        addr: FuncAddr,
        mode: CallMode,
        completion: Completion,
        calls: HostCalls,
    ) -> Result<Option<Step>, Error> {
        let f = self.function(addr)?;
        let v = self.view(f.owner)?;
        let func = get(v.funcs, f.index)?;
        let (params, results) = v.signature(func.ty())?;
        if mode == CallMode::Tail {
            self.stack.tail(&mut self.task, params.len()).await?;
        }
        if let Some(key) = f.host {
            self.task
                .charge(add(params.len(), add(results.len(), 1)?)?)
                .await?;
            if calls == HostCalls::Suspend {
                let suspension = self
                    .suspend(Pending::Call(addr), completion, params.len())
                    .await?;
                return Ok(Some(Step::Call(Callback {
                    suspension,
                    key,
                    function: addr,
                    arity: params.len(),
                })));
            }
            let out = self.stack.values().count();
            let start = sub(out, params.len())?;
            self.stack
                .values_mut()
                .room(&mut self.task, results.len())
                .await?;
            for ty in results {
                self.stack.values_mut().put(&self.task, zero(*ty))?;
            }
            self.stack
                .values_mut()
                .call(
                    &self.task,
                    self.identity.ok_or(Error::Exhaustion)?,
                    key,
                    params.len(),
                    results.len(),
                )
                .await?;
            for (i, t) in indexed(results) {
                let val = self.stack.values().get(&self.task, add(out, i)?)?;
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
        addr: Option<FuncAddr>,
        completion: Completion,
        calls: HostCalls,
    ) -> Result<Step, Error> {
        if let Some(addr) = addr
            && let Some(step) = pin!(self.call(addr, CallMode::Regular, completion, calls)).await?
        {
            return Ok(step);
        }
        pin!(self.drive(completion, calls)).await
    }

    async fn drive(&mut self, completion: Completion, calls: HostCalls) -> Result<Step, Error> {
        let floor = self.floor()?;
        while self.stack.frame_count() > floor {
            let modules = &mut self.modules;
            let Some(fetched) = self
                .stack
                .advance(&mut self.task, move |owner| Ok(&modules.at(owner)?.view))
                .await?
            else {
                continue;
            };
            let frame = fetched.frame();
            let owner = frame.owner;
            let ins = fetched.instruction();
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
                    if let Some(step) = pin!(self.call(addr, mode, completion, calls)).await? {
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
                                | op::BR_ON_CAST
                                | op::BR_ON_CAST_FAIL
                        ) =>
                {
                    pin!(self.control(fetched)).await?
                }
                (op::DROP, _) => {
                    self.stack.values_mut().pop(&self.task)?;
                }
                (op::SELECT | op::TYPED_SELECT, _) => {
                    let c = self.stack.values_mut().pop(&self.task)?.i32()?;
                    let b = self.stack.values_mut().pop(&self.task)?;
                    if c == 0 {
                        let top = sub(self.stack.values().count(), 1)?;
                        self.stack.values_mut().set(&self.task, top, b)?;
                    }
                }
                (op::LOCAL_GET | op::LOCAL_SET | op::LOCAL_TEE, Immediate::U32(idx)) => {
                    let idx = add(frame.base, ix(idx)?)?;
                    if ins.op == op::LOCAL_GET {
                        let val = self.stack.values().get(&self.task, idx)?;
                        self.stack.values_mut().push(&mut self.task, val).await?;
                    } else {
                        let val = self.stack.values_mut().pop(&self.task)?;
                        self.stack.values_mut().set(&self.task, idx, val)?;
                        if ins.op == op::LOCAL_TEE {
                            self.stack.values_mut().put(&self.task, val)?;
                        }
                    }
                }
                (op::GLOBAL_SET, Immediate::U32(idx)) => {
                    self.assign_global(owner, idx)?;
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
                (_, Immediate::Notify(arg)) => {
                    if let Some(step) = pin!(self.notify(owner, arg, completion, calls)).await? {
                        return Ok(step);
                    }
                }
                // An exclusive store executes one agent at a time.
                (op::ATOMIC_FENCE, _) => (),
                (_, Immediate::Mem(arg, operation)) => {
                    let addr = self.addr(owner, Item::Memory(arg.memory))?;
                    let mut inputs = self.stack.values_mut().inputs(&self.task)?;
                    let pending = willclimb_memory::Pending::pop(operation, arg, || inputs.take())?;
                    let result = match pending {
                        willclimb_memory::Pending::Read(read) => {
                            Some(read.execute(self.memory_bytes(addr)?)?)
                        }
                        willclimb_memory::Pending::Write(write) => {
                            write.execute(self.memories.writes(&self.task.blocks(), addr)?)?
                        }
                    };
                    if let Some(v) = result {
                        self.stack.values_mut().put(&self.task, v)?;
                    }
                }
                _ => pin!(self.operand(owner, ins)).await?,
            }
        }
        self.task.check()?;
        match completion {
            Completion::Return(arity) => {
                self.visible.len = arity;
                Ok(Step::Return)
            }
            Completion::Instance(i) => Ok(Step::Instance(self.handle(i)?)),
        }
    }

    async fn notify(
        &mut self,
        owner: usize,
        arg: willclimb_types::MemArg,
        completion: Completion,
        calls: HostCalls,
    ) -> Result<Option<Step>, Error> {
        let memory = self.addr(owner, Item::Memory(arg.memory))?;
        let mem = self.memory_row(memory)?;
        let len = mem.byte_length();
        let shared = mem.bounds().shared();
        let count = self
            .stack
            .values_mut()
            .pop(&self.task)?
            .i32()?
            .cast_unsigned();
        let address =
            willclimb_memory::notify_address(self.stack.values_mut().pop(&self.task)?, arg, len)?;
        if calls == HostCalls::Suspend && shared && count != 0 {
            let suspension = self.suspend(Pending::Notify(count), completion, 0).await?;
            return Ok(Some(Step::Notify(Notification {
                suspension,
                wake: Wake {
                    memory,
                    address,
                    count,
                },
            })));
        }
        self.stack.values_mut().put(&self.task, Value::I32(0))?;
        Ok(None)
    }

    async fn control(&mut self, fetched: willclimb_stack::Fetched) -> Result<(), Error> {
        let frame = fetched.frame();
        let owner = frame.owner;
        let ins = fetched.instruction();
        match (ins.op, ins.arg) {
            (op::UNREACHABLE, _) => return Err(Trap::Unreachable.into()),
            (op::NOP, _) => (),
            (op::THROW, Immediate::U32(tag)) => pin!(self.throw(owner, Some(tag))).await?,
            (op::RETHROW, Immediate::U32(depth)) => {
                let id = self.stack.rethrow(ix(depth)?)?;
                let thrown = self.thrown(id)?.ok_or(Error::InvalidState)?;
                pin!(self.unwind(thrown)).await?;
            }
            (op::THROW_REF, Immediate::None) => pin!(self.throw(owner, None)).await?,
            (op::BR_ON_CAST | op::BR_ON_CAST_FAIL, Immediate::Cast { target, to, .. }) => {
                let v = self
                    .stack
                    .values()
                    .get(&self.task, sub(self.stack.values().count(), 1)?)?;
                if self.accept(owner, v, ValType::Ref(to)).await? == (ins.op == op::BR_ON_CAST) {
                    self.stack.branch(&mut self.task, ix(target)?).await?;
                }
            }
            _ => return Err(Error::InvalidState),
        }
        Ok(())
    }
    async fn callee(&mut self, owner: usize, ins: Instruction) -> Result<FuncAddr, Error> {
        let (ty, t) = match (ins.op, ins.arg) {
            (op::CALL | op::RETURN_CALL, Immediate::U32(i)) => {
                return self.func_addr(owner, i);
            }
            (op::CALL_REF | op::RETURN_CALL_REF, Immediate::U32(_)) => {
                return function(self.stack.values_mut().pop(&self.task)?);
            }
            (op::CALL_INDIRECT | op::RETURN_CALL_INDIRECT, Immediate::Pair(ty, t)) => (ty, t),
            _ => return Err(Error::InvalidState),
        };
        let value = self.stack.values_mut().pop(&self.task)?;
        let table = self.addr(owner, Item::Table(t))?;
        let v = self.get_element(table, address(value)?)?;
        let addr = function(v)?;
        if !self.accept(owner, v, defined(ty)).await? {
            return Err(Trap::TypeMismatch.into());
        }
        Ok(addr)
    }
    async fn operand(&mut self, owner: usize, ins: Instruction) -> Result<(), Error> {
        let value = match (ins.op, ins.arg) {
            (op::GLOBAL_GET, Immediate::U32(idx)) => {
                self.variable(self.addr(owner, Item::Global(idx))?)?.value
            }
            (op::I32_CONST, Immediate::I32(v)) => Value::I32(v),
            (op::I64_CONST, Immediate::I64(v)) => Value::I64(v),
            (op::F32_CONST, Immediate::F32(v)) => Value::F32(v),
            (op::F64_CONST, Immediate::F64(v)) => Value::F64(v),
            (op::V128_CONST, Immediate::V128(v)) => Value::V128(v),
            (op::REF_NULL, _) => Value::Ref(Reference::Null),
            (op::REF_IS_NULL, _) => Value::I32(i32::from(
                self.stack.values_mut().pop(&self.task)?.reference()? == Reference::Null,
            )),
            (op::REF_FUNC, Immediate::U32(idx)) => {
                Value::Ref(Reference::Func(self.func_addr(owner, idx)?))
            }
            (op::REF_EQ, _) => Value::I32(i32::from(
                self.stack.values_mut().pop(&self.task)?
                    == self.stack.values_mut().pop(&self.task)?,
            )),
            (op::REF_AS_NON_NULL, _) => {
                let v = self.stack.values_mut().pop(&self.task)?;
                if v.reference()? == Reference::Null {
                    return Err(Trap::Null.into());
                }
                v
            }
            (code, _) if code.between(op::STRUCT_NEW, op::ARRAY_INIT_ELEM) => {
                let linked = self.module_row(owner)?;
                let view = linked.view;
                let mut data: &[u8] = &[];
                let mut elem = willclimb_task::ElementItems::default();
                if let (op::ARRAY_NEW_DATA | op::ARRAY_INIT_DATA, Immediate::Pair(_, i)) =
                    (ins.op, ins.arg)
                {
                    let idx = ix(i)?;
                    data = self.data_span(linked, idx)?.slice(view.bytes)?;
                }
                if let (op::ARRAY_NEW_ELEM | op::ARRAY_INIT_ELEM, Immediate::Pair(_, i)) =
                    (ins.op, ins.arg)
                {
                    let idx = ix(i)?;
                    elem = self
                        .items
                        .segment(&self.task, self.element_span(linked, idx)?)?;
                }
                return pin!(self.heap.execute(
                    &mut self.task,
                    self.stack.values_mut(),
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
                let v = self.stack.values_mut().pop(&self.task)?;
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
                let r = self.stack.values_mut().pop(&self.task)?.reference()?;
                let r = match r {
                    Reference::Null => Reference::Null,
                    Reference::Extern(key) => Reference::Host(key),
                    Reference::Host(key) => Reference::Extern(key),
                    Reference::InternalExtern(i) => Reference::Eq(self.unwrap_extern(i)?),
                    Reference::Eq(r) => Reference::InternalExtern(self.wrap(r).await?),
                    Reference::Exn(_) | Reference::Func(_) => return Err(Error::InvalidState),
                };
                Value::Ref(r)
            }
            (op::REF_I31, _) => Value::Ref(Reference::Eq(EqRef::I31(I31::from_i32(
                self.stack.values_mut().pop(&self.task)?.i32()?,
            )))),
            (op::I31_GET_S | op::I31_GET_U, _) => {
                let Reference::Eq(EqRef::I31(n)) =
                    self.stack.values_mut().pop(&self.task)?.reference()?
                else {
                    return Err(Trap::Null.into());
                };
                let v = if ins.op == op::I31_GET_S {
                    n.signed()
                } else {
                    n.unsigned().cast_signed()
                };
                Value::I32(v)
            }
            _ => {
                let mut inputs = self.stack.values_mut().inputs(&self.task)?;
                let pop = || inputs.take();
                match (ins.op.operand(), ins.arg) {
                    (op::Operand::None, Immediate::None) => numeric(ins.op, pop)?,
                    (op::Operand::Lane(operation), Immediate::U32(i)) => {
                        willclimb_numeric::lane(operation, i.into(), pop)?
                    }
                    (op::Operand::V128, Immediate::V128(mask)) if ins.op == op::I8X16_SHUFFLE => {
                        willclimb_numeric::shuffle(mask, pop)?
                    }
                    _ => return Err(Trap::InvalidState.into()),
                }
            }
        };
        self.stack.values_mut().push(&mut self.task, value).await?;
        Ok(())
    }

    pub fn internal_extern(&self, i: HostRef<WrappedId>) -> Result<HostRef<EqRef>, Error> {
        self.check()?;
        let owner = self.identity.ok_or(Error::Exhaustion)?;
        let raw = self.unwrap_extern(willclimb_task::bound(owner, i)?)?;
        Ok(willclimb_task::equality(owner, raw))
    }
    pub async fn wrap_extern(&mut self, r: HostRef<EqRef>) -> Result<HostRef<WrappedId>, Error> {
        self.check()?;
        let owner = self.identity.ok_or(Error::Exhaustion)?;
        let r = willclimb_task::bound(owner, r)?;
        self.admit_wrapper(r).await?;
        Ok(willclimb_task::wrapped(owner, self.wrap(r).await?))
    }

    async fn admit_wrapper(&mut self, r: EqRef) -> Result<(), Error> {
        if self.published == 0
            || !self
                .accept(
                    0,
                    Value::Ref(Reference::Eq(r)),
                    ValType::reference(false, HeapType::Eq),
                )
                .await?
        {
            return Err(Error::Argument);
        }
        Ok(())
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
                if i.0 >= self.wrapped.count() {
                    return Ok(false);
                }
                self.unwrap_extern(i)?;
                HeapType::Extern
            }
            Reference::Exn(i) => {
                if i.0 >= self.exceptions.rows().count() {
                    return Ok(false);
                }
                self.exceptions.rows().get(&self.task, i.0)?;
                HeapType::Exn
            }
            Reference::Host(_) => HeapType::Any,
            Reference::Eq(EqRef::I31(_)) => HeapType::I31,
            Reference::Func(addr) => {
                let Some((origin, signature)) =
                    self.reference_type(addr, links::ReferenceSite::Value)?
                else {
                    return Ok(false);
                };
                return self.subtype(origin, defined(signature), owner, ty).await;
            }
            Reference::Eq(EqRef::Struct(i) | EqRef::Array(i)) => {
                if i >= self.heap.objects().count() {
                    return Ok(false);
                }
                let obj = self.heap.objects().get(&self.task, i)?;
                let kind = get(self.module_row(obj.owner)?.view.types, obj.ty)?.kind;
                if !matches!(
                    (r, kind),
                    (Reference::Eq(EqRef::Struct(_)), Composite::Struct(_))
                        | (Reference::Eq(EqRef::Array(_)), Composite::Array(_))
                ) {
                    return Ok(false);
                }
                return self.subtype(obj.owner, defined(obj.ty), owner, ty).await;
            }
        };
        Ok(self
            .module_row(owner)?
            .view
            .matches(ValType::reference(false, heap), ty)?)
    }

    async fn bulk(&mut self, owner: usize, ins: Instruction) -> Result<(), Error> {
        match (ins.op, ins.arg) {
            (op::TABLE_GET | op::TABLE_SET, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Table(idx))?;
                if ins.op == op::TABLE_SET {
                    let v = self.stack.values_mut().pop(&self.task)?;
                    let slot = address(self.stack.values_mut().pop(&self.task)?)?;
                    self.set_element(addr, slot, v)?;
                } else {
                    let slot = address(self.stack.values_mut().pop(&self.task)?)?;
                    let value = self.get_element(addr, slot)?;
                    self.stack.values_mut().put(&self.task, value)?;
                }
            }
            (op::MEMORY_SIZE | op::MEMORY_GROW, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Memory(idx))?;
                let mem = self.memory_row(addr)?;
                let wide = mem.bounds().wide();
                let val = if ins.op == op::MEMORY_GROW {
                    let growth =
                        match GrowthDelta::operand(self.stack.values_mut().pop(&self.task)?, wide)?
                        {
                            GrowthDelta::Units(count) => {
                                self.memories.grow(addr, &mut self.task, count).await?
                            }
                            GrowthDelta::TooLarge => Growth::Refused,
                        };
                    growth.instruction(wide)?
                } else {
                    size(mem.pages()?, wide)?
                };
                self.stack.values_mut().push(&mut self.task, val).await?;
            }
            (op::DATA_DROP, Immediate::U32(idx)) => self
                .data
                .drop_data(&self.task, add(self.module_row(owner)?.data, ix(idx)?)?)?,
            (op::ELEM_DROP, Immediate::U32(idx)) => self
                .elements
                .drop_segment(&self.task, add(self.module_row(owner)?.elements, ix(idx)?)?)?,
            (op::TABLE_GROW | op::TABLE_SIZE, Immediate::U32(idx)) => {
                let addr = self.addr(owner, Item::Table(idx))?;
                let value = if ins.op == op::TABLE_GROW {
                    self.grow_table(addr).await?
                } else {
                    self.table_size(addr)?
                };
                self.stack.values_mut().push(&mut self.task, value).await?;
            }
            _ => return pin!(self.modify(owner, ins)).await,
        }
        Ok(())
    }
    async fn modify(&mut self, owner: usize, ins: Instruction) -> Result<(), Error> {
        match (ins.op, ins.arg) {
            (op::MEMORY_FILL | op::TABLE_FILL, Immediate::U32(idx)) => {
                let [dst, value, n] = self.stack.values_mut().pop_bulk(&self.task)?;
                let n = address(n)?;
                let dst = address(dst)?;
                let i = idx;
                if ins.op == op::MEMORY_FILL {
                    let addr = self.addr(owner, Item::Memory(i))?;
                    let access = self.task.blocks();
                    let mut bytes = self.memories.writes(&access, addr)?;
                    let to = range(dst, n, bytes.read().len(), Trap::MemoryBounds)?;
                    access.charge(n).await?;
                    bytes.get_mut(to).ok_or(Error::InvalidState)?.fill(
                        u8::try_from(value.i32()? & i32::from(u8::MAX))
                            .map_err(|_| Error::InvalidState)?,
                    );
                } else {
                    let addr = self.addr(owner, Item::Table(i))?;
                    self.fill_table(addr, dst, n, value).await?;
                }
            }
            (
                op::MEMORY_INIT | op::MEMORY_COPY | op::TABLE_INIT | op::TABLE_COPY,
                Immediate::Pair(a, b),
            ) => {
                let [dst, src, n] = self.stack.values_mut().pop_bulk(&self.task)?;
                let n = address(n)?;
                let src = address(src)?;
                let dst = address(dst)?;
                match ins.op {
                    op::MEMORY_INIT => {
                        let addr = self.addr(owner, Item::Memory(b))?;
                        let module = self.module_row(owner)?;
                        let d = self.data_span(module, ix(a)?)?;
                        self.init_memory(addr, d.slice(module.view.bytes)?, dst, src, n)
                            .await?;
                    }
                    op::TABLE_INIT => {
                        let addr = self.addr(owner, Item::Table(b))?;
                        let span = self.element_span(self.module_row(owner)?, ix(a)?)?;
                        self.init_table(addr, span, dst, src, n).await?;
                    }
                    op::MEMORY_COPY => {
                        let dst = (self.addr(owner, Item::Memory(a))?, dst);
                        let src = (self.addr(owner, Item::Memory(b))?, src);
                        self.memories.copy(&mut self.task, dst, src, n).await?;
                    }
                    _ => {
                        let dst = (self.addr(owner, Item::Table(a))?, dst);
                        let src = (self.addr(owner, Item::Table(b))?, src);
                        self.tables.copy(&mut self.task, dst, src, n).await?;
                    }
                }
            }
            _ => return Err(Error::InvalidState),
        }
        Ok(())
    }

    /// Reacquire an exception from the authenticated checkpoint. A saved
    /// index cannot claim an exception created after the restore.
    pub fn restored_exception(&self, id: ExceptionId) -> Result<HostException, Error> {
        self.check()?;
        if id.0 >= self.restored_exceptions {
            return Err(Error::Argument);
        }
        self.exception_at(id)
    }

    fn exception_at(&self, id: ExceptionId) -> Result<HostException, Error> {
        self.check()?;
        if id.0 >= self.exceptions.rows().count() {
            return Err(Error::Argument);
        }
        self.exceptions.rows().get(&self.task, id.0)?;
        self.task.check()?;
        Ok(willclimb_task::exception(
            self.identity.ok_or(Error::Exhaustion)?,
            id,
        ))
    }

    pub fn exception_payload(
        &self,
        exception: HostException,
    ) -> Result<(TagId, Values<'_>), Error> {
        self.check()?;
        let store = willclimb_task::issuer(self.identity, exception)?;
        self.exceptions
            .host_payload(&self.task, store, exception.id().0)
    }

    pub async fn exception(
        &mut self,
        entry: TagEntry,
        args: &[HostValue],
    ) -> Result<HostException, Error> {
        self.make_exception(entry, Source::Host(args)).await
    }
    async fn make_exception(
        &mut self,
        entry: TagEntry,
        args: Source<'_>,
    ) -> Result<HostException, Error> {
        self.check()?;
        let tag = self.select(entry)?;
        let store = self.identity.ok_or(Error::Exhaustion)?;
        let t = self.granted_tag(tag)?.ok_or(Error::Argument)?;
        let params = self.view(t.owner)?.signature(t.ty)?.0;
        let args = Arguments::admit(self.identity, args, params.len())?;
        self.task.charge(add(args.len(), 1)?).await?;
        for (index, ty) in indexed(params) {
            let value = args.get(index)?;
            if !self.accept(t.owner, value, *ty).await? {
                return Err(Error::Argument);
            }
        }
        let thrown = save_exception(&mut self.task, &mut self.exceptions, tag, args).await?;
        Ok(willclimb_task::exception(store, thrown.id))
    }

    fn thrown(&self, id: ExceptionId) -> Result<Option<Thrown>, Error> {
        let rows = self.exceptions.rows();
        if id.0 >= rows.count() {
            return Ok(None);
        }
        Ok(Some(Thrown {
            id,
            exception: rows.get(&self.task, id.0)?,
        }))
    }

    async fn throw(&mut self, owner: usize, tag: Option<u32>) -> Result<(), Error> {
        let thrown = if let Some(idx) = tag {
            let tag = TagId(self.addr(owner, Item::Tag(idx))?);
            let t = self.tag(tag)?;
            let len = self.view(t.owner)?.signature(t.ty)?.0.len();
            self.task.charge(len).await?;
            let top = sub(self.stack.values().count(), len)?;
            let args = self.stack.values().read_from(&self.task, top)?;
            let thrown = save_exception(
                &mut self.task,
                &mut self.exceptions,
                tag,
                Arguments::admit(self.identity, Source::Local(args), len)?,
            )
            .await?;
            self.stack.values_mut().truncate(&self.task, top)?;
            thrown
        } else {
            let Reference::Exn(id) = self.stack.values_mut().pop(&self.task)?.reference()? else {
                return Err(Trap::Null.into());
            };
            self.thrown(id)?.ok_or(Error::InvalidState)?
        };
        self.unwind(thrown).await
    }

    async fn unwind(&mut self, thrown: Thrown) -> Result<(), Error> {
        let Thrown { id, exception: ex } = thrown;
        self.task.check()?;
        let floor = self.floor()?;
        while self.stack.frame_count() > floor {
            let f = self.stack.frame(&self.task)?;
            let view = self.view(f.owner)?;
            while self.stack.label_count() > f.labels {
                self.task.charge(1).await?;
                let start = match self.stack.pop_handler(&mut self.task, id)? {
                    Some(Handler::Table(start)) => start,
                    Some(Handler::Legacy {
                        first: mut pc,
                        mut caught,
                    }) => {
                        loop {
                            caught.charge_arm().await?;
                            let arm = Reader::at(view.bytes, pc)?.instruction()?;
                            match (arm.op, arm.arg) {
                                (op::DELEGATE, Immediate::U32(depth)) => {
                                    caught.delegate(depth)?;
                                    break;
                                }
                                (op::CATCH, Immediate::U32(tag)) => {
                                    let tag = self
                                        .addresses
                                        .resolve(
                                            caught.task(),
                                            &self.modules,
                                            f.owner,
                                            Item::Tag(tag),
                                        )?
                                        .ok_or(Error::InvalidState)?;
                                    if TagId(tag) != ex.tag {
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
                            caught.enter()?;
                            if arm.op == op::CATCH {
                                self.push_payload(id, ex).await?;
                            }
                            return self.stack.jump(&mut self.task, arm.next);
                        }
                        continue;
                    }
                    None => continue,
                };
                let mut reader = Reader::at(view.bytes, start)?;
                for _ in 0..reader.u32()? {
                    self.task.charge(1).await?;
                    let catch = reader.catch()?;
                    if let Some(i) = catch.tag {
                        if TagId(self.addr(f.owner, Item::Tag(i))?) != ex.tag {
                            continue;
                        }
                        self.push_payload(id, ex).await?;
                    }
                    if catch.reference {
                        self.stack
                            .values_mut()
                            .push(&mut self.task, Value::Ref(Reference::Exn(id)))
                            .await?;
                    }
                    return self.stack.branch(&mut self.task, ix(catch.target)?).await;
                }
            }
        }
        Err(Error::Exception(willclimb_task::exception(
            self.identity.ok_or(Error::Exhaustion)?,
            id,
        )))
    }

    async fn push_payload(&mut self, id: ExceptionId, ex: Exception) -> Result<(), Error> {
        self.task.charge(ex.payload.len).await?;
        self.stack
            .values_mut()
            .room(&mut self.task, ex.payload.len)
            .await?;
        // The handler was selected before a possible storage wait. Only the
        // same exception may supply its fields, on this checked header loan.
        let record = self.exceptions.select(&self.task, id.0)?;
        if record.header().tag != ex.tag || record.header().payload != ex.payload {
            return Err(Error::InvalidState);
        }
        for v in record.payload()?.iter() {
            self.stack.values_mut().put(&self.task, v)?;
        }
        Ok(())
    }
}

/// One import, including any catalog images parsed before the store header.
#[must_use]
pub struct StoreImport<'h, H> {
    verification: Verification<'h, H>,
    spent: usize,
}

impl<'h, H: Host> StoreImport<'h, H> {
    pub fn new(
        host: &'h H,
        policy: Policy,
        checkpoint: &Checkpoint,
    ) -> Result<Self, SnapshotError> {
        let verification = Verification::new(host, policy, checkpoint)?;
        Ok(Self {
            verification,
            spent: 0,
        })
    }

    pub const fn policy(&self) -> &Policy {
        self.verification.policy()
    }

    /// The caller's per-image limits can only narrow the allowance.
    /// Preserve completed debits even when parsing fails.
    pub fn parse(&mut self, bytes: &[u8], limits: &mut Limits) -> Result<Module<H>, ParseError> {
        let cap = match self.policy().limit(Resource::VerifyWork) {
            Limit::Finite(n) => n,
            Limit::Unlimited => usize::MAX,
        };
        let left = cap.checked_sub(self.spent).ok_or(ParseError::Capacity)?;
        let work = limits.work.min(left);
        let mut budget = Limits {
            work,
            bytes: limits.bytes,
        };
        let result = module::parse_metered(
            self.verification.host(),
            bytes,
            &mut budget,
            &Layout::default(),
        );
        let used = work.checked_sub(budget.work).ok_or(ParseError::Capacity)?;
        self.spent = self.spent.checked_add(used).ok_or(ParseError::Capacity)?;
        limits.work = limits.work.checked_sub(used).ok_or(ParseError::Capacity)?;
        limits.bytes = budget.bytes;
        result
    }

    /// Consume this admission to verify instances against the exact
    /// checkpoint under the remaining work and the original live limits.
    pub async fn finish(
        self,
        modules: &[&'h Module<H>],
        reader: &mut impl SnapshotReader,
        mut authorize: impl FnMut(Instance, &str, &str, u32) -> Option<u32> + Send,
    ) -> Result<(Store<'h, H>, BridgePayer), SnapshotError> {
        let (input, mut task) = self.verification.open(reader)?;
        // Verifying tasks bound this balance by VerifyWork and replace
        // it with saved guest fuel only when end_restore succeeds.
        task.charge(self.spent).await?;
        let (mut store, payer) = BridgePayer::open(task)?;
        let result = pin!(store.read_snapshot(modules, input, &mut authorize)).await;
        store.end_restore(result, authorize)?;
        Ok((store, payer))
    }
}

/// Holds exclusive access to both balances until synchronous publication.
/// Dropping this value leaves live and retained memory unchanged.
#[must_use]
pub struct Retention<'a, H> {
    host: &'a H,
    memory: Reservation<'a>,
    retained: &'a mut usize,
    total: usize,
}

impl<H: Host> Retention<'_, H> {
    /// On error the adapter must leave its snapshotted extent unchanged.
    pub fn publish(self, install: impl FnOnce() -> Result<(), Error>) -> Result<(), Error> {
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        install()?;
        self.memory.commit();
        *self.retained = self.total;
        Ok(())
    }
}

// The validated root can be followed by reference conversions. Its
// allocating operator bounds the operand walk during restore.
#[derive(Clone, Copy)]
struct ConstructorBody {
    pc: usize,
    operator: usize,
}

#[derive(Clone, Copy)]
enum ConstructorSite {
    Global(GlobalAddr),
    Item(usize),
}

// Matching integer imports fixes array lengths and integer operands, but
// unrelated float and vector globals can still differ between instances.
#[derive(Clone, Copy)]
struct SiblingFields {
    id: usize,
    fields: Span,
    inputs: instances::SiblingInputs,
}

impl SiblingFields {
    const fn span(self, value: Value) -> Option<(usize, Span)> {
        if self.inputs.fixes(value) {
            Some((self.id, self.fields))
        } else {
            None
        }
    }
}

/// A constructor with no global imports fixes inline bits and reference
/// kinds. Addresses can differ even for instances of the same module.
#[derive(Clone, Copy, PartialEq)]
enum ConstructorRef {
    Null,
    Direct(CapturedEq),
    LocalFunction(u32),
    ImportedFunction,
    Wrapped(CapturedEq),
    External,
    Host,
    Exn,
}

impl ConstructorRef {
    // With no imported globals, a captured aggregate belongs
    // to the same contiguous initializer prefix. Each constructor
    // contributes one allocation regardless of its field count.
    fn project<H>(
        store: &Store<'_, H>,
        root: usize,
        value: Value,
    ) -> Result<Value<Self>, SnapshotError>
    where
        H: Host,
    {
        Ok(match value {
            Value::I32(n) => Value::I32(n),
            Value::I64(n) => Value::I64(n),
            Value::F32(n) => Value::F32(n),
            Value::F64(n) => Value::F64(n),
            Value::V128(n) => Value::V128(n),
            Value::Ref(r) => Value::Ref(match r {
                Reference::Null => Self::Null,
                Reference::Eq(r) => Self::Direct(CapturedEq::project(root, r)?),
                Reference::Func(addr) => {
                    let function = store.function(addr)?;
                    let owner = store.heap.objects().get(&store.task, root)?.owner;
                    // An import can be a new host entry or an earlier
                    // instance's export. Only definitions have fixed indices.
                    if function.owner == owner && function.host.is_none() {
                        Self::LocalFunction(function.index)
                    } else {
                        Self::ImportedFunction
                    }
                }
                Reference::InternalExtern(id) => {
                    Self::Wrapped(CapturedEq::project(root, store.unwrap_extern(id)?)?)
                }
                Reference::Extern(_) => Self::External,
                Reference::Host(_) => Self::Host,
                Reference::Exn(_) => Self::Exn,
            }),
        })
    }
}

// A wrapper number can differ across instances or be reused when an
// inline value is interned. Compare its payload in the same coordinates
// as a direct capture, keeping the two reference kinds distinct.
#[derive(Clone, Copy, PartialEq)]
enum CapturedEq {
    I31(I31),
    Struct(core::num::NonZeroUsize),
    Array(core::num::NonZeroUsize),
}

impl CapturedEq {
    fn project(root: usize, r: EqRef) -> Result<Self, SnapshotError> {
        let distance = |id| {
            root.checked_sub(id)
                .and_then(core::num::NonZeroUsize::new)
                .ok_or(SnapshotError::Identity)
        };
        Ok(match r {
            EqRef::I31(n) => Self::I31(n),
            EqRef::Struct(id) => Self::Struct(distance(id)?),
            EqRef::Array(id) => Self::Array(distance(id)?),
        })
    }
}

enum PendingFields<'a> {
    Node(ConstructorNode<'a>, Option<usize>),
    Computed(ConstructorBody, ConstructorSite),
}

enum RootFields {
    Direct(InitialFields, Option<EqRef>),
    // A default array has known immutable cells even when its length
    // expression exceeded the replay allowance.
    DefaultArray,
    Uniform(Option<Value>),
}

#[derive(Clone, Copy)]
enum InitialFields {
    Scalars {
        ty: u32,
        length: usize,
    },
    Children {
        ty: u32,
        length: usize,
    },
    Defaults(u32),
    Repeated {
        ty: u32,
        length: usize,
        fill: Option<Value>,
    },
}

impl InitialFields {
    const fn matches(self, declared: u32, count: usize) -> bool {
        match self {
            Self::Defaults(ty) => ty == declared,
            Self::Scalars { ty, length }
            | Self::Children { ty, length }
            | Self::Repeated { ty, length, .. } => ty == declared && length == count,
        }
    }

    fn accepts(
        self,
        store: &Store<'_, impl Host>,
        index: usize,
        ty: Packed,
        value: Value,
    ) -> Result<bool, Error> {
        match self {
            Self::Scalars { .. } => Self::operand(
                store,
                store.stack.values().get(&store.task, index)?,
                ty,
                value,
            ),
            Self::Children { length, .. } => {
                // The declaration has already checked the external hierarchy.
                // Compare the wrapped child's actual identity with the one
                // issued by the constructor, even across sibling wrappers.
                let value = if let Value::Ref(Reference::InternalExtern(id)) = value {
                    Value::Ref(Reference::Eq(store.unwrap_extern(id)?))
                } else {
                    value
                };
                let operands = store.stack.values();
                let base = sub(operands.count(), length)?;
                Ok(packed(operands.get(&store.task, add(base, index)?)?, ty)? == value)
            }
            Self::Repeated {
                fill: Some(expected),
                ..
            } => Self::operand(store, expected, ty, value),
            Self::Defaults(_) | Self::Repeated { fill: None, .. } => Ok(zero(ty.unpack()) == value),
        }
    }

    fn operand(
        store: &Store<'_, impl Host>,
        source: Value,
        ty: Packed,
        saved: Value,
    ) -> Result<bool, Error> {
        let expected = packed(source, ty)?;
        Ok(match (expected, saved) {
            (Value::Ref(Reference::InternalExtern(id)), Value::Ref(Reference::Eq(r)))
            | (Value::Ref(Reference::Eq(r)), Value::Ref(Reference::InternalExtern(id))) => {
                store.unwrap_extern(id)? == r
            }
            (Value::Ref(Reference::Host(a)), Value::Ref(Reference::Extern(b)))
            | (Value::Ref(Reference::Extern(a)), Value::Ref(Reference::Host(b))) => a == b,
            _ => expected == saved,
        })
    }
}

/// Object creation order across local globals and element vectors.
#[derive(Default)]
struct ConstructorRows {
    end: usize,
    tree: Option<ConstructorTree>,
    owner: usize,
    global: usize,
    base: usize,
    item: usize,
}

struct ConstructorTree {
    pc: usize,
    literals: usize,
    ids: core::ops::Range<usize>,
}

impl ConstructorTree {
    // Decode one bounded sequence per admitted object plus one stop
    // per root. Never traverse an arbitrary scalar expression.
    fn read(
        view: &View<'_>,
        body: ConstructorBody,
        start: usize,
        end: usize,
        cells: usize,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<Option<Self>, SnapshotError> {
        // Keep the single-literal proof even if a shortened child claims
        // fewer cells than its immutable declaration.
        let allowance = cells.max(sub(end, start)?);
        let mut remaining = allowance;
        let mut first = end;
        let mut at = body.pc;
        while at <= body.operator {
            check()?;
            let Some((_, next)) = ConstructorNode::read(view, at, &mut remaining, &check)? else {
                return Ok(None);
            };
            if first <= start {
                return Err(SnapshotError::Identity);
            }
            first = sub(first, 1)?;
            at = next;
        }
        Ok(Some(Self {
            pc: body.pc,
            literals: sub(allowance, remaining)?,
            ids: first..end,
        }))
    }

    fn advance<'a>(
        &mut self,
        v: &View<'a>,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<(usize, PendingFields<'a>), Error> {
        let id = self.ids.next().ok_or(Error::InvalidState)?;
        let (node, next) = ConstructorNode::read(v, self.pc, &mut self.literals, check)?
            .ok_or(Error::InvalidState)?;
        self.pc = next;
        let child = (!self.ids.is_empty()).then_some(id);
        Ok((id, PendingFields::Node(node, child)))
    }
}

// A literal before a zero-operand constructor belongs to an enclosing
// constructor. Keep it with the decoded node until earlier children have
// been verified, then publish it on the already funded initializer stack.
struct ConstructorNode<'a> {
    literals: &'a [u8],
    kind: NodeKind,
}

enum NodeKind {
    DefaultStruct(u32),
    Struct(u32, usize),
    FixedArray(u32, usize),
}

impl<'a> ConstructorNode<'a> {
    fn replay(
        self,
        store: &mut Store<'_, impl Host>,
        child: Option<usize>,
    ) -> Result<RootFields, Error> {
        let mut at = 0;
        while at < self.literals.len() {
            store.task.check()?;
            let ins = decode(self.literals, at)?;
            at = ins.next;
            let value = literal(ins).ok_or(Error::InvalidState)?;
            store.stack.values_mut().put(&store.task, value)?;
        }
        let (fields, reference) = match self.kind {
            NodeKind::DefaultStruct(ty) => (InitialFields::Defaults(ty), child.map(EqRef::Struct)),
            NodeKind::Struct(ty, length) => (
                InitialFields::Children { ty, length },
                child.map(EqRef::Struct),
            ),
            NodeKind::FixedArray(ty, length) => (
                InitialFields::Children { ty, length },
                child.map(EqRef::Array),
            ),
        };
        Ok(RootFields::Direct(fields, reference))
    }

    // Retain the exact literal bytes, so replay cannot switch images.
    fn read(
        v: &View<'a>,
        mut pc: usize,
        remaining: &mut usize,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<Option<(Self, usize)>, Error> {
        let mut ins = decode(v.bytes, pc)?;
        if ins.op == op::EXTERN_CONVERT_ANY {
            pc = ins.next;
            ins = decode(v.bytes, pc)?;
        }
        let start = pc;
        while literal(ins).is_some() {
            if *remaining == 0 {
                return Ok(None);
            }
            check()?;
            *remaining = sub(*remaining, 1)?;
            pc = ins.next;
            ins = decode(v.bytes, pc)?;
        }
        let literals = v.bytes.get(start..pc).ok_or(Error::InvalidState)?;
        let kind = match (ins.op, ins.arg) {
            (op::STRUCT_NEW_DEFAULT, Immediate::U32(ty)) => NodeKind::DefaultStruct(ty),
            (op::STRUCT_NEW, Immediate::U32(ty)) => {
                let Composite::Struct(span) = get(v.types, ty)?.kind else {
                    return Err(Error::InvalidState);
                };
                NodeKind::Struct(ty, span.len)
            }
            (op::ARRAY_NEW_FIXED, Immediate::Pair(ty, len)) => NodeKind::FixedArray(ty, ix(len)?),
            _ => return Ok(None),
        };
        Ok(Some((Self { literals, kind }, ins.next)))
    }
}

/// Constructor results increase in address order in both the global
/// and element registries. Each walk visits an object prefix at most once.
#[derive(Default)]
struct ConstructorPrefix {
    first: usize,
    next: usize,
}

impl ConstructorPrefix {
    fn advance<H>(
        self,
        store: &Store<'_, H>,
        owner: usize,
        root: AllocationOrdinal,
        value: Value,
    ) -> Result<Self, SnapshotError>
    where
        H: Host,
    {
        let Self {
            mut first,
            mut next,
        } = self;
        let id = store.constructor_object(value)?;
        // expect_value checks the reference kind against the object.
        // next_constructor checks its exact type against the module.
        let offset = root.index().map_err(Error::from)?;
        // Initializers allocate a contiguous prefix for their instance.
        // Earlier instances can allocate again between instantiations,
        // so advance to the next owner without assuming sorted owners.
        let rows = store.heap.objects();
        if rows.get(&store.task, first)?.owner != owner {
            while next < id {
                store.task.check()?;
                if rows.get(&store.task, next)?.owner >= owner {
                    break;
                }
                next = add(next, 1)?;
            }
            first = next;
        }
        if id < next || add(first, offset)? != id {
            return Err(SnapshotError::Identity);
        }
        // Nested and mutable allocations also consume ordinals. Check
        // each intervening row once, even if no initializer retains it.
        while next <= id {
            store.task.check()?;
            if rows.get(&store.task, next)?.owner != owner {
                return Err(SnapshotError::Identity);
            }
            next = add(next, 1)?;
        }
        Ok(Self { first, next })
    }
}

struct FixedOperand {
    value: Value,
    next: usize,
}

/// A verification walk cannot allocate a reference or issue a wrapper.
#[derive(Clone, Copy)]
enum VerifiedInteger {
    I32(i32),
    I64(i64),
    I31(I31),
}

impl VerifiedInteger {
    const fn value(self) -> Value {
        match self {
            Self::I32(n) => Value::I32(n),
            Self::I64(n) => Value::I64(n),
            Self::I31(n) => Value::Ref(Reference::Eq(EqRef::I31(n))),
        }
    }
}

/// Direct results are checked by declaration index during linking.
/// Wrapped results are checked by address after reconstructing the registry.
#[derive(Clone, Copy)]
enum IntegerSite {
    Direct(u32),
    Wrapped(GlobalAddr),
    Element(usize, usize),
}

/// Fixed scalars come from the linked module. Other expressions can allocate
/// identities and must retain their saved result without running again.
enum ValueSource {
    Fixed(Value),
    // A host-created immutable global may override the module literal, but
    // it cannot acquire a function after creation. This module has none.
    HostGlobal { functions: usize },
    Saved,
}

impl ValueSource {
    fn admit(self, saved: Value) -> Result<Value, SnapshotError> {
        match self {
            Self::Fixed(expected) if expected != saved => Err(SnapshotError::Identity),
            Self::Fixed(expected) => Ok(expected),
            Self::HostGlobal { functions } => {
                if let Value::Ref(Reference::Func(addr)) = saved
                    && addr.0 >= functions
                {
                    return Err(SnapshotError::Identity);
                }
                Ok(saved)
            }
            Self::Saved => Ok(saved),
        }
    }
}

#[must_use]
enum ImportLink {
    Bound,
    Rejected,
}

enum Position {
    Existing(usize),
    Vacant { parent: usize, right: bool },
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Node {
    parent: usize,
    left: usize,
    right: usize,
    level: core::num::NonZeroUsize,
}

impl Node {
    const fn new() -> Self {
        Self {
            parent: NONE,
            left: NONE,
            right: NONE,
            level: core::num::NonZeroUsize::MIN,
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
        task: &Task<'_, H>,
        rows: &mut links::Rows<H, Option<Identity>>,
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
        let mut nodes = rows.nodes(task)?;
        let rows = &mut nodes;
        rows.edit(parent)?.set_child(right, node);
        rows.edit(node)?.parent = parent;
        while parent != NONE {
            let row = *rows.at(parent)?;
            // Skew: a horizontal link must lean right.
            if row.left != NONE && rows.at(row.left)?.level == row.level {
                parent = self.rotate(rows, parent, false)?;
            }
            let row = *rows.at(parent)?;
            // Split two consecutive horizontal links. Each level now
            // contains at most two nodes on any search path.
            if row.right != NONE {
                let far = rows.at(row.right)?.right;
                if far != NONE && rows.at(far)?.level == row.level {
                    parent = self.rotate(rows, parent, true)?;
                    rows.edit(parent)?.level = row.level.checked_add(1).ok_or(Error::Overflow)?;
                }
            }
            parent = rows.at(parent)?.parent;
        }
        Ok(())
    }

    fn rotate(
        &mut self,
        rows: &mut links::Nodes<'_>,
        root: usize,
        right: bool,
    ) -> Result<usize, Error> {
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

/// Preserve successful zero growth even at the largest unsigned table32 size.
/// Only Wasm instructions encode refusal as an all-ones index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Growth {
    Previous(usize),
    Refused,
}

impl Growth {
    fn instruction(self, wide: bool) -> Result<Value, Trap> {
        match self {
            Self::Previous(n) => size(n, wide),
            Self::Refused if wide => Ok(Value::I64(-1)),
            Self::Refused => Ok(Value::I32(-1)),
        }
    }
}

/// A valid delta outside the host address space is a refused growth.
enum GrowthDelta {
    Units(usize),
    TooLarge,
}

impl GrowthDelta {
    fn operand(value: Value, wide: bool) -> Result<Self, Trap> {
        let n = if wide {
            value.i64()?.cast_unsigned()
        } else {
            u64::from(value.i32()?.cast_unsigned())
        };
        Ok(match usize::try_from(n) {
            Ok(count) => Self::Units(count),
            Err(_) => Self::TooLarge,
        })
    }
}

struct InitialStorage {
    cells: usize,
    bytes: usize,
}

impl InitialStorage {
    fn of<K>(definitions: &module::Definitions<K>) -> Result<Self, Error>
    where
        K: StoreKind,
    {
        let cells = mul(extent(definitions.total())?, K::UNIT)?;
        let bytes = mul(cells, size_of::<K::Cell>())?;
        // Only individual allocations, not their sum, must fit isize.
        let largest = mul(extent(definitions.largest())?, K::UNIT)?;
        core::alloc::Layout::array::<K::Cell>(largest).map_err(|_| Error::Overflow)?;
        Ok(Self { cells, bytes })
    }
}

/// Exclusive access to one pending call or notification. Dropping the
/// selection leaves the suspension intact.
pub struct Reply<'s, 'a, H: Host> {
    call: Suspended,
    base: usize,
    store: &'s mut Store<'a, H>,
}

impl<H: Host> Reply<'_, '_, H> {
    /// Supply results or throw into the selected Wasm frames.
    /// Wrong result counts or types and foreign references or exceptions
    /// leave the ticket pending. Correct the reply or explicitly abandon
    /// this entry. A well-formed reply consumes the ticket.
    pub async fn resume(self, reply: Result<&[HostValue], CallbackError>) -> Result<Step, Error> {
        pin!(self.submit(reply.map(Source::Host))).await
    }

    async fn submit(self, reply: Result<Source<'_>, CallbackError>) -> Result<Step, Error> {
        let store = &mut *self.store;
        store.check()?;
        if let Err(CallbackError::Exception(exception)) = reply {
            willclimb_task::issuer(store.identity, exception)?;
        }
        // The boundary includes the arguments of a suspended import.
        // Resolve its exact signature before retiring the ticket.
        let end = self.call.boundary().values();
        let (start, reply) = match self.call.operation() {
            Pending::Call(addr) => match reply {
                Ok(values) => return pin!(inputs::deliver(self, values)).await,
                Err(error) => {
                    let f = store.function(addr)?;
                    let v = store.view(f.owner)?;
                    let (params, _) = v.signature(get(v.funcs, f.index)?.ty())?;
                    (sub(end, params.len())?, Err(error))
                }
            },
            Pending::Notify(limit) => {
                let reply = match reply {
                    Ok(values) => Ok(inputs::Woken::admit(store.identity, values, limit)?),
                    Err(error) => Err(error),
                };
                (end, reply)
            }
        };
        // An exception or wake answer still belongs to the selected
        // suspension. Rewind only nested results, keeping its arguments
        // and ticket available if a stop precedes the cut.
        store.reentry = Reentry::Stopped;
        let rewind = store
            .stack
            .replace_arguments(&mut store.task, self.call.boundary(), end, 0)
            .await;
        if matches!(rewind, Err(Error::Cancelled)) {
            store.reentry = Reentry::Ready;
        }
        rewind?;
        store.visible = Span { start: end, len: 0 };
        store.reentry = Reentry::Ready;
        store.retire_reply(self.base)?;
        let result = pin!(store.reply(self.call, start, reply)).await;
        store.finish(result)
    }
}

/// A suspension is reached after linking. A callback may throw, trap
/// or fail in the host, but cannot report a rejected link or a core limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallbackError {
    Exception(HostException),
    /// An internal invalid state stops the store. Guest traps permit reentry.
    Trap(Trap),
    Host(willclimb_task::HostError),
}

/// Converted imports for a single checked module. The mutable admission
/// keeps another instantiation from replacing this collection.
pub struct ImportBuilder<'s, 'a, H: Host> {
    admission: Admission<'s, 'a, H>,
    batch: willclimb_task::ImportBatch,
}

impl<'s, 'a, H: Host> ImportBuilder<'s, 'a, H> {
    pub fn external(&mut self, grant: ImportGrant<'_>) -> Result<(), Error> {
        let external = self.admission.store.granted(grant).ok_or(Error::Argument)?;
        self.push(ImportSource::External(external))
    }

    /// Bind a new host function in the store already borrowed by this collection.
    pub fn host_function(&mut self, key: u32) -> Result<(), Error> {
        // Admission already holds the issuing store exclusively. No address
        // or provisional alias crosses this boundary.
        self.admission.store.task.check()?;
        bridge_binding(self, Binding::Host(key))
    }

    pub fn immutable(&mut self, value: HostValue) -> Result<(), Error> {
        let value = self.admission.store.resolve_value(value)?;
        self.push(ImportSource::Immutable(value))
    }

    /// Check the issuer now. Intern the reference only when this collection
    /// links, so rejection can retire its provisional wrapper.
    pub fn wrapped(&mut self, reference: HostRef<EqRef>) -> Result<(), Error> {
        let owner = self.admission.store.identity.ok_or(Error::Exhaustion)?;
        let reference = willclimb_task::bound(owner, reference)?;
        self.push(ImportSource::Wrapped(reference))
    }

    fn push(&mut self, source: ImportSource) -> Result<(), Error> {
        let ordinal = self.admission.store.imports.count();
        if ordinal >= self.admission.imports().len() {
            return Err(Error::Unlinkable);
        }
        let store = &mut *self.admission.store;
        store.imports.collect(&mut store.task, &self.batch, source)
    }

    pub const fn finish(self) -> Result<CollectedImports<'s, 'a, H>, Error> {
        if self.admission.store.imports.count() != self.admission.imports().len() {
            return Err(Error::Unlinkable);
        }
        Ok(CollectedImports(self))
    }
}

/// Only a complete collection can link and execute the start function.
pub struct CollectedImports<'s, 'a, H: Host>(ImportBuilder<'s, 'a, H>);

impl<H: Host> CollectedImports<'_, '_, H> {
    pub async fn link(self) -> Result<Step, Error> {
        let ImportBuilder { admission, batch } = self.0;
        admission.store.check()?;
        pin!(admission.link_sources(
            move |store, ordinal, _, _| {
                store.imports.source(&store.task, &batch, ordinal).map(Some)
            },
            HostCalls::Suspend,
        ))
        .await
    }
}

// The vacant state must fit the existing charge for each converted grant.
type ImportRow = willclimb_task::ImportRow<ImportSource>;
const _: [(); size_of::<ImportRow>()] = [(); size_of::<willclimb_task::Published<ImportRow>>()];

#[derive(Clone, Copy)]
enum ImportSource {
    External(handles::Source),
    Immutable(Value),
    Wrapped(EqRef),
}

struct ImportTypes<'a> {
    source: &'a [u8],
    base: usize,
}

/// A single-use preflight for one module in the current store.
pub struct Admission<'s, 'a, H: Host> {
    store: &'s mut Store<'a, H>,
    module: module::CheckedImage<'a>,
}

// Erase only the host callback, keeping grants tied to the store borrow.
type Authorizer<'r> = dyn FnMut(Instance, &str, &str, u32) -> Option<u32> + Send + 'r;
type Resolver<'r, 'a, H> =
    dyn FnMut(&Store<'a, H>, usize, &str, &str) -> Result<Option<ImportSource>, Error> + Send + 'r;

impl<'s, 'a, H: Host> Admission<'s, 'a, H> {
    /// Pair bridge bindings with the exact import order used during linking.
    pub const fn imports(&self) -> &'a [module::Import] {
        self.module.view().imports
    }

    /// Reserve the ordered list only after preflight. Capacity remains
    /// charged and reusable if a conversion fails or the builder is dropped.
    pub async fn collect(self) -> Result<ImportBuilder<'s, 'a, H>, Error> {
        self.store.check()?;
        let count = self.imports().len();
        let store = &mut *self.store;
        store.task.charge(count).await?;
        let batch = store.imports.begin(&mut store.task, count).await?;
        Ok(ImportBuilder {
            admission: self,
            batch,
        })
    }

    /// Instantiate after preflight, yielding imported calls from the start function.
    pub async fn begin_instantiate(
        self,
        resolve: impl for<'r> FnMut(&'r Store<'a, H>, &str, &str) -> ImportResolution<'r> + Send,
    ) -> Result<Step, Error> {
        self.store.check()?;
        pin!(self.link(resolve, HostCalls::Suspend)).await
    }

    async fn link(
        self,
        mut resolve: impl for<'r> FnMut(&'r Store<'a, H>, &str, &str) -> ImportResolution<'r> + Send,
        calls: HostCalls,
    ) -> Result<Step, Error> {
        pin!(self.link_sources(
            move |store, _, namespace, name| {
                let grant = resolve(store, namespace, name).transpose();
                if let Err(Error::Exception(exception)) = grant {
                    willclimb_task::issuer(store.identity, exception)?;
                }
                Ok(grant?
                    .and_then(|grant| store.granted(grant))
                    .map(ImportSource::External))
            },
            calls,
        ))
        .await
    }

    async fn link_sources(
        mut self,
        mut resolve: impl FnMut(&Store<'a, H>, usize, &str, &str) -> Result<Option<ImportSource>, Error>
        + Send,
        calls: HostCalls,
    ) -> Result<Step, Error> {
        pin!(self.store.prepare_entry(0)).await?;
        let binding = pin!(links::BoundInstance::link(&mut self, &mut resolve)).await;
        // Release host captures before allocation, initializers and start.
        drop(resolve);
        let result = match binding {
            Ok(bound) => pin!(bound.initialize(calls)).await,
            Err(error) => Err(error),
        };
        self.store.finish(result)
    }

    async fn restore(
        self,
        input: &mut Input<'_, H, impl SnapshotReader>,
    ) -> Result<usize, SnapshotError> {
        let saved = input.image()?;
        let (registration, linked) = self.registration()?;
        let v = linked.view;
        let owner = registration.owner;
        match saved {
            Image::Binary(bytes) if linked.source() == owner => {
                self.store.task.charge(v.bytes.len()).await?;
                if bytes != v.bytes {
                    return Err(SnapshotError::Identity);
                }
            }
            Image::First(first) if first == linked.source() && first < owner => {
                // Shared images only pay for per-instance state.
                let segments = add(v.data.len(), v.elements.len())?;
                let slots = sub(linked.end()?, linked.funcs.start())?;
                self.store
                    .task
                    .charge(add(add(1, slots)?, segments)?)
                    .await?;
            }
            Image::First(_) | Image::Binary(_) => {
                return Err(SnapshotError::Identity);
            }
        }
        let pending =
            links::Provisional::install(self.store, &self.module, registration, &linked).await?;
        // Restore builds a fresh store. A later error discards it wholesale.
        Ok(pin!(pending.publish()).await?)
    }

    async fn register(&mut self) -> Result<links::Provisional<'_, 'a, H>, Error> {
        self.store.discard_import_types()?;
        let (registration, linked) = self.registration()?;
        self.store.task.charge(linked.view.bytes.len()).await?;
        links::Provisional::install(self.store, &self.module, registration, &linked).await
    }

    fn registration(&self) -> Result<(Registration, Linked<'a>), Error> {
        self.store
            .provisional_link(&self.module.view(), self.module.catalog_id())
    }
}

struct Registration {
    owner: usize,
    source: Lookup,
}

enum Identities<'r> {
    Stage(&'r Registration),
    Publish(&'r Accepted),
}

// An existing row never has an edge to attach. Only the first insertion
// (the root of an empty tree) has no parent.
enum Lookup {
    Existing(usize),
    Vacant(Option<Edge>),
}

struct ImportName<'a> {
    slot: usize,
    names: (&'a str, &'a str),
    children: Children,
}

/// Restore owns one temporary cache. Its rows never enter a live list.
struct ImportNames<'m, 'a, H: Host> {
    remaining: &'m [&'a Module<H>],
    final_use: Option<&'a Module<H>>,
    rows: H::Buffer<ImportName<'a>>,
    capacity: usize,
}

impl<'m, 'a, H: Host> ImportNames<'m, 'a, H> {
    fn new(host: &H, modules: &'m [&'a Module<H>]) -> Self {
        Self {
            remaining: modules,
            final_use: None,
            rows: host.buffer(),
            capacity: 0,
        }
    }

    fn next_instance(&mut self) -> Option<&'a Module<H>> {
        let (module, rest) = self.remaining.split_first()?;
        self.remaining = rest;
        Some(module)
    }

    // The remaining suffix only shrinks. Use admission's image identity to
    // share a final-use proof across all its host imports. Spend at most
    // one extra image pass: a failed proof ends this restore.
    async fn is_final_use(
        &mut self,
        task: &mut Task<'_, H>,
        current: &'a Module<H>,
        image: &[u8],
    ) -> Result<bool, Error> {
        if self
            .final_use
            .is_some_and(|last| core::ptr::eq(last, current))
        {
            return Ok(true);
        }
        if self.remaining.len() > image.len() {
            return Ok(false);
        }
        task.charge(self.remaining.len()).await?;
        for module in self.remaining {
            // A changed host view cannot hide the same borrowed module.
            // Distinct modules may still share admission's image identity.
            if core::ptr::eq(*module, current) {
                return Ok(false);
            }
            let later = match module.metadata_for(task.host()) {
                Ok(later) => later,
                Err(module::ReadError::Cancelled) => return Err(Error::Cancelled),
                Err(module::ReadError::Extent) => return Ok(false),
            };
            if core::ptr::eq(later.view().bytes, image) {
                return Ok(false);
            }
        }
        self.final_use = Some(current);
        Ok(true)
    }

    // The first instance's address slot identifies the import across all
    // aliases of the image, even if that instance used a non-host binding.
    // Only UTF-8 validation is shared, never the host's authorization.
    async fn get(
        &mut self,
        task: &mut Task<'_, H>,
        current: &'a Module<H>,
        site: imports::Site<'_, 'a>,
    ) -> Result<(&'a str, &'a str), Error> {
        let slot = site.slot()?;
        task.check()?;
        let rows = self.rows.as_ref();
        task.check()?;
        let count = rows.len();
        let lookup = Edge::find(
            rows,
            slot,
            |_, row| Ok(row.slot == slot),
            |row| row.children,
        )?;
        match lookup {
            Lookup::Existing(at) => Ok(rows.get(at).ok_or(Error::InvalidState)?.names),
            Lookup::Vacant(edge) => {
                let bytes = site.bytes()?;
                task.charge(bytes).await?;
                let names = site.names()?;
                // Each import has a distinct address slot within an instance.
                // Only a later instance could reuse this validation.
                if self.remaining.is_empty() {
                    return Ok(names);
                }
                if count == self.capacity {
                    let next = mul(self.capacity, 2)?.max(1);
                    let peak = mul(add(self.capacity, next)?, size_of::<ImportName<'a>>())?;
                    let bound = task.bound_restore_scratch(peak);
                    // If the cache cannot grow, rescanning at most one
                    // row's worth of UTF-8 per binding stays linear. Charge
                    // each miss, even when the source is a shared image.
                    if bound == Err(Error::Limit(Resource::MemoryBytes))
                        && (bytes <= size_of::<ImportName<'a>>()
                            || self.is_final_use(task, current, site.image()).await?)
                    {
                        return Ok(names);
                    }
                    bound?;
                    task.charge(self.capacity).await?;
                    let reserved = self.rows.reserve(next);
                    task.check()?;
                    reserved?;
                    self.capacity = next;
                }
                willclimb_storage::try_append_at(
                    &mut self.rows,
                    self.capacity,
                    count,
                    ImportName {
                        slot,
                        names,
                        children: Children::default(),
                    },
                    || task.check(),
                )?;
                if let Some(edge) = edge {
                    let end = add(count, 1)?;
                    let lend = willclimb_storage::prepare_write(&mut self.rows, end..=end)
                        .ok_or(Error::InvalidState)?;
                    task.check()?;
                    let rows = lend().ok_or(Error::InvalidState)?;
                    task.check()?;
                    edge.attach(rows, |_, row| Ok(&mut row.children))?;
                }
                Ok(names)
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Linked<'a> {
    view: View<'a>,
    image: retirement::Origin,
    children: Children,
    types: usize,
    funcs: links::AddressBase,
    globals: usize,
    same_integers: Option<instances::SameIntegers>,
    approval: Option<instances::Approval>,
    owner: usize,
    data: usize,
    elements: usize,
}
impl<'a> Linked<'a> {
    fn new(
        view: &View<'a>,
        owner: usize,
        image: retirement::Origin,
        funcs: links::AddressBase,
        types: usize,
        data: usize,
        elements: usize,
    ) -> Result<Self, Error> {
        let globals = add(funcs.start(), view.funcs.len())?;
        Ok(Self {
            view: *view,
            image,
            children: Children::default(),
            types,
            funcs,
            globals,
            same_integers: None,
            approval: None,
            owner,
            data,
            elements,
        })
    }
    const fn source(&self) -> usize {
        self.image.source(self.owner)
    }

    /// A module row borrows both slices from one immutable admission.
    fn check_pending(&self, expected: &View<'a>) -> Result<(), Error> {
        if self.approval.is_some()
            || !core::ptr::eq(self.view.bytes, expected.bytes)
            || !core::ptr::eq(self.view.imports, expected.imports)
        {
            return Err(Error::InvalidState);
        }
        Ok(())
    }

    const fn published(&self, index: usize) -> Result<&Self, Error> {
        if self.approval.is_none() {
            return Err(Error::InvalidState);
        }
        self.owned(index)
    }

    const fn owned(&self, index: usize) -> Result<&Self, Error> {
        if self.owner != index {
            return Err(Error::InvalidState);
        }
        Ok(self)
    }
    // Derive these offsets to retain the original instance charge.
    fn memory_base(&self) -> Result<usize, Error> {
        add(self.globals, self.view.globals.len())
    }
    fn table_base(&self) -> Result<usize, Error> {
        add(self.memory_base()?, self.view.memories.len())
    }
    fn tag_base(&self) -> Result<usize, Error> {
        add(self.table_base()?, self.view.tables.len())
    }
    fn end(&self) -> Result<usize, Error> {
        add(self.tag_base()?, self.view.tags.len())
    }
    fn slot(&self, item: Item) -> Result<links::Slot, Error> {
        let (base, idx, len) = match item {
            Item::Func(i) => (self.funcs.start(), i, self.view.funcs.len()),
            Item::Global(i) => (self.globals, i, self.view.globals.len()),
            Item::Memory(i) => (self.memory_base()?, i, self.view.memories.len()),
            Item::Table(i) => (self.table_base()?, i, self.view.tables.len()),
            Item::Tag(i) => (self.tag_base()?, i, self.view.tags.len()),
        };
        let index = ix(idx)?;
        if index >= len {
            return Err(Error::InvalidState);
        }
        self.funcs.slot(add(base, index)?)
    }
}
#[derive(Clone, Copy)]
enum Pending {
    Call(FuncAddr),
    Notify(u32),
}

/// Preserve the entry signature even across nested callbacks and tail calls.
#[derive(Clone, Copy)]
enum Completion {
    Return(usize),
    Instance(usize),
}

#[derive(Clone, Copy, Eq, PartialEq)]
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

#[derive(Clone, Copy)]
struct Exception {
    tag: TagId,
    payload: Span,
}

impl willclimb_task::RecordHeader for Exception {
    type Cell = Value;
    type Metadata = TagId;

    fn from_parts(tag: TagId, payload: Span) -> Self {
        Self { tag, payload }
    }
}

/// Cursors shared across consecutive admissions of object captures.
#[derive(Default)]
struct CaptureOrder {
    global: usize,
    wrappers: wrappers::Order,
}

/// Required prefixes for immutable captures. The object index at the
/// current frontier bounds every direct and wrapped object operand.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Captures {
    exceptions: usize,
    wrappers: usize,
}

impl Captures {
    fn require(&mut self, objects: usize, value: Value) -> Result<(), SnapshotError> {
        let Value::Ref(reference) = value else {
            return Ok(());
        };
        match reference {
            Reference::Eq(EqRef::Struct(id) | EqRef::Array(id)) => {
                if id >= objects {
                    return Err(SnapshotError::Identity);
                }
            }
            Reference::InternalExtern(id) => self.wrappers = self.wrappers.max(add(id.0, 1)?),
            Reference::Exn(id) => self.exceptions = self.exceptions.max(add(id.0, 1)?),
            Reference::Null
            | Reference::Func(_)
            | Reference::Host(_)
            | Reference::Extern(_)
            | Reference::Eq(EqRef::I31(_)) => {}
        }
        Ok(())
    }
}

/// A new or resolved store entry. Unwinding never accepts a raw host index.
#[derive(Clone, Copy)]
struct Thrown {
    id: ExceptionId,
    exception: Exception,
}

/// Guest-visible reasons to reject a module during a store-funded parse.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModuleRejection {
    Invalid,
    Malformed,
    Disallowed,
}

struct ParseCredit<'s, 'h, H> {
    limit: Resource,
    task: &'s mut Task<'h, H>,
    failure: Option<Error>,
}

impl<H: Host> module::Funding for ParseCredit<'_, '_, H> {
    fn work_exhausted(&mut self) {
        self.limit = Resource::VerifyWork;
    }

    async fn fund(&mut self, work: usize, peak: usize) -> Result<(), ParseError> {
        self.task.charge_scratch(work, peak).await.map_err(|error| {
            // Stop the parser, but preserve the original host error.
            self.failure = Some(error);
            ParseError::Cancelled
        })
    }
}

const fn literal(ins: Instruction) -> Option<Value> {
    Some(match (ins.op, ins.arg) {
        (op::I32_CONST, Immediate::I32(v)) => Value::I32(v),
        (op::I64_CONST, Immediate::I64(v)) => Value::I64(v),
        (op::F32_CONST, Immediate::F32(v)) => Value::F32(v),
        (op::F64_CONST, Immediate::F64(v)) => Value::F64(v),
        (op::V128_CONST, Immediate::V128(v)) => Value::V128(v),
        (op::REF_NULL, _) => Value::Ref(Reference::Null),
        _ => return None,
    })
}

async fn save_exception<H>(
    task: &mut Task<'_, H>,
    exceptions: &mut Records<H, Exception>,
    tag: TagId,
    args: Arguments<'_>,
) -> Result<Thrown, Error>
where
    H: Host,
{
    exceptions.room_for_cells(task, args.len()).await?;
    exceptions.room_for_row(task).await?;
    let (id, exception) = task.record(exceptions, args.len(), |_, i| args.get(i), tag)?;
    Ok(Thrown {
        id: ExceptionId(id),
        exception,
    })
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
fn compatible<K>(actual: Bounds<K>, required: Bounds<K>, count: usize) -> Result<bool, Error>
where
    K: LimitKind,
{
    Ok(actual.same_kind(required)
        && count >= extent(required.minimum())?
        && required
            .maximum()
            .is_none_or(|max| actual.maximum().is_some_and(|n| n <= max)))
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
fn function(v: Value) -> Result<FuncAddr, Error> {
    let r = v.reference()?;
    if r == Reference::Null {
        return Err(Trap::Null.into());
    }
    if let Reference::Func(addr) = r {
        Ok(addr)
    } else {
        Err(Error::InvalidState)
    }
}

async fn grow<H, K>(
    task: BlockAccess<'_, '_, H>,
    list: &mut Block<H, K::Cell, K::Address>,
    bounds: Bounds<K>,
    delta: usize,
    value: K::Cell,
    epoch: K::Epoch<'_>,
) -> Result<Growth, Error>
where
    H: Host,
    K: StoreKind,
{
    let unit = K::UNIT;
    let old = list.count().checked_div(unit).ok_or(Error::InvalidState)?;
    let Some(next) = old.checked_add(delta) else {
        task.payer().check()?;
        return Ok(Growth::Refused);
    };
    let limit = K::host_limit(task.payer().host());
    task.payer().check()?;
    if next > limit || !bounds.contains(next) {
        return Ok(Growth::Refused);
    }
    let Some(len) = next.checked_mul(unit) else {
        return Ok(Growth::Refused);
    };
    if core::alloc::Layout::array::<K::Cell>(len).is_err() {
        return Ok(Growth::Refused);
    }
    match list
        .grow_publishing(task, len, value, K::advance(epoch))
        .await?
    {
        Expansion::Complete => Ok(Growth::Previous(old)),
        Expansion::Refused => Ok(Growth::Refused),
    }
}

/// Check both ranges before any write, including zero-length transfers.
async fn transfer<H, B, T>(
    task: BlockAccess<'_, '_, H>,
    blocks: &mut [B],
    write: impl for<'b> Fn(&'b mut B, &BlockAccess<'b, '_, H>) -> Result<Writes<'b, T>, Error> + Send,
    read: impl for<'b> Fn(&'b B, &BlockAccess<'b, '_, H>) -> Result<&'b [T], Error> + Send,
    (dst, offset): (usize, usize),
    (src, start): (usize, usize),
    len: usize,
) -> Result<(), Error>
where
    H: Host,
    B: Send,
    T: willclimb_memory::Element + Send,
{
    let bounds = T::BOUNDS;
    if dst == src {
        let mut bytes = write(blocks.get_mut(src).ok_or(Error::InvalidState)?, &task)?;
        let from = range(start, len, bytes.read().len(), bounds)?;
        range(offset, len, bytes.read().len(), bounds)?;
        task.charge(len).await?;
        bytes.copy_within(from, offset)?;
        Ok(())
    } else {
        let [dest, source] = blocks
            .get_disjoint_mut([dst, src])
            .map_err(|_| Error::InvalidState)?;
        let source = read(source, &task)?;
        let mut dest = write(dest, &task)?;
        let to = range(offset, len, dest.read().len(), bounds)?;
        let from = range(start, len, source.len(), bounds)?;
        task.charge(len).await?;
        copy_slice(dest.get_mut(to), source.get(from))
    }
}

// Shape alone never grants a host override.
const fn host_global<'a>(view: &View<'a>) -> Option<&'a Global> {
    let View {
        globals: [ty],
        types: [],
        imports: [],
        funcs: [],
        tables: [],
        memories: [],
        tags: [],
        elements: [],
        data: [],
        ..
    } = view
    else {
        return None;
    };
    Some(ty)
}

pub fn bridge_signature<'a, H>(
    store: &Store<'a, H>,
    export: SignatureAddr,
) -> Result<BridgeSignature<'a>, Error>
where
    H: Host,
{
    store.check()?;
    let (view, ty) = match export {
        SignatureAddr::Func(i) => {
            let f = store.function(i)?;
            let view = store.view(f.owner)?;
            let ty = get(view.funcs, f.index)?.ty();
            (view, ty)
        }
        SignatureAddr::Tag(i) => {
            let tag = store.tag(i)?;
            (store.view(tag.owner)?, tag.ty)
        }
    };
    let (params, results) = view.signature(ty)?;
    Ok(BridgeSignature {
        types: view.types,
        params,
        results,
    })
}

pub fn bridge_function_index<H>(store: &Store<'_, H>, address: FuncAddr) -> Result<u32, Error>
where
    H: Host,
{
    store.check()?;
    Ok(store.function(address)?.index)
}

/// JS function references encode addresses in the adapter's own store.
/// Keep this raw call path out of the public host API.
pub async fn bridge_call<H>(
    store: &mut Store<'_, H>,
    function: FuncAddr,
    args: &[Value],
) -> Result<Step, Error>
where
    H: Host,
{
    pin!(store.enter(function, Source::Local(RawValues::plain(args)))).await
}

/// Lift a private array brand into the paired store's reference domain.
pub fn bridge_array<H>(store: &Store<'_, H>, object: usize) -> Result<HostRef<EqRef>, Error>
where
    H: Host,
{
    let owner = store.identity.ok_or(Error::Exhaustion)?;
    Ok(willclimb_task::equality(owner, EqRef::Array(object)))
}

/// Only the paired JS adapter can pass its own compact records. It owns the
/// store, decodes those indices in place and never exports them as handles.
pub fn bridge_value<H>(store: &Store<'_, H>, value: Value) -> Result<HostValue, Error>
where
    H: Host,
{
    store.expose(value)
}

pub fn bridge_exception_at<H>(store: &Store<'_, H>, id: ExceptionId) -> Result<HostException, Error>
where
    H: Host,
{
    store.exception_at(id)
}

/// Tag queries also precede individual JS field reads. Do not walk the
/// payload just to answer whether the live exception has this tag.
pub fn bridge_exception_tag<H>(
    store: &Store<'_, H>,
    exception: HostException,
) -> Result<TagId, Error>
where
    H: Host,
{
    store.check()?;
    willclimb_task::issuer(store.identity, exception)?;
    Ok(store
        .exceptions
        .rows()
        .get(&store.task, exception.id().0)?
        .tag)
}

pub async fn bridge_exception<H>(
    store: &mut Store<'_, H>,
    entry: TagEntry,
    args: &[Value],
) -> Result<HostException, Error>
where
    H: Host,
{
    store
        .make_exception(entry, Source::Local(RawValues::plain(args)))
        .await
}

pub async fn bridge_resume<H>(
    reply: Reply<'_, '_, H>,
    result: Result<&[Value], CallbackError>,
) -> Result<Step, Error>
where
    H: Host,
{
    pin!(reply.submit(result.map(|args| Source::Local(RawValues::plain(args))))).await
}

/// Link against the exact image lent to the store during preflight.
pub const fn bridge_imports<'a, H>(admission: &Admission<'_, 'a, H>) -> View<'a>
where
    H: Host,
{
    admission.module.view()
}

/// The adapter decodes store-local addresses under the active bridge grant.
/// Public clients need a grant to introduce a store address.
pub fn bridge_binding<H>(
    builder: &mut ImportBuilder<'_, '_, H>,
    binding: Binding,
) -> Result<(), Error>
where
    H: Host,
{
    builder.push(ImportSource::External(handles::Source::Granted(binding)))
}

pub fn bridge_immutable<H>(
    builder: &mut ImportBuilder<'_, '_, H>,
    value: Value,
) -> Result<(), Error>
where
    H: Host,
{
    builder.push(ImportSource::Immutable(value))
}

pub fn bridge_wrapped<H>(
    builder: &mut ImportBuilder<'_, '_, H>,
    reference: EqRef,
) -> Result<(), Error>
where
    H: Host,
{
    builder.push(ImportSource::Wrapped(reference))
}

pub fn bridge_unwrap<H>(store: &Store<'_, H>, id: WrappedId) -> Result<EqRef, Error>
where
    H: Host,
{
    store.check()?;
    store.unwrap_extern(id)
}

pub async fn bridge_wrap<H>(store: &mut Store<'_, H>, raw: EqRef) -> Result<WrappedId, Error>
where
    H: Host,
{
    let value = willclimb_task::equality(store.identity.ok_or(Error::Exhaustion)?, raw);
    Ok(store.wrap_extern(value).await?.raw())
}

async fn cell_input<'s, 'a, H>(
    store: &'s mut Store<'a, H>,
    input: BridgeValue,
) -> Result<(CellInput<'s, 'a, H>, HostValue), Error>
where
    H: Host,
{
    let retained = store.wrapped.count();
    let (value, added) = match input {
        BridgeValue::Value(value) => (value, None),
        BridgeValue::Wrap(reference) => {
            store.check()?;
            store.admit_wrapper(reference).await?;
            let (id, issue) = match store.reserve_wrapper(reference).await? {
                Some(id) => (id, None),
                None => {
                    let issue = store.wrapped.issue_wrapper(&mut store.task, reference)?;
                    (issue.id(), Some(issue))
                }
            };
            (Value::Ref(Reference::InternalExtern(id)), issue)
        }
    };
    let input = CellInput {
        store,
        retained,
        added,
    };
    let value = bridge_value(input.store, value)?;
    Ok((input, value))
}

/// The ordinal a successful host global constructor will publish.
/// It does not grant access to a cell.
pub const fn bridge_global_count<H>(store: &Store<'_, H>) -> usize
where
    H: Host,
{
    store.globals.count()
}

/// Active segments can expose imported references and callbacks before a
/// start trap. Publish both peer registries for every committed link.
pub async fn bridge_link<H>(
    imports: CollectedImports<'_, '_, H>,
    publish: impl Future<Output = Result<(), Error>>,
) -> Result<Step, Error>
where
    H: Host,
{
    let ImportBuilder {
        admission: Admission { store, module },
        batch,
    } = imports.0;
    let imports = CollectedImports(ImportBuilder {
        admission: Admission { store, module },
        batch,
    });
    let step = pin!(imports.link()).await;
    if matches!(
        step,
        Ok(_) | Err(Error::Trap(_) | Error::Exception(_) | Error::Exhaustion)
    ) {
        pin!(bridge_publish(store, publish)).await?;
    }
    step
}

/// Once a native cell holds a fresh external key, only a completed
/// registry publication can make the store runnable or capturable again.
pub fn bridge_publish<H>(
    store: &mut Store<'_, H>,
    publish: impl Future<Output = Result<(), Error>>,
) -> impl Future<Output = Result<(), Error>>
where
    H: Host,
{
    let admitted = match store.reentry {
        Reentry::Ready => {
            store.reentry = Reentry::Stopped;
            Some(store)
        }
        Reentry::Abandon | Reentry::Stopped => None,
    };
    async move {
        let store = admitted.ok_or(Error::InvalidState)?;
        publish.await?;
        store.reentry = Reentry::Ready;
        store.check()
    }
}

pub async fn bridge_global_set<H>(
    store: &mut Store<'_, H>,
    global: GlobalEntry,
    input: BridgeValue,
) -> Result<(), Error>
where
    H: Host,
{
    store.select(global)?;
    let (mut input, value) = cell_input(store, input).await?;
    let result = input.store.global_set(global, value).await;
    if result.is_ok() {
        input.added = None;
    }
    input.finish(result)
}

pub async fn bridge_table_write<H>(
    store: &mut Store<'_, H>,
    table: TableEntry,
    write: TableWrite,
    input: BridgeValue,
) -> Result<Option<Growth>, Error>
where
    H: Host,
{
    let table = store.select(table)?;
    let (mut input, value) = cell_input(store, input).await?;
    let update = input
        .store
        .table_value(table, input.store.resolve_value(value)?)
        .await;
    let result = match (update, write) {
        (Err(error), _) => Err(error),
        (Ok(_), TableWrite::OutOfRange) => Err(Trap::TableBounds.into()),
        (Ok(update), TableWrite::Set(slot)) => update.set(slot).map(|()| {
            input.added = None;
            None
        }),
        (Ok(update), TableWrite::Grow(delta)) => {
            let publish = if delta != 0 && input.added.is_some() {
                Some(willclimb_task::Advance::new(&mut input.retained)?)
            } else {
                None
            };
            pin!(update.grow(delta, publish)).await.map(Some)
        }
    };
    input.finish(result)
}

/// Keep the issuing suspension with the native continuation in the JS VM.
pub const fn bridge_identity(suspension: &Suspension) -> climb_identity::Identity {
    suspension.id
}

/// Check the identity before decoding, unwinding or answering a guest reply.
/// An unrelated suspension can reuse the same depth, import and operands.
pub fn bridge_suspension<H>(
    store: &Store<'_, H>,
    id: climb_identity::Identity,
    base: usize,
) -> Result<Suspension, Error>
where
    H: Host,
{
    let selected = Suspension { id, base };
    match store.selected_suspension(&selected) {
        Ok(_) => Ok(selected),
        Err(Error::Argument) => Err(Error::InvalidState),
        Err(error) => Err(error),
    }
}

/// Only accepted registrations can escape through active segments. Do
/// not count provisional rows or infer a commit from a host storage view.
pub const fn bridge_instance_count<H>(store: &Store<'_, H>) -> usize
where
    H: Host,
{
    store.published
}
