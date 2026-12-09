//! Declarative environment records (ECMA-262 §9.1). Names are interned
//! string handles. Closures retain the environment, sharing its bindings.
#![no_std]

use core::future::Future;
use core::num::{NonZeroU8, NonZeroU32};
use core::pin::pin;

use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer};
use jillclimb_value::{ExportId, ObjectId, ParameterId, PrivateId, RealmId, StringId, Value};

/// Buffers must be exclusive and both views must expose the same storage.
pub trait EnvironmentHost: Host {
    type EnvironmentBuffer: AsRef<[EnvironmentSlot]> + AsMut<[EnvironmentSlot]> + Send + Sync;

    fn environment_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::EnvironmentBuffer, Self::Error>> + Send;
}

/// Index zero is the primary declarative global environment. Each
/// additional realm has a disjoint scope chain with its own global root.
pub struct Environments<H: EnvironmentHost> {
    global: Scope,
    slots: Storage<H::EnvironmentBuffer>,
    len: usize,
    parameters: u32,
    private_call: Option<PrivateCall>,
    retained: usize,
}

impl<H: EnvironmentHost> Environments<H> {
    pub const fn new() -> Self {
        Self {
            global: Scope {
                realm: RealmId::PRIMARY,
                outer: None,
                head: None,
                kind: ScopeKind::Lexical,
            },
            slots: Storage::empty(),
            len: 0,
            parameters: 0,
            private_call: None,
            retained: 0,
        }
    }

    /// Reserve additional records before entering a scope or creating
    /// bindings. A failed or cancelled growth preserves the existing records.
    pub async fn reserve(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
    ) -> Result<(), Fault<H::Error>> {
        pin!(self.reserve_with(host, budget, additional, async |_| Ok(()))).await
    }

    /// Keep a replacement provisional across a related storage request.
    /// The callback must commit all its charges together on success and
    /// release pending storage on failure or drop.
    pub async fn reserve_with<F>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
        prepare: F,
    ) -> Result<(), Fault<H::Error>>
    where
        F: AsyncFnOnce(&mut Budget) -> Result<(), Fault<H::Error>>,
    {
        budget.check(host)?;
        let count = self.len.checked_add(additional).ok_or(Fault::Overflow)?;
        let capacity = self.slots.capacity();
        if count <= capacity {
            return pin!(prepare(budget)).await;
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let count = budget.growth::<EnvironmentSlot, _>(capacity, count, bound)?;
        let (buffer, mut memory) =
            pin!(budget.storage(host, count, || host.environment_buffer(count))).await?;
        let mut slots = Storage::accepted(buffer, count);
        let source = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        jillclimb_heap_storage::copy(host, &mut memory, source, slots.write()?)?;
        let old_bytes = capacity
            .checked_mul(size_of::<EnvironmentSlot>())
            .ok_or(Fault::Overflow)?;
        memory.check(host)?;
        pin!(prepare(&mut memory)).await?;
        memory.release(Resource::MemoryBytes, old_bytes)?;
        self.slots = slots;
        memory.keep();
        Ok(())
    }

    /// Check the executing host's grant before allocating a child realm
    /// and again when the newly staged state is ready to publish.
    pub fn authorize_secondary(host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        if !host.allow_secondary_realms() {
            return Err(Fault::MissingCapability(Capability::SecondaryRealms));
        }
        budget.check(host)
    }

    /// Link a fresh global scope with an unpublished table of intrinsics.
    /// The caller commits its heap batch only after this succeeds.
    pub fn create_global(
        &mut self,
        host: &H,
        budget: &mut Budget,
        realm: RealmId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        if realm == RealmId::PRIMARY {
            return Err(Fault::InvalidState);
        }
        self.append_scope(host, budget, realm, None, ScopeKind::Lexical)
    }

    pub fn realm(&self, id: EnvironmentId) -> Result<RealmId, Fault<H::Error>> {
        Ok(self.scope(id)?.realm)
    }

    pub fn is_global(&self, id: EnvironmentId) -> Result<bool, Fault<H::Error>> {
        Ok(self.scope(id)?.outer.is_none())
    }

    pub fn nest_checked(
        &mut self,
        host: &H,
        budget: &mut Budget,
        outer: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        self.push_scope(host, budget, outer, ScopeKind::Lexical)
    }

    /// The parameter environment is separate from the catch body's lexicals.
    pub fn nest_catch(
        &mut self,
        host: &H,
        budget: &mut Budget,
        outer: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        self.push_scope(host, budget, outer, ScopeKind::Catch)
    }

    /// Roll back an unexposed scope after failed declaration instantiation.
    /// Only its creator can know that no guest closure captures it.
    pub fn discard_empty_lexical(
        &mut self,
        host: &H,
        budget: &mut Budget,
        scope: EnvironmentId,
    ) -> Result<(), Fault<H::Error>> {
        let last = self.len.checked_sub(1).ok_or(Fault::InvalidState)?;
        if usize::try_from(scope.index()).ok() != Some(self.len) {
            return Err(Fault::InvalidState);
        }
        let Scope {
            kind: ScopeKind::Lexical,
            outer: Some(_),
            head: None,
            ..
        } = self.scope(scope)?
        else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        self.len = last;
        Ok(())
    }

    /// Invalidate the fresh-call proof before any instruction that may expose
    /// a scope or retain a continuation. A snapshot never supplies this proof.
    pub const fn expose_call(&mut self) {
        self.private_call = None;
    }

    /// Protect the published prefix before any scope can escape its
    /// activation. Restored records never carry a proof of privacy.
    pub const fn retain_scopes(&mut self) {
        self.expose_call();
        self.retained = self.len;
    }

    /// After popping a synchronous frame, reuse its unexposed suffix.
    /// Nested calls can introduce declarations on older scopes, so verify
    /// ownership and reject shared cells before moving the cursor.
    pub fn leave_call(
        &mut self,
        host: &H,
        budget: &mut Budget,
        base: EnvironmentId,
    ) -> Result<(), Fault<H::Error>> {
        let first = self.position(base.index())?;
        if first < self.retained {
            return Ok(());
        }
        let suffix = self
            .slots
            .read()?
            .get(first..self.len)
            .ok_or(Fault::Capacity)?;
        for slot in suffix {
            budget.charge(host, Resource::Fuel, 1)?;
            let private = match &slot.0 {
                Record::Scope(scope) => {
                    scope.outer.is_some()
                        && matches!(
                            scope.kind,
                            ScopeKind::Lexical | ScopeKind::Function(_) | ScopeKind::Catch
                        )
                }
                Record::Binding(binding) => {
                    binding.owner.index() >= base.index()
                        && binding.shared.is_none()
                        && matches!(binding.kind, BindingKind::Mutable | BindingKind::Immutable)
                }
                Record::Vacant | Record::Private { .. } => false,
            };
            if !private {
                return Ok(());
            }
        }
        budget.check(host)?;
        self.expose_call();
        self.len = first;
        Ok(())
    }

    /// The VM has installed a new, strict synchronous guest activation.
    /// Only a direct tail call can retire its predecessor's private records.
    pub fn enter_private_call(
        &mut self,
        host: &H,
        budget: &mut Budget,
        mut base: EnvironmentId,
        previous: Option<EnvironmentId>,
        heap_slots: u32,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        budget.check(host)?;
        if usize::try_from(base.index()).ok() != Some(self.len) || base == EnvironmentId::GLOBAL {
            return Err(Fault::InvalidState);
        }
        if let Some(prior) = self.private_call
            && Some(prior.base) == previous
            && prior.heap_slots == heap_slots
        {
            base = self.retire_call(host, budget, prior.base, base)?;
        }
        self.private_call = Some(PrivateCall { base, heap_slots });
        Ok(base)
    }

    fn retire_call(
        &mut self,
        host: &H,
        budget: &mut Budget,
        old: EnvironmentId,
        new: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        let first = self.position(old.index())?;
        let length = first.checked_add(1).ok_or(Fault::Overflow)?;
        let suffix = self
            .slots
            .write()?
            .get_mut(first..self.len)
            .ok_or(Fault::Capacity)?;
        let (incoming, previous) = suffix.split_last_mut().ok_or(Fault::InvalidState)?;
        let (retiring, bindings) = previous.split_first_mut().ok_or(Fault::InvalidState)?;
        let (Record::Scope(caller), Record::Scope(callee)) = (&retiring.0, &incoming.0) else {
            return Err(Fault::InvalidState);
        };
        budget.charge(host, Resource::Fuel, 1)?;
        let parent = callee.outer.ok_or(Fault::InvalidState)?;
        if !caller.plain_call()
            || !callee.plain_call()
            || callee.head.is_some()
            || parent.index() >= old.index()
        {
            return Ok(new);
        }
        for slot in bindings {
            budget.charge(host, Resource::Fuel, 1)?;
            // A scope, a private name, a shared or imported cell, or a
            // declaration on an older scope keeps the entire suffix alive.
            if !matches!(&slot.0, Record::Binding(binding) if binding.owner == old
                && binding.kind == BindingKind::Mutable && binding.shared.is_none())
            {
                return Ok(new);
            }
        }
        budget.check(host)?;
        *retiring = *incoming;
        self.len = length;
        Ok(old)
    }

    pub fn nest_callee(
        &mut self,
        host: &H,
        budget: &mut Budget,
        outer: EnvironmentId,
        callee: ObjectId,
        this: Value,
        new_target: Option<ObjectId>,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        let binding = FunctionBinding {
            callee: Some(callee),
            this: Some(this),
            new_target,
        };
        self.push_scope(host, budget, outer, ScopeKind::Function(binding))
    }

    /// A derived constructor starts with an uninitialized receiver.
    /// Its captured arrows still resolve the callee and new.target.
    pub fn nest_derived(
        &mut self,
        host: &H,
        budget: &mut Budget,
        outer: EnvironmentId,
        callee: ObjectId,
        new_target: ObjectId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        let binding = FunctionBinding {
            callee: Some(callee),
            this: None,
            new_target: Some(new_target),
        };
        self.push_scope(host, budget, outer, ScopeKind::Function(binding))
    }

    pub fn nest_module(
        &mut self,
        host: &H,
        budget: &mut Budget,
        program: u32,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        self.push_scope(
            host,
            budget,
            EnvironmentId::GLOBAL,
            ScopeKind::Module(ModuleBinding {
                program,
                evaluation: None,
            }),
        )
    }

    /// Bind a fresh top-level promise once. The scope owns the guest
    /// identity even after evaluation resolves or rejects.
    pub fn start_module(
        &mut self,
        host: &H,
        budget: &mut Budget,
        scope: EnvironmentId,
        program: u32,
        promise: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        let Record::Scope(Scope {
            kind: ScopeKind::Module(binding),
            ..
        }) = self.record_mut(scope.index())?
        else {
            return Err(Fault::InvalidState);
        };
        if binding.program != program || binding.evaluation.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        binding.evaluation = Some(promise);
        Ok(())
    }

    /// Cached imports and restored jobs consult the same module identity.
    /// A missing owner is distinct from a synchronous evaluation.
    pub fn module_evaluation<E>(
        &self,
        program: u32,
        mut work: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<ObjectId>, E>
    where
        E: From<Fault<H::Error>>,
    {
        let slots = self.slots.read()?;
        for slot in slots.get(..self.len).ok_or(Fault::Capacity)? {
            work()?;
            if let Some(binding) = slot.module()
                && binding.program == program
            {
                return Ok(binding.evaluation);
            }
        }
        Err(Fault::InvalidState.into())
    }

    /// Visit module scopes in one metered pass after restoring the store.
    /// Include settled evaluations even when no job refers to them anymore.
    pub fn check_modules<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        mut check: impl FnMut(
            &mut Decoder<'_, H, R>,
            ModuleBinding,
        ) -> Result<(), SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if input.expected(Resource::Modules) == 0 {
            return Ok(());
        }
        let slots = self.slots.read()?;
        for slot in slots.get(..self.len).ok_or(Fault::Capacity)? {
            input.check()?;
            if let Some(binding) = slot.module() {
                check(input, binding)?;
            }
        }
        Ok(())
    }

    pub fn nest_with(
        &mut self,
        host: &H,
        budget: &mut Budget,
        outer: EnvironmentId,
        object: ObjectId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        self.push_scope(host, budget, outer, ScopeKind::With(object))
    }

    pub fn with_object(&self, id: EnvironmentId) -> Result<Option<ObjectId>, Fault<H::Error>> {
        Ok(match self.scope(id)?.kind {
            ScopeKind::With(object) => Some(object),
            ScopeKind::Lexical
            | ScopeKind::Catch
            | ScopeKind::Class(_)
            | ScopeKind::Function(_)
            | ScopeKind::Module(_) => None,
        })
    }

    fn push_scope(
        &mut self,
        host: &H,
        budget: &mut Budget,
        outer: EnvironmentId,
        kind: ScopeKind,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        budget.check(host)?;
        let realm = self.realm(outer)?;
        self.append_scope(host, budget, realm, Some(outer), kind)
    }

    fn append_scope(
        &mut self,
        host: &H,
        budget: &mut Budget,
        realm: RealmId,
        outer: Option<EnvironmentId>,
        kind: ScopeKind,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        budget.check(host)?;
        let (index, len) = self.stage(Record::Scope(Scope {
            realm,
            outer,
            kind,
            head: None,
        }))?;
        if outer.is_none() {
            // The last host storage view can revoke permission. Both
            // the scope and the intrinsic table are still unpublished.
            Self::authorize_secondary(host, budget)?;
        } else {
            budget.check(host)?;
        }
        self.len = len;
        Ok(EnvironmentId(index.get()))
    }

    /// Check a closure or snapshot index before using it as a scope.
    pub fn environment(&self, index: u32) -> Result<EnvironmentId, Fault<H::Error>> {
        let id = EnvironmentId(index);
        self.scope(id)?;
        Ok(id)
    }

    /// Inspect only this scope when linking a saved activation. Following
    /// parents here would accept a nested block as a function's base.
    pub fn kind(&self, id: EnvironmentId) -> Result<ScopeKind, Fault<H::Error>> {
        Ok(self.scope(id)?.kind)
    }

    /// Arrows and blocks inherit both values. The global this is supplied
    /// by the realm when the entire chain is lexical.
    pub fn this(
        &self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
    ) -> Result<Option<FunctionBinding>, Fault<H::Error>> {
        Ok(self
            .receiver_scope(host, budget, start)?
            .map(|(_, binding)| binding))
    }

    /// Bind a derived constructor exactly once, through any intervening
    /// lexical scopes. The caller checks the callee and new object's kind.
    pub fn bind_receiver(
        &mut self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
        callee: ObjectId,
        object: ObjectId,
    ) -> Result<bool, Fault<H::Error>> {
        let (id, prior) = self
            .receiver_scope(host, budget, start)?
            .ok_or(Fault::InvalidState)?;
        if prior.callee != Some(callee) || prior.new_target.is_none() {
            return Err(Fault::InvalidState);
        }
        if prior.this.is_some() {
            return Ok(false);
        }
        let Record::Scope(Scope {
            kind: ScopeKind::Function(binding),
            ..
        }) = self.record_mut(id.index())?
        else {
            return Err(Fault::InvalidState);
        };
        if *binding != prior {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        binding.this = Some(Value::Object(object));
        Ok(true)
    }

    fn receiver_scope(
        &self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
    ) -> Result<Option<(EnvironmentId, FunctionBinding)>, Fault<H::Error>> {
        let mut next = Some(start);
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let scope = self.scope(id)?;
            if let ScopeKind::Function(binding) = scope.kind {
                return Ok(Some((id, binding)));
            }
            if let ScopeKind::Module(_) = scope.kind {
                let binding = FunctionBinding {
                    callee: None,
                    this: Some(Value::Undefined),
                    new_target: None,
                };
                return Ok(Some((id, binding)));
            }
            next = scope.outer;
        }
        Ok(None)
    }

    /// `CreatePerIterationEnvironment` for an initialized for-let scope.
    /// The caller must also ensure this is inside the active frame.
    pub async fn clone_scope(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        let scope = *self.scope(id)?;
        let outer = scope.outer.ok_or(Fault::InvalidState)?;
        if !matches!(scope.kind, ScopeKind::Lexical) {
            return Err(Fault::InvalidState);
        }
        let mut next = scope.head;
        let count = self.iteration_size(host, budget, next)?;
        pin!(self.reserve(host, budget, count)).await?;
        let saved = self.len;
        let sibling = self.nest_checked(host, budget, outer)?;
        let mut batch = self.declarations_since(sibling, saved)?;
        while let Some(id) = next {
            budget.charge_fuel(host, 1).await?;
            let b = *batch.env.binding(id)?;
            batch.append(b.name, b.kind, b.value)?;
            next = b.previous;
        }
        batch.commit(host, budget)?;
        Ok(sibling)
    }

    fn iteration_size(
        &self,
        host: &H,
        budget: &mut Budget,
        mut next: Option<BindingId>,
    ) -> Result<usize, Fault<H::Error>> {
        let mut count = 1usize;
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let b = self.binding(id)?;
            if b.kind != BindingKind::Mutable || b.value.is_none() {
                return Err(Fault::InvalidState);
            }
            next = b.previous;
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
        }
        Ok(count)
    }

    pub fn outer(&self, id: EnvironmentId) -> Result<Option<EnvironmentId>, Fault<H::Error>> {
        Ok(self.scope(id)?.outer)
    }

    pub fn own(
        &self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
    ) -> Result<Option<BindingId>, Fault<H::Error>> {
        self.find(self.scope(id)?.head, name, false, || {
            budget.charge(host, Resource::Fuel, 1)
        })
    }

    /// A saved local reference can outlive a deletable variable. Its
    /// original name must still occur in the scope's retained records.
    pub fn known_binding(
        &self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        Ok(self
            .find(self.scope(id)?.head, name, true, || {
                budget.charge(host, Resource::Fuel, 1)
            })?
            .is_some())
    }

    fn find<E>(
        &self,
        mut next: Option<BindingId>,
        name: StringId,
        include_deleted: bool,
        mut work: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<BindingId>, E>
    where
        E: From<Fault<H::Error>>,
    {
        work()?;
        while let Some(index) = next {
            work()?;
            let binding = self.binding(index)?;
            if binding.name == name && (include_deleted || !binding.deleted()) {
                return Ok(Some(index));
            }
            next = binding.previous;
            let Some(first) = binding.ordered_from else {
                continue;
            };
            if Some(first) == next {
                continue;
            }
            work()?;
            let initial = self.binding(first)?;
            next = initial.previous;
            if name.index() <= initial.name.index() {
                if initial.name == name && (include_deleted || !initial.deleted()) {
                    return Ok(Some(first));
                }
                continue;
            }
            if name.index() >= binding.name.index() {
                continue;
            }
            let mut low = first.index();
            let mut high = index.index();
            loop {
                let mid = low.midpoint(high);
                if mid == low {
                    break;
                }
                work()?;
                let candidate = BindingId(NonZeroU32::new(mid).ok_or(Fault::InvalidState)?);
                let binding = self.binding(candidate)?;
                match binding.name.index().cmp(&name.index()) {
                    core::cmp::Ordering::Less => low = mid,
                    core::cmp::Ordering::Greater => high = mid,
                    core::cmp::Ordering::Equal => {
                        if include_deleted || !binding.deleted() {
                            return Ok(Some(candidate));
                        }
                        break;
                    }
                }
            }
        }
        Ok(None)
    }

    pub fn resolve(
        &self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
        name: StringId,
    ) -> Result<Option<BindingId>, Fault<H::Error>> {
        let mut next = Some(start);
        while let Some(id) = next {
            if let Some(binding) = self.own(host, budget, id, name)? {
                return Ok(Some(binding));
            }
            next = self.outer(id)?;
        }
        Ok(None)
    }

    /// `ResolvePrivateIdentifier` walks the captured class scopes. Private
    /// records never participate in ordinary name lookup or imports.
    pub fn resolve_private(
        &self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
        name: StringId,
    ) -> Result<Option<PrivateId>, Fault<H::Error>> {
        self.resolve_private_by(host, budget, start, |_, key| Ok(key == name))
    }

    /// Compare captured names to a verified operand without allocating
    /// text for it. The caller meters any work in the comparison.
    pub fn resolve_private_by(
        &self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
        mut matches: impl FnMut(&mut Budget, StringId) -> Result<bool, Fault<H::Error>>,
    ) -> Result<Option<PrivateId>, Fault<H::Error>> {
        let mut next = Some(start);
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let scope = self.scope(id)?;
            if let ScopeKind::Class(head) = scope.kind
                && let Some(key) = self.find_private(Some(head), |name| {
                    budget.charge(host, Resource::Fuel, 1)?;
                    matches(budget, name)
                })?
            {
                return Ok(Some(key));
            }
            next = scope.outer;
        }
        Ok(None)
    }

    /// A class may use enclosing private names, but may define methods
    /// only for private identities declared in its own scope.
    pub fn check_private(
        &self,
        id: PrivateId,
    ) -> Result<(EnvironmentId, StringId), Fault<H::Error>> {
        let Record::Private { owner, name, .. } = self.record(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok((*owner, *name))
    }

    fn find_private<E>(
        &self,
        mut next: Option<PrivateId>,
        mut matches: impl FnMut(StringId) -> Result<bool, E>,
    ) -> Result<Option<PrivateId>, E>
    where
        E: From<Fault<H::Error>>,
    {
        while let Some(id) = next {
            let Record::Private {
                name: key,
                previous,
                ..
            } = self.record(id.index())?
            else {
                return Err(Fault::InvalidState.into());
            };
            if matches(*key)? {
                return Ok(Some(id));
            }
            next = *previous;
        }
        Ok(None)
    }

    /// Declaration instantiation checks name conflicts before reaching this
    /// operation. Only direct bindings can be targets of imports.
    pub fn create(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
        kind: BindingKind,
    ) -> Result<BindingId, Fault<H::Error>> {
        let mut declarations = self.declarations(id)?;
        let binding = declarations
            .create(host, budget, name, kind, None)?
            .ok_or(Fault::InvalidState)?;
        declarations.commit(host, budget)?;
        Ok(binding)
    }

    pub fn declarations(
        &mut self,
        id: EnvironmentId,
    ) -> Result<Declarations<'_, H>, Fault<H::Error>> {
        self.declarations_since(id, self.len)
    }

    fn declarations_since(
        &mut self,
        id: EnvironmentId,
        saved: usize,
    ) -> Result<Declarations<'_, H>, Fault<H::Error>> {
        // A staged scope belongs to this batch even if its first read fails.
        let mut batch = Declarations {
            lexical: Chain {
                scope: id,
                head: None,
            },
            private: None,
            variables: None,
            saved,
            env: self,
        };
        let scope = batch.env.scope(id)?;
        batch.lexical.head = scope.head;
        batch.private = match scope.kind {
            ScopeKind::Class(id) => Some(id),
            ScopeKind::With(_) => return Err(Fault::InvalidState),
            ScopeKind::Lexical
            | ScopeKind::Catch
            | ScopeKind::Function(_)
            | ScopeKind::Module(_) => None,
        };
        Ok(batch)
    }

    /// Eval always has a fresh lexical scope. Its variables can also
    /// target an enclosing scope in the current activation.
    pub fn eval_declarations(
        &mut self,
        host: &H,
        budget: &mut Budget,
        lexical: EnvironmentId,
        variable: EnvironmentId,
    ) -> Result<Declarations<'_, H>, Fault<H::Error>> {
        let scope = self.scope(lexical)?;
        if scope.outer.is_none()
            || !matches!(scope.kind, ScopeKind::Lexical)
            || scope.head.is_some()
            || matches!(self.kind(variable)?, ScopeKind::Catch | ScopeKind::With(_))
        {
            return Err(Fault::InvalidState);
        }
        let mut id = lexical;
        while id != variable {
            budget.charge(host, Resource::Fuel, 1)?;
            let current = self.scope(id)?;
            if current.kind.is_activation() {
                return Err(Fault::InvalidState);
            }
            id = current.outer.ok_or(Fault::InvalidState)?;
        }
        let mut batch = self.declarations(lexical)?;
        if variable != lexical {
            batch.variables = Some(Chain {
                scope: variable,
                head: batch.env.scope(variable)?.head,
            });
        }
        Ok(batch)
    }

    /// The declarative part of a global destination is lexical. A local
    /// destination contains variables and is excluded from this search.
    pub fn eval_conflict(
        &self,
        host: &H,
        budget: &mut Budget,
        mut from: EnvironmentId,
        variable: EnvironmentId,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        while from != variable {
            let current = self.scope(from)?;
            if current.kind.is_activation() {
                return Err(Fault::InvalidState);
            }
            // §19.2.1.4 and B.3.4 skip catch parameters for declaration
            // conflicts. Ordinary identifier resolution still visits them.
            if matches!(current.kind, ScopeKind::Catch) {
                budget.charge(host, Resource::Fuel, 1)?;
            } else if self.own(host, budget, from, name)?.is_some() {
                return Ok(true);
            }
            from = current.outer.ok_or(Fault::InvalidState)?;
        }
        Ok(self.is_global(variable)? && self.own(host, budget, variable, name)?.is_some())
    }

    /// Link the initialized parameters of a sloppy function to freshly
    /// allocated arguments cells. The caller commits its heap batch only
    /// on success. No links escape on failure or cancellation.
    pub fn map_arguments(
        &mut self,
        host: &H,
        budget: &mut Budget,
        scope: EnvironmentId,
        mut link: impl FnMut(&mut Budget, StringId) -> Result<Option<ParameterId>, Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>> {
        let record = self.scope(scope)?;
        if !record.accepts_parameters() {
            return Err(Fault::InvalidState);
        }
        let Some(last) = record.head else {
            return budget.check(host);
        };
        // Every owned binding follows its scope. Keep one slice view for
        // validation, mutation and rollback so rollback cannot fail.
        let start = usize::try_from(scope.index()).map_err(|_| Fault::Overflow)?;
        let end = usize::try_from(last.index()).map_err(|_| Fault::Overflow)?;
        let slots = self
            .slots
            .write()?
            .get_mut(start..end)
            .ok_or(Fault::Capacity)?;
        for slot in slots.iter() {
            // Prepay the final pass even if fuel subsequently runs out.
            budget.charge(host, Resource::Fuel, 2)?;
            if let Record::Binding(b) = slot.0
                && b.owner == scope
                && b.shared.is_some()
            {
                return Err(Fault::InvalidState);
            }
        }
        let mut parameters = self.parameters;
        let result = (|| {
            for slot in slots.iter_mut() {
                budget.charge(host, Resource::Fuel, 1)?;
                if let Record::Binding(b) = &mut slot.0
                    && b.owner == scope
                    && let Some(id) = link(budget, b.name)?
                {
                    if b.kind != BindingKind::Mutable || b.value.is_none() {
                        return Err(Fault::InvalidState);
                    }
                    parameters = parameters.checked_add(1).ok_or(Fault::Overflow)?;
                    b.shared = Some(Shared::Parameter(id));
                }
            }
            budget.check(host)
        })();
        for slot in slots {
            if let Record::Binding(b) = &mut slot.0
                && b.owner == scope
                && b.shared.is_some()
            {
                if result.is_ok() {
                    b.value = None;
                } else {
                    b.shared = None;
                }
            }
        }
        result?;
        self.parameters = parameters;
        Ok(())
    }

    /// Compare against the heap's parameter count before accepting a
    /// restored realm. Each validated link must have a distinct cell.
    pub const fn parameter_count(&self) -> u32 {
        self.parameters
    }

    /// Mapped bindings read and write the heap's live parameter cell.
    pub fn parameter(&self, id: BindingId) -> Result<Option<ParameterId>, Fault<H::Error>> {
        Ok(match self.binding(id)?.shared {
            Some(Shared::Parameter(parameter)) => Some(parameter),
            Some(Shared::Export(_)) | None => None,
        })
    }

    pub fn binding_kind(&self, id: BindingId) -> Result<BindingKind, Fault<H::Error>> {
        Ok(self.binding(id)?.kind)
    }

    /// Only a direct module binding can own a live namespace cell.
    pub fn export(&self, id: BindingId) -> Result<Option<ExportId>, Fault<H::Error>> {
        Ok(match self.binding(id)?.shared {
            Some(Shared::Export(export)) => Some(export),
            Some(Shared::Parameter(_)) | None => None,
        })
    }

    /// Check a provisional heap cell's back-reference before publication.
    pub fn owns_export(&self, owner: u32, id: ExportId) -> Result<bool, Fault<H::Error>> {
        let owner = BindingId(NonZeroU32::new(owner).ok_or(Fault::InvalidState)?);
        Ok(self.export(owner)? == Some(id))
    }

    /// The caller stages a heap cell with this binding's current value,
    /// then commits that batch immediately after this check succeeds.
    pub fn link_export(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BindingId,
        export: ExportId,
    ) -> Result<(), Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let owner = self.binding(id)?.owner;
        if !self.scope(owner)?.accepts_exports() {
            return Err(Fault::InvalidState);
        }
        let binding = self.binding_mut(id)?;
        budget.check(host)?;
        if binding.owner != owner
            || binding.shared.is_some()
            || !matches!(binding.kind, BindingKind::Mutable | BindingKind::Immutable)
        {
            return Err(Fault::InvalidState);
        }
        binding.shared = Some(Shared::Export(export));
        binding.value = None;
        Ok(())
    }

    pub fn initialize(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BindingId,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        let binding = self.binding_mut(id)?;
        budget.check(host)?;
        if binding.value.is_some()
            || binding.shared.is_some()
            || matches!(binding.kind, BindingKind::Import(_) | BindingKind::EvalVar)
        {
            return Err(Fault::InvalidState);
        }
        binding.value = Some(value);
        Ok(())
    }

    /// An uninitialized binding yields `None` and must produce a guest
    /// `ReferenceError` even in a `typeof` expression.
    pub fn get(&self, id: BindingId) -> Result<Option<Value>, Fault<H::Error>> {
        let mut binding = self.binding(id)?;
        if let BindingKind::Import(target) = binding.kind {
            binding = self.binding(target)?;
        }
        if binding.shared.is_some() || binding.deleted() {
            return Err(Fault::InvalidState);
        }
        Ok(binding.value)
    }

    pub fn set(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BindingId,
        value: Value,
        strict: bool,
    ) -> Result<Assignment, Fault<H::Error>> {
        let binding = self.binding_mut(id)?;
        budget.check(host)?;
        if binding.shared.is_some() || binding.deleted() {
            return Err(Fault::InvalidState);
        }
        // The indirect binding itself is initialized even when its target
        // still belongs to the temporal dead zone.
        if binding.value.is_none() && !matches!(binding.kind, BindingKind::Import(_)) {
            return Ok(Assignment::Uninitialized);
        }
        Ok(match binding.kind {
            BindingKind::Mutable | BindingKind::EvalVar => {
                binding.value = Some(value);
                Assignment::Done
            }
            BindingKind::FunctionName if !strict => Assignment::Done,
            BindingKind::Immutable | BindingKind::FunctionName | BindingKind::Import(_) => {
                Assignment::Immutable
            }
        })
    }

    /// Only variables created by eval can be deleted. Retain their slot
    /// for stable indices, releasing the value and hiding the old name.
    pub fn delete(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BindingId,
    ) -> Result<bool, Fault<H::Error>> {
        let binding = self.binding_mut(id)?;
        budget.check(host)?;
        if binding.kind != BindingKind::EvalVar {
            return Ok(false);
        }
        binding.value = None;
        Ok(true)
    }

    /// Identity reserved for the next record. Link a new global to its
    /// intrinsic table before publishing either store.
    pub fn next_index(&self) -> Result<NonZeroU32, Fault<H::Error>> {
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        if len > self.slots.capacity() {
            return Err(Fault::Capacity);
        }
        NonZeroU32::try_from(u32::try_from(len).map_err(|_| Fault::Overflow)?)
            .map_err(|_| Fault::InvalidState)
    }

    fn stage(&mut self, record: Record) -> Result<(NonZeroU32, usize), Fault<H::Error>> {
        let index = self.next_index()?;
        let len = usize::try_from(index.get()).map_err(|_| Fault::Overflow)?;
        let slots = self.slots.write()?;
        slots.get_mut(self.len).ok_or(Fault::Capacity)?.0 = record;
        Ok((index, len))
    }

    fn position(&self, index: u32) -> Result<usize, Fault<H::Error>> {
        let offset = usize::try_from(index).map_err(|_| Fault::Overflow)?;
        if offset > self.len {
            return Err(Fault::InvalidState);
        }
        offset.checked_sub(1).ok_or(Fault::InvalidState)
    }

    fn record(&self, index: u32) -> Result<&Record, Fault<H::Error>> {
        let offset = self.position(index)?;
        let slots = self.slots.read()?;
        Ok(&slots.get(offset).ok_or(Fault::Capacity)?.0)
    }

    fn record_mut(&mut self, index: u32) -> Result<&mut Record, Fault<H::Error>> {
        let offset = self.position(index)?;
        let slots = self.slots.write()?;
        Ok(&mut slots.get_mut(offset).ok_or(Fault::Capacity)?.0)
    }

    fn scope(&self, id: EnvironmentId) -> Result<&Scope, Fault<H::Error>> {
        if id == EnvironmentId::GLOBAL {
            return Ok(&self.global);
        }
        let Record::Scope(scope) = self.record(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(scope)
    }

    fn binding(&self, id: BindingId) -> Result<&Binding, Fault<H::Error>> {
        let Record::Binding(binding) = self.record(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(binding)
    }

    fn binding_mut(&mut self, id: BindingId) -> Result<&mut Binding, Fault<H::Error>> {
        let Record::Binding(binding) = self.record_mut(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(binding)
    }
}

impl<H: EnvironmentHost> Environments<H> {
    /// Keep stable scope and binding IDs, but derive declaration list links
    /// from their owners on import.
    pub fn write_snapshot<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        out.u32(u32::try_from(self.slots.capacity()).map_err(|_| Fault::Overflow)?)?;
        out.u32(u32::try_from(self.len).map_err(|_| Fault::Overflow)?)?;
        let slots = self.slots.read()?;
        for slot in slots.get(..self.len).ok_or(Fault::Capacity)? {
            match slot.0 {
                Record::Vacant => return Err(Fault::InvalidState.into()),
                Record::Scope(scope) => scope.write(out)?,
                Record::Private { owner, name, .. } => {
                    out.u8(9)?;
                    out.u32(owner.index())?;
                    out.u32(name.index())?;
                }
                Record::Binding(binding) => {
                    if let Some(shared) = binding.shared {
                        let (tag, index) = match shared {
                            Shared::Parameter(id) => (6, id.index()),
                            Shared::Export(id) => match binding.kind {
                                BindingKind::Mutable => (11, id.index()),
                                BindingKind::Immutable => (12, id.index()),
                                BindingKind::Import(_)
                                | BindingKind::FunctionName
                                | BindingKind::EvalVar => {
                                    return Err(Fault::InvalidState.into());
                                }
                            },
                        };
                        out.u8(tag)?;
                        out.u32(binding.owner.index())?;
                        out.u32(binding.name.index())?;
                        out.u32(index)?;
                        continue;
                    }
                    out.u8(match binding.kind {
                        BindingKind::Mutable => 1,
                        BindingKind::Immutable => 2,
                        BindingKind::FunctionName => 3,
                        BindingKind::Import(_) => 4,
                        BindingKind::EvalVar => 5,
                    })?;
                    out.u32(binding.owner.index())?;
                    out.u32(binding.name.index())?;
                    if let BindingKind::Import(id) = binding.kind {
                        out.u32(id.index())?;
                    }
                    out.flag(binding.value.is_some())?;
                    if let Some(v) = binding.value {
                        out.value(v)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Check mapped bindings together so a function invocation can own
    /// indices of only one arguments object. The argument values and the
    /// visible 'arguments' binding may have changed independently.
    pub fn check_parameters<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        mut check: impl FnMut(
            &mut Decoder<'_, H, R>,
            ParameterBinding,
            Option<ObjectId>,
        ) -> Result<ObjectId, SnapshotError<H::Error, R::Error>>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if self.parameters == 0 {
            return Ok(());
        }
        let slots = self.slots.read()?;
        for slot in slots.get(..self.len).ok_or(Fault::Capacity)? {
            input.check()?;
            let Record::Scope(Scope {
                kind:
                    ScopeKind::Function(FunctionBinding {
                        callee: Some(callee),
                        ..
                    }),
                mut head,
                ..
            }) = slot.0
            else {
                continue;
            };
            let mut owner = None;
            while let Some(id) = head {
                input.check()?;
                let b = self.binding(id).map_err(SnapshotError::link)?;
                head = b.previous;
                if let Some(Shared::Parameter(id)) = b.shared {
                    let link = ParameterBinding {
                        id,
                        callee,
                        scope: b.owner,
                        name: b.name,
                    };
                    owner = Some(check(input, link, owner)?);
                }
            }
        }
        Ok(())
    }

    /// Restore scopes without external function or parameter links.
    pub fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> bool,
        is_constructor: impl Fn(ObjectId) -> bool,
    ) -> impl Future<Output = Result<Self, SnapshotError<H::Error, R::Error>>>
    where
        R: Reader,
    {
        Self::read_mapped_snapshot(
            host,
            budget,
            input,
            valid_value,
            move |_, id| Ok(is_constructor(id)),
            |_| false,
            |_, _, _| false,
        )
    }

    /// Restore in creation order using the provisionally restored heap.
    /// Parents and import targets must have been verified already. The
    /// realm must also compare parameter counts before publication.
    pub fn read_mapped_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> bool,
        is_constructor: impl Fn(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<bool, SnapshotError<H::Error, R::Error>>,
        valid_parameter: impl Fn(ParameterId) -> bool,
        valid_callee: impl Fn(EnvironmentId, ObjectId, &FunctionBinding) -> bool,
    ) -> impl Future<Output = Result<Self, SnapshotError<H::Error, R::Error>>>
    where
        R: Reader,
    {
        Self::read_linked_snapshot(
            host,
            budget,
            input,
            move |value| Ok(valid_value(value)),
            is_constructor,
            move |link| match link {
                SnapshotLink::Parameter { id, .. } => Ok(valid_parameter(id)),
                SnapshotLink::Global { .. }
                | SnapshotLink::Export { .. }
                | SnapshotLink::PrivateName(_)
                | SnapshotLink::Module(_) => Ok(false),
            },
            move |parent, id, binding| Ok(valid_callee(parent, id, binding)),
        )
    }

    /// Check links with the caller's provisional programs and heap.
    pub async fn read_linked_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> Result<bool, Fault<H::Error>>,
        is_constructor: impl Fn(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<bool, SnapshotError<H::Error, R::Error>>,
        valid_link: impl FnMut(SnapshotLink) -> Result<bool, Fault<H::Error>>,
        valid_callee: impl Fn(
            EnvironmentId,
            ObjectId,
            &FunctionBinding,
        ) -> Result<bool, Fault<H::Error>>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (capacity, len) = Self::read_capacity(input, budget)?;
        let mut env = Self::new();
        if capacity == 0 {
            return Ok(env);
        }
        let (slots, mut guard) =
            pin!(budget.storage(host, capacity, || host.environment_buffer(capacity))).await?;
        env.slots = Storage::accepted(slots, capacity);
        let mut links = SnapshotLinks {
            valid_value,
            valid_link,
            largest_parameter: 0,
            last_module: None,
            largest_result: None,
        };
        for _ in 0..len {
            match env.read_header(input, &links.valid_value)? {
                Header::Global(realm) => {
                    let scope = env.next_index()?;
                    SnapshotError::require_link((links.valid_link)(SnapshotLink::Global {
                        realm,
                        scope,
                    }))?;
                    env.create_global(host, &mut guard, realm)?;
                }
                Header::Scope(parent, prefix) => {
                    let kind = ScopeKind::read(prefix, input, &links.valid_value, &is_constructor)?;
                    if let ScopeKind::Function(binding) = kind {
                        let callee = binding.callee.ok_or(SnapshotError::Invalid)?;
                        SnapshotError::require_link(valid_callee(parent, callee, &binding))?;
                    } else if let ScopeKind::Module(binding) = kind {
                        env.check_module(input, parent, binding, &mut links)?;
                    }
                    env.push_scope(host, &mut guard, parent, kind)?;
                }
                Header::Binding(record) => {
                    env.read_binding(host, &mut guard, input, record, &mut links)?;
                }
            }
        }
        guard.check(host)?;
        guard.keep();
        env.retain_scopes();
        Ok(env)
    }

    fn read_capacity<R>(
        input: &mut Decoder<'_, H, R>,
        budget: &Budget,
    ) -> Result<(usize, usize), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let capacity = usize::try_from(input.u32()?).map_err(|_| SnapshotError::Invalid)?;
        let len = usize::try_from(input.u32()?).map_err(|_| SnapshotError::Invalid)?;
        if len > capacity {
            return Err(SnapshotError::Invalid);
        }
        input.require_remaining(len.checked_mul(6).ok_or(SnapshotError::Invalid)?)?;
        // Binding and scope IDs index the same ordered slots after restore.
        input.require_store::<EnvironmentSlot>(budget, capacity)?;
        Ok((capacity, len))
    }

    fn read_header<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> Result<bool, Fault<H::Error>>,
    ) -> Result<Header, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let number = NonZeroU8::new(input.u8()?);
        let owner = input.u32()?;
        let prefix = match number {
            Some(number) => Prefix::Tagged(number),
            None if input.flag()? => Prefix::Receiver,
            None => Prefix::Lexical,
        };
        let tag = prefix.tag();
        if tag == 16 {
            let realm = RealmId::new(owner);
            if input.flag()? || realm == RealmId::PRIMARY {
                return Err(SnapshotError::Invalid);
            }
            return Ok(Header::Global(realm));
        }
        let parent = self.environment(owner).map_err(SnapshotError::link)?;
        if matches!(tag, 0 | 7 | 8 | 10 | 17) {
            return Ok(Header::Scope(parent, prefix));
        }
        if self.with_object(parent)?.is_some() {
            return Err(SnapshotError::Invalid);
        }
        let name = StringId::new(input.u32()?);
        SnapshotError::require_link(valid_value(Value::String(name)))?;
        Ok(Header::Binding(BindingHeader { parent, name, tag }))
    }

    /// Scope order follows retained program order. Each asynchronous
    /// evaluation must own a distinct Promise even when IDs arrive out of order.
    fn check_module<R, V, L>(
        &self,
        input: &mut Decoder<'_, H, R>,
        parent: EnvironmentId,
        binding: ModuleBinding,
        links: &mut SnapshotLinks<V, L>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<H::Error>>,
    {
        if parent != EnvironmentId::GLOBAL
            || links
                .last_module
                .is_some_and(|last| last >= binding.program)
        {
            return Err(SnapshotError::Invalid);
        }
        links.last_module = Some(binding.program);
        if let Some(id) = binding.evaluation {
            if links.largest_result.is_some_and(|last| last >= id.index()) {
                let slots = self.slots.read()?;
                for prior in slots.get(..self.len).ok_or(Fault::Capacity)? {
                    input.check()?;
                    if prior.module().and_then(ModuleBinding::evaluation) == Some(id) {
                        return Err(SnapshotError::Invalid);
                    }
                }
            } else {
                links.largest_result = Some(id.index());
            }
        }
        SnapshotError::require_link((links.valid_link)(SnapshotLink::Module(binding)))
    }

    fn read_binding<R, V, L>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        record: BindingHeader,
        links: &mut SnapshotLinks<V, L>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        V: Fn(Value) -> Result<bool, Fault<H::Error>>,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<H::Error>>,
    {
        let BindingHeader { parent, name, tag } = record;
        if tag == 9 {
            SnapshotError::require_link((links.valid_link)(SnapshotLink::PrivateName(name)))?;
            let mut group = self.declarations(parent)?;
            match group.private_with(name, || input.check()) {
                Ok(None) | Err(SnapshotError::Fault(Fault::InvalidState)) => {
                    return Err(SnapshotError::Invalid);
                }
                Err(e) => return Err(e),
                Ok(Some(_)) => group.commit(host, budget)?,
            }
            return Ok(());
        }
        let kind = match tag {
            1 | 6 | 11 => BindingKind::Mutable,
            2 | 12 => BindingKind::Immutable,
            3 => BindingKind::FunctionName,
            4 => BindingKind::Import(BindingId(
                NonZeroU32::new(input.u32()?).ok_or(SnapshotError::Invalid)?,
            )),
            5 => BindingKind::EvalVar,
            _ => return Err(SnapshotError::Invalid),
        };
        let shared = if matches!(tag, 11 | 12) {
            if !self.scope(parent)?.accepts_exports() {
                return Err(SnapshotError::Invalid);
            }
            let id = ExportId::new(input.u32()?).ok_or(SnapshotError::Invalid)?;
            Some(Shared::Export(id))
        } else if tag == 6 {
            Some(Shared::Parameter(
                self.read_parameter(input, parent, links)?,
            ))
        } else {
            None
        };
        let value = if shared.is_none() && input.flag()? {
            let v = input.value()?;
            SnapshotError::require_link((links.valid_value)(v))?;
            Some(v)
        } else {
            None
        };
        let mut batch = self.declarations(parent)?;
        match batch.create_with(name, kind, value, || input.check()) {
            Ok(None) | Err(SnapshotError::Fault(Fault::InvalidState)) => {
                return Err(SnapshotError::Invalid);
            }
            Err(e) => return Err(e),
            Ok(Some(id)) => {
                if let Some(shared) = shared {
                    if let Shared::Export(cell) = shared {
                        SnapshotError::require_link((links.valid_link)(SnapshotLink::Export {
                            owner: id,
                            id: cell,
                        }))?;
                    }
                    batch.env.binding_mut(id)?.shared = Some(shared);
                }
                batch.commit(host, budget)?;
            }
        }
        Ok(())
    }

    fn read_parameter<R, V, L>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        parent: EnvironmentId,
        links: &mut SnapshotLinks<V, L>,
    ) -> Result<ParameterId, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<H::Error>>,
    {
        let id = ParameterId::new(input.u32()?).ok_or(SnapshotError::Invalid)?;
        let ScopeKind::Function(FunctionBinding {
            callee: Some(callee),
            ..
        }) = self.scope(parent)?.kind
        else {
            return Err(SnapshotError::Invalid);
        };
        SnapshotError::require_link((links.valid_link)(SnapshotLink::Parameter { id, callee }))?;
        // A newly highest ID cannot have appeared earlier. For
        // reordered links, check all preceding bindings explicitly.
        if id.index() <= links.largest_parameter {
            let prior = self.slots.read()?;
            for slot in prior.get(..self.len).ok_or(Fault::Capacity)? {
                input.check()?;
                if matches!(slot.0, Record::Binding(b) if b.shared == Some(Shared::Parameter(id))) {
                    return Err(SnapshotError::Invalid);
                }
            }
        } else {
            links.largest_parameter = id.index();
        }
        self.parameters = self
            .parameters
            .checked_add(1)
            .ok_or(SnapshotError::Invalid)?;
        Ok(id)
    }
}

impl<H: EnvironmentHost> Default for Environments<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// Stage one prologue's declarations before making any of them visible.
#[must_use]
pub struct Declarations<'a, H: EnvironmentHost> {
    lexical: Chain,
    private: Option<PrivateId>,
    variables: Option<Chain>,
    saved: usize,
    env: &'a mut Environments<H>,
}

impl<H: EnvironmentHost> Declarations<'_, H> {
    /// Class methods share one identity for each distinct spelling.
    /// The caller retains the ID only after committing this group.
    pub fn private(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<Option<PrivateId>, Fault<H::Error>> {
        self.private_with(name, || budget.charge(host, Resource::Fuel, 1))
    }

    fn private_with<E>(
        &mut self,
        name: StringId,
        mut work: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<PrivateId>, E>
    where
        E: From<Fault<H::Error>>,
    {
        work()?;
        let owner = self.lexical.scope;
        if self.env.is_global(owner)?
            || self.variables.is_some()
            || !matches!(
                self.env.scope(owner)?.kind,
                ScopeKind::Lexical | ScopeKind::Class(_)
            )
        {
            return Err(Fault::InvalidState.into());
        }
        let duplicate = self.env.find_private(self.private, |key| {
            work()?;
            Ok::<_, E>(key == name)
        })?;
        if duplicate.is_some() {
            return Ok(None);
        }
        let (index, len) = self.env.stage(Record::Private {
            owner,
            name,
            previous: self.private,
        })?;
        let id = PrivateId::new(index.get()).ok_or(Fault::InvalidState)?;
        self.env.len = len;
        self.private = Some(id);
        Ok(Some(id))
    }

    pub fn contains(
        &self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        Ok(self
            .env
            .find(self.lexical.head, name, false, || {
                budget.charge(host, Resource::Fuel, 1)
            })?
            .is_some())
    }

    /// A sloppy eval variable cannot pass a same-named lexical binding.
    /// For a global destination its declarative part is also lexical.
    pub fn variable_conflict(
        &self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        if self.contains(host, budget, name)? {
            return Ok(true);
        }
        let Some(vars) = self.variables else {
            return Ok(false);
        };
        let outer = self
            .env
            .outer(self.lexical.scope)?
            .ok_or(Fault::InvalidState)?;
        self.env
            .eval_conflict(host, budget, outer, vars.scope, name)
    }

    /// Return None on a duplicate. A staged ID may only be retained once
    /// the transaction commits.
    pub fn create(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
    ) -> Result<Option<BindingId>, Fault<H::Error>> {
        if kind == BindingKind::EvalVar && value.is_none() {
            return Err(Fault::InvalidState);
        }
        self.create_with(name, kind, value, || budget.charge(host, Resource::Fuel, 1))
    }

    fn create_with<E>(
        &mut self,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
        work: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<BindingId>, E>
    where
        E: From<Fault<H::Error>>,
    {
        let chain = self.chain(kind);
        if kind != BindingKind::Mutable && matches!(self.env.kind(chain.scope)?, ScopeKind::Catch) {
            return Err(Fault::InvalidState.into());
        }
        if kind == BindingKind::EvalVar && self.env.is_global(chain.scope)? {
            return Err(Fault::InvalidState.into());
        }
        if self.env.find(chain.head, name, false, work)?.is_some() {
            return Ok(None);
        }
        if let BindingKind::Import(target) = kind
            && (value.is_some()
                || self.env.parameter(target)?.is_some()
                || matches!(
                    self.env.binding(target)?.kind,
                    BindingKind::Import(_) | BindingKind::EvalVar
                ))
        {
            return Err(Fault::InvalidState.into());
        }
        Ok(Some(self.append(name, kind, value)?))
    }

    fn chain(&self, kind: BindingKind) -> Chain {
        if kind == BindingKind::EvalVar
            && let Some(vars) = self.variables
        {
            vars
        } else {
            self.lexical
        }
    }

    fn append(
        &mut self,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
    ) -> Result<BindingId, Fault<H::Error>> {
        let mut chain = self.chain(kind);
        // New names are interned in encounter order. Consecutive records
        // with increasing name IDs form a searchable range. Derive this
        // hint on append (including restore) without editing older records,
        // so discarded declarations cannot affect lookup or rollback.
        let mut ordered_from = None;
        if let Some(last) = chain.head
            && usize::try_from(last.index()).ok() == Some(self.env.len)
        {
            let latest = self.env.binding(last)?;
            if latest.name.index() < name.index() {
                ordered_from = Some(latest.ordered_from.unwrap_or(last));
            }
        }
        let (index, len) = self.env.stage(Record::Binding(Binding {
            owner: chain.scope,
            shared: None,
            previous: chain.head,
            ordered_from,
            name,
            kind,
            value,
        }))?;
        self.env.len = len;
        let id = BindingId(index);
        chain.head = Some(id);
        if chain.scope == self.lexical.scope {
            self.lexical = chain;
        } else {
            self.variables = Some(chain);
        }
        Ok(id)
    }

    /// ECMA-262 §10.2.11. When parameter expressions are present, a
    /// new body variable starts with the overlapping parameter's value.
    /// Otherwise it refers to the very same cell, including mapped arguments.
    pub fn body_var(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
        copy: bool,
    ) -> Result<(), Fault<H::Error>> {
        let parent = self
            .env
            .outer(self.lexical.scope)?
            .ok_or(Fault::InvalidState)?;
        if self.env.is_global(parent)? {
            return Err(Fault::InvalidState);
        }
        let value = if let Some(id) = self.env.own(host, budget, parent, name)? {
            if !copy {
                return Ok(());
            }
            self.env.get(id)?.ok_or(Fault::InvalidState)?
        } else {
            Value::Undefined
        };
        self.create(host, budget, name, BindingKind::Mutable, Some(value))?;
        Ok(())
    }

    pub fn commit(self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        self.commit_with(|| budget.check(host))
    }

    /// Obtain the final mutable host view before committing related data.
    /// The publisher must check cancellation after acquiring its own
    /// views. Installing the chain head then needs no further host call.
    pub fn commit_with(
        mut self,
        publish: impl FnOnce() -> Result<(), Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>> {
        let scope = if self.lexical.scope == EnvironmentId::GLOBAL {
            &mut self.env.global
        } else if let Some(vars) = self.variables
            && vars.scope != EnvironmentId::GLOBAL
        {
            let a = self.env.position(self.lexical.scope.index())?;
            let b = self.env.position(vars.scope.index())?;
            let slots = self.env.slots.write()?;
            let [left, right] = slots
                .get_disjoint_mut([a, b])
                .map_err(|_| Fault::Capacity)?;
            let (Record::Scope(lexical), Record::Scope(variable)) = (&mut left.0, &mut right.0)
            else {
                return Err(Fault::InvalidState);
            };
            publish()?;
            lexical.head = self.lexical.head;
            variable.head = vars.head;
            self.saved = self.env.len;
            return Ok(());
        } else {
            let Record::Scope(scope) = self.env.record_mut(self.lexical.scope.index())? else {
                return Err(Fault::InvalidState);
            };
            scope
        };
        publish()?;
        scope.head = self.lexical.head;
        if let Some(key) = self.private {
            scope.kind = ScopeKind::Class(key);
        }
        self.saved = self.env.len;
        Ok(())
    }
}

impl<H: EnvironmentHost> Drop for Declarations<'_, H> {
    fn drop(&mut self) {
        self.env.len = self.saved;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FunctionBinding {
    this: Option<Value>,
    pub new_target: Option<ObjectId>,
    pub callee: Option<ObjectId>,
}

impl FunctionBinding {
    /// Absent until a derived constructor binds the result of `super()`.
    pub const fn receiver(self) -> Option<Value> {
        self.this
    }
}

/// One validated function binding whose storage lives in the heap.
pub struct ParameterBinding {
    pub id: ParameterId,
    pub callee: ObjectId,
    pub scope: EnvironmentId,
    pub name: StringId,
}

/// Link checks and monotone IDs within one unpublished environment table.
struct SnapshotLinks<V, L> {
    valid_value: V,
    valid_link: L,
    largest_parameter: u32,
    last_module: Option<u32>,
    largest_result: Option<u32>,
}

enum Header {
    Global(RealmId),
    Scope(EnvironmentId, Prefix),
    Binding(BindingHeader),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prefix {
    Lexical,
    Receiver,
    Tagged(NonZeroU8),
}

impl Prefix {
    const fn tag(self) -> u8 {
        match self {
            Self::Lexical | Self::Receiver => 0,
            Self::Tagged(tag) => tag.get(),
        }
    }
}

#[derive(Clone, Copy)]
struct BindingHeader {
    parent: EnvironmentId,
    name: StringId,
    tag: u8,
}

/// The retained source identity and optional top-level Promise of one
/// module instance. Neither conveys a loader grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleBinding {
    program: u32,
    evaluation: Option<ObjectId>,
}

impl ModuleBinding {
    pub const fn program(self) -> u32 {
        self.program
    }

    pub const fn evaluation(self) -> Option<ObjectId> {
        self.evaluation
    }
}

/// External links for which the realm must check the target's kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotLink {
    Global { realm: RealmId, scope: NonZeroU32 },
    Parameter { id: ParameterId, callee: ObjectId },
    Export { owner: BindingId, id: ExportId },
    PrivateName(StringId),
    Module(ModuleBinding),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvironmentId(u32);

impl EnvironmentId {
    pub const GLOBAL: Self = Self(0);

    pub const fn index(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindingId(NonZeroU32);

impl BindingId {
    pub const fn index(self) -> u32 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingKind {
    Mutable,
    Immutable,
    /// The inner name of a named function expression ignores sloppy writes.
    FunctionName,
    Import(BindingId),
    /// Eval creates a deletable, immediately initialized variable.
    EvalVar,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum Assignment {
    Done,
    Uninitialized,
    Immutable,
}

#[derive(Clone, Copy, Default)]
pub struct EnvironmentSlot(Record);

/// Creating a closure appends a heap object. Even one new heap slot or
/// an intervening guest entry invalidates reuse of the earlier base.
#[derive(Clone, Copy)]
struct PrivateCall {
    base: EnvironmentId,
    heap_slots: u32,
}

impl EnvironmentSlot {
    const fn module(&self) -> Option<ModuleBinding> {
        if let Record::Scope(Scope {
            kind: ScopeKind::Module(binding),
            ..
        }) = self.0
        {
            Some(binding)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default)]
enum Record {
    #[default]
    Vacant,
    Scope(Scope),
    Binding(Binding),
    Private {
        owner: EnvironmentId,
        name: StringId,
        previous: Option<PrivateId>,
    },
}

#[derive(Clone, Copy)]
struct Scope {
    realm: RealmId,
    kind: ScopeKind,
    outer: Option<EnvironmentId>,
    head: Option<BindingId>,
}

impl Scope {
    const fn plain_call(&self) -> bool {
        matches!(
            self.kind,
            ScopeKind::Lexical
                | ScopeKind::Function(FunctionBinding {
                    callee: Some(_),
                    this: Some(_),
                    new_target: None,
                })
        )
    }

    const fn accepts_exports(self) -> bool {
        matches!(self.kind, ScopeKind::Module(_))
    }

    const fn accepts_parameters(self) -> bool {
        matches!(
            self.kind,
            ScopeKind::Function(FunctionBinding {
                callee: Some(_),
                ..
            })
        )
    }

    fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let Some(outer) = self.outer else {
            if self.realm == RealmId::PRIMARY || !matches!(self.kind, ScopeKind::Lexical) {
                return Err(Fault::InvalidState.into());
            }
            out.u8(16)?;
            out.u32(self.realm.index())?;
            return out.flag(false);
        };
        let parent = outer.index();
        match self.kind {
            ScopeKind::Catch => {
                out.u8(17)?;
                out.u32(parent)?;
                out.flag(false)
            }
            ScopeKind::Lexical | ScopeKind::Class(_) => {
                out.u8(0)?;
                out.u32(parent)?;
                out.flag(false)
            }
            ScopeKind::Module(ModuleBinding {
                program,
                evaluation,
            }) => {
                out.u8(0)?;
                out.u32(parent)?;
                out.flag(true)?;
                out.u32(program)?;
                out.flag(evaluation.is_some())?;
                if let Some(id) = evaluation {
                    out.u32(id.index())?;
                }
                Ok(())
            }
            ScopeKind::Function(binding) => {
                let callee = binding.callee.ok_or(Fault::InvalidState)?;
                let Some(receiver) = binding.this else {
                    let target = binding.new_target.ok_or(Fault::InvalidState)?;
                    out.u8(10)?;
                    out.u32(parent)?;
                    out.u32(callee.index())?;
                    return out.u32(target.index());
                };
                out.u8(7)?;
                out.u32(parent)?;
                out.u32(callee.index())?;
                out.value(receiver)?;
                out.flag(binding.new_target.is_some())?;
                if let Some(target) = binding.new_target {
                    out.u32(target.index())?;
                }
                Ok(())
            }
            ScopeKind::With(id) => {
                out.u8(8)?;
                out.u32(parent)?;
                out.u32(id.index())
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum ScopeKind {
    Lexical,
    Catch,
    Module(ModuleBinding),
    Class(PrivateId),
    Function(FunctionBinding),
    With(ObjectId),
}

impl ScopeKind {
    /// A nested lexical scope must never cross an activation boundary.
    pub const fn is_activation(self) -> bool {
        matches!(self, Self::Function(_) | Self::Module(_))
    }

    fn read<H, R>(
        prefix: Prefix,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> Result<bool, Fault<H::Error>>,
        is_constructor: impl Fn(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<bool, SnapshotError<H::Error, R::Error>>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let tag = prefix.tag();
        let callee = match tag {
            17 if !input.flag()? => return Ok(Self::Catch),
            0 if prefix == Prefix::Lexical => return Ok(Self::Lexical),
            0 => {
                let program = input.u32()?;
                let evaluation = if input.flag()? {
                    Some(ObjectId::new(input.u32()?))
                } else {
                    None
                };
                return Ok(Self::Module(ModuleBinding {
                    program,
                    evaluation,
                }));
            }
            7 | 8 | 10 => {
                let id = ObjectId::new(input.u32()?);
                SnapshotError::require_link(valid_value(Value::Object(id)))?;
                if tag == 8 {
                    return Ok(Self::With(id));
                }
                Some(id)
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let this = if tag == 10 {
            None
        } else {
            let value = input.value()?;
            SnapshotError::require_link(valid_value(value))?;
            Some(value)
        };
        let new_target = if tag == 10 || input.flag()? {
            let target = ObjectId::new(input.u32()?);
            SnapshotError::require_link(valid_value(Value::Object(target)))?;
            if !is_constructor(input, target)? {
                return Err(SnapshotRecordError::Reference.into());
            }
            Some(target)
        } else {
            None
        };
        Ok(Self::Function(FunctionBinding {
            callee,
            this,
            new_target,
        }))
    }
}

#[derive(Clone, Copy)]
struct Binding {
    owner: EnvironmentId,
    shared: Option<Shared>,
    previous: Option<BindingId>,
    ordered_from: Option<BindingId>,
    name: StringId,
    kind: BindingKind,
    value: Option<Value>,
}

impl Binding {
    fn deleted(&self) -> bool {
        self.kind == BindingKind::EvalVar && self.value.is_none()
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Shared {
    Parameter(ParameterId),
    Export(ExportId),
}

#[derive(Clone, Copy)]
struct Chain {
    scope: EnvironmentId,
    head: Option<BindingId>,
}
