//! Declarative environment records (ECMA-262 §9.1). Names are interned
//! string handles. Closures retain the environment, sharing its bindings.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::future::{Future, ready};
use core::marker::PhantomData;
use core::num::{NonZeroU8, NonZeroU32};
use core::ops::ControlFlow;
use core::pin::pin;

use climb_identity::{Identity, Issuer};
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_storage::BoundTable;
use jillclimb_module_owner::{CurrentResults, ModuleHeap, ResultSlots, ScopeOwner};
use jillclimb_policy::{Account, Budget, Cancellation, Fault, Host, Resource, Stop};
use jillclimb_realm_permission::SecondaryRealmHost;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer};
use jillclimb_value::{
    CodeId, ExportId, ObjectId, ParameterId, PrivateId, RealmId, StringId, Value,
};

static MODULE_SCOPES: Issuer = Issuer::new();

/// Buffers must be exclusive and both views must expose the same storage.
pub trait EnvironmentHost: Sync {
    type Error: Error + Send + 'static;
    type EnvironmentBuffer: ScopeBuffer;

    fn environment_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::EnvironmentBuffer, Self::Error>> + Send;
}

/// Operations over existing scopes need the slot buffer, independently
/// of who supplied it. Both views are checked on access.
pub trait ScopeBuffer: AsRef<[EnvironmentSlot]> + AsMut<[EnvironmentSlot]> + Send + Sync {}

impl<B> ScopeBuffer for B where B: AsRef<[EnvironmentSlot]> + AsMut<[EnvironmentSlot]> + Send + Sync {}

/// Select the scope provider after admission. A refused request retains its
/// provider's cause when converted to the application's error.
pub trait EnvironmentAccess: Sync {
    type EnvironmentError: Error + Send + 'static;
    type EnvironmentStorage: EnvironmentHost<Error: Into<Self::EnvironmentError>>;

    fn environment_provider(&self) -> &Self::EnvironmentStorage;
}

/// A parameter may need fuel to reach its declaration. Make the parked
/// link explicitly Send so the entire invocation can migrate while waiting.
pub trait ParameterLink<E>: Send {
    fn link(
        &mut self,
        budget: &mut Budget,
        name: StringId,
    ) -> impl Future<Output = Result<Option<ParameterId>, Fault<E>>> + Send;
}

impl<F, E> ParameterLink<E> for F
where
    E: Send,
    F: FnMut(&mut Budget, StringId) -> Result<Option<ParameterId>, Fault<E>> + Send,
{
    fn link(
        &mut self,
        budget: &mut Budget,
        name: StringId,
    ) -> impl Future<Output = Result<Option<ParameterId>, Fault<E>>> + Send {
        ready(self(budget, name))
    }
}

/// Scopes owned by the selected buffer and application error types.
/// The arena retains no reference to the provider or its authorities.
pub type Environments<H> = EnvironmentArena<
    <<H as EnvironmentAccess>::EnvironmentStorage as EnvironmentHost>::EnvironmentBuffer,
    <H as EnvironmentAccess>::EnvironmentError,
>;

/// Index zero is the primary declarative global environment. Each
/// additional realm has a disjoint scope chain with its own global root.
pub struct EnvironmentArena<B, E> {
    global: Scope,
    slots: Records<B>,
    error: PhantomData<fn() -> E>,
    len: usize,
    parameters: u32,
    mapping: Option<Mapping>,
    modules: Option<ModuleIndex>,
    module_heap: Option<ScopeOwner>,
    private_call: Option<PrivateCall>,
    retained: usize,
}

/// Keep arena indices stable from the first module root through relocation.
#[must_use]
pub struct EnvironmentTrace<'a, B, E> {
    arena: &'a mut EnvironmentArena<B, E>,
    key: jillclimb_gc::TraceKey,
}

impl<B: ScopeBuffer, E> EnvironmentTrace<'_, B, E> {
    /// Trace a copy. Only funded compaction may rewrite a live edge.
    pub fn visit(&self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        self.key.visit(id, gc, |gc| {
            if id == 0 {
                let mut global = self.arena.global;
                return global.gc(gc);
            }
            let mut record = *Record::at(self.arena.slots.read()?, self.arena.position(id)?)?;
            EnvironmentArena::<B, E>::gc_record(&mut record, gc)
        })
    }

    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        if !self.key.planned(gc) {
            return Err(Fault::InvalidState);
        }
        self.arena.relocate(gc, budget)
    }
}

impl<B, E> EnvironmentArena<B, E>
where
    B: ScopeBuffer,
{
    pub const fn new() -> Self {
        Self {
            global: Scope {
                realm: RealmId::PRIMARY,
                outer: None,
                head: None,
                root: None,
                kind: ScopeKind::Lexical,
            },
            slots: Records {
                storage: BoundTable::empty(),
                retired: false,
            },
            error: PhantomData,
            len: 0,
            parameters: 0,
            mapping: None,
            modules: None,
            module_heap: None,
            private_call: None,
            retained: 0,
        }
    }

    /// Module IDs can coincide in unrelated tasks. Rejoin the arena
    /// before using a scope or evaluation as a link to another store.
    pub fn check_payer(&self, budget: &Budget) -> Result<(), Fault<E>> {
        if let Some(owner) = self.module_heap {
            owner.payer().check(budget)?;
        }
        self.slots.check_payer(budget)
    }

    /// Reserve additional records before entering a scope or creating
    /// bindings. A failed or cancelled growth preserves the existing records.
    pub async fn reserve<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
    ) -> Result<(), Fault<E>>
    where
        H: Cancellation
            + EnvironmentAccess<
                EnvironmentError = E,
                EnvironmentStorage: EnvironmentHost<EnvironmentBuffer = B>,
            >,
    {
        pin!(self.reserve_with(host, budget, additional, async |_| Ok(()))).await
    }

    /// Keep a replacement provisional across a related storage request.
    /// The callback must commit all its charges together on success and
    /// release pending storage on failure or drop.
    pub async fn reserve_with<H, F>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
        prepare: F,
    ) -> Result<(), Fault<E>>
    where
        H: Cancellation
            + EnvironmentAccess<
                EnvironmentError = E,
                EnvironmentStorage: EnvironmentHost<EnvironmentBuffer = B>,
            >,
        F: AsyncFnOnce(&mut Budget) -> Result<(), Fault<E>>,
    {
        self.check_payer(budget)?;
        let count = match self.growth(host, budget, additional) {
            Ok(Some(count)) => count,
            Ok(None) => return pin!(prepare(budget)).await,
            Err(error) => return Err(error.widen()),
        };
        let (mut slots, mut memory) = pin!(BoundTable::reserve(host, budget, count, || {
            host.environment_provider().environment_buffer(count)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))?;
        let source = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        if let Some((last, rest)) = source.split_last() {
            last.0.check_slot(rest.len())?;
        }
        jillclimb_heap_storage::copy(host, &mut memory, source, slots.write()?)?;
        let old_bytes = self
            .slots
            .storage
            .capacity()
            .checked_mul(size_of::<EnvironmentSlot>())
            .ok_or(Fault::Overflow)?;
        memory.poll(host).map_err(Stop::fault)?;
        pin!(prepare(&mut memory)).await?;
        memory.replace_storage(&mut self.slots.storage, slots, old_bytes)
    }

    /// Planning a replacement cannot produce a host storage error.
    fn growth(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        additional: usize,
    ) -> Result<Option<usize>, Fault<Infallible>> {
        budget.poll(host).map_err(Stop::fault)?;
        let count = self.len.checked_add(additional).ok_or(Fault::Overflow)?;
        let capacity = self.slots.storage.capacity();
        if count <= capacity {
            return Ok(None);
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        budget
            .growth::<EnvironmentSlot, _>(capacity, count, bound)
            .map(Some)
    }

    /// Link a fresh global scope with an unpublished table of intrinsics.
    /// The caller commits its heap batch only after this succeeds.
    pub fn create_global(
        &mut self,
        host: &(impl Cancellation + SecondaryRealmHost),
        budget: &mut Budget,
        realm: RealmId,
    ) -> Result<EnvironmentId, Fault<E>> {
        if realm == RealmId::PRIMARY {
            return Err(Fault::InvalidState);
        }
        let (scope, len) = self.stage_scope(host, budget, realm, None, ScopeKind::Lexical)?;
        // The last host storage view can revoke permission. The new
        // scope and its intrinsic table are still unpublished.
        jillclimb_realm_permission::authorize(host, budget).map_err(Fault::widen)?;
        self.len = len;
        Ok(scope)
    }

    pub fn realm(&self, id: EnvironmentId) -> Result<RealmId, Fault<E>> {
        Ok(self.scope(id)?.realm)
    }

    pub fn is_global(&self, id: EnvironmentId) -> Result<bool, Fault<E>> {
        Ok(self.scope(id)?.outer.is_none())
    }

    /// Walk the primary global's declarative record, not the local scopes
    /// retained by closures or suspended functions in the same arena.
    pub fn visit_global(
        &self,
        mut visit: impl FnMut(StringId, BindingKind, Option<Value>) -> Result<ControlFlow<()>, Fault<E>>,
    ) -> Result<ControlFlow<()>, Fault<E>> {
        let mut next = self.global.head;
        while let Some(id) = next {
            let binding = self.binding(id)?;
            if !binding.belongs_to(EnvironmentId::GLOBAL, id) || binding.shared().is_some() {
                return Err(Fault::InvalidState);
            }
            if visit(binding.name, binding.kind(), binding.value())?.is_break() {
                return Ok(ControlFlow::Break(()));
            }
            next = binding.previous;
        }
        Ok(ControlFlow::Continue(()))
    }

    pub fn nest_checked(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<E>> {
        self.push_scope(host, budget, outer, ScopeKind::Lexical)
    }

    /// The parameter environment is separate from the catch body's lexicals.
    pub fn nest_catch(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<E>> {
        self.push_scope(host, budget, outer, ScopeKind::Catch)
    }

    /// Roll back an unexposed scope after failed declaration instantiation.
    /// Only its creator can know that no guest closure captures it.
    pub fn discard_empty_lexical(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scope: EnvironmentId,
    ) -> Result<(), Fault<E>> {
        self.slots.check_payer(budget)?;
        let last = self.len.checked_sub(1).ok_or(Fault::InvalidState)?;
        if usize::try_from(scope.index()).ok() != Some(self.len) {
            return Err(Fault::InvalidState);
        }
        let Scope {
            kind: ScopeKind::Lexical,
            outer: Some(_),
            head: None,
            root: None,
            ..
        } = self.scope(scope)?
        else {
            return Err(Fault::InvalidState);
        };
        budget.poll(host).map_err(Stop::fault)?;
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
    pub fn leave_call<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        base: EnvironmentId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host<Error = E>,
    {
        self.slots.check_payer(budget)?;
        let first = self.position(base.index())?;
        if first < self.retained {
            return Ok(());
        }
        let suffix = self
            .slots
            .read()?
            .get(first..self.len)
            .ok_or(Fault::Capacity)?;
        for (offset, slot) in (first..self.len).zip(suffix) {
            budget.charge(host, Resource::Fuel, 1)?;
            slot.0.check_slot(offset)?;
            let private = match &slot.0 {
                Record::Scope(_, scope) => {
                    scope.outer.is_some()
                        && matches!(
                            scope.kind,
                            ScopeKind::Lexical | ScopeKind::Function(_) | ScopeKind::Catch
                        )
                }
                Record::Binding(id, binding) => {
                    binding.owner.index() >= base.index()
                        && Mapping::shared(self.mapping, *id, binding).is_none()
                        && matches!(
                            binding.kind(),
                            BindingKind::Mutable | BindingKind::Immutable
                        )
                }
                Record::Vacant | Record::Private { .. } => false,
            };
            if !private {
                return Ok(());
            }
        }
        budget.check(host)?;
        self.expose_call();
        self.mapping = self.mapping.filter(|m| m.scope.index() < base.index());
        self.len = first;
        Ok(())
    }

    /// The VM has installed a new, strict synchronous guest activation.
    /// Only a direct tail call can retire its predecessor's private records.
    pub fn enter_private_call(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        base: EnvironmentId,
        previous: Option<TailScopes>,
        heap_slots: u32,
    ) -> Result<EnvironmentId, Fault<E>> {
        self.slots.check_payer(budget)?;
        budget.poll(host).map_err(Stop::fault)?;
        let mut index = NonZeroU32::new(base.index()).ok_or(Fault::InvalidState)?;
        if usize::try_from(base.index()).ok() != Some(self.len) {
            return Err(Fault::InvalidState);
        }
        if let (Some(prior), Some(scopes)) = (self.private_call, previous)
            && prior.base.get() == scopes.base.index()
            && prior.heap_slots == heap_slots
            && self.retire_call(host, budget, scopes, base)?
        {
            index = prior.base;
            self.mapping = self.mapping.filter(|m| m.scope.index() < index.get());
        }
        self.private_call = Some(PrivateCall {
            base: index,
            heap_slots,
        });
        Ok(EnvironmentId(index.get()))
    }

    fn retire_call(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scopes: TailScopes,
        new: EnvironmentId,
    ) -> Result<bool, Fault<E>> {
        let old = scopes.base;
        let first = self.position(old.index())?;
        let length = first.checked_add(1).ok_or(Fault::Overflow)?;
        let suffix = self
            .slots
            .write()?
            .get_mut(first..self.len)
            .ok_or(Fault::Capacity)?;
        let (incoming, previous) = suffix.split_last_mut().ok_or(Fault::InvalidState)?;
        let (retiring, locals) = previous.split_first_mut().ok_or(Fault::InvalidState)?;
        let (Record::Scope(caller_id, caller), Record::Scope(callee_id, callee)) =
            (&retiring.0, &incoming.0)
        else {
            return Err(Fault::InvalidState);
        };
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        let parent = callee.outer().ok_or(Fault::InvalidState)?;
        if *caller_id != old || *callee_id != new {
            return Err(Fault::InvalidState);
        }
        if !caller.plain_call()
            || caller
                .outer()
                .is_none_or(|outer| outer.index() >= old.index())
            || !callee.plain_call()
            || callee.head.is_some()
            || parent.index() >= old.index()
            || !scopes
                .owns_suffix(host, budget, caller, locals, self.mapping)
                .map_err(Stop::fault)?
        {
            return Ok(false);
        }
        budget.poll(host).map_err(Stop::fault)?;
        retiring.0 = Record::Scope(old, *callee);
        self.len = length;
        Ok(true)
    }

    pub fn nest_callee(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
        callee: ObjectId,
        this: Value,
        new_target: Option<ObjectId>,
    ) -> Result<EnvironmentId, Fault<E>> {
        let binding = FunctionScope {
            callee,
            receiver: Receiver::Bound { this, new_target },
        };
        self.push_scope(host, budget, outer, ScopeKind::Function(binding))
    }

    /// A derived constructor starts with an uninitialized receiver.
    /// Its captured arrows still resolve the callee and new.target.
    pub fn nest_derived(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
        callee: ObjectId,
        new_target: ObjectId,
    ) -> Result<EnvironmentId, Fault<E>> {
        let binding = FunctionScope {
            callee,
            receiver: Receiver::Derived(new_target),
        };
        self.push_scope(host, budget, outer, ScopeKind::Function(binding))
    }

    /// Standalone modules and restored scopes can outlive the link graph.
    /// They must not use an equal-numbered promise on a second heap.
    pub fn link_module_heap(&mut self, budget: &Budget, heap: ScopeOwner) -> Result<(), Fault<E>> {
        self.admit_module_heap(budget, heap.heap())?;
        heap.payer().check(budget)?;
        self.module_heap.get_or_insert(heap);
        Ok(())
    }

    /// Keep the checked destination exclusively borrowed through registry
    /// admission. Dropping the commit leaves the environment unchanged.
    pub fn prepare_module_heap<'a>(
        &'a mut self,
        budget: &'a mut Budget,
        heap: ModuleHeap,
    ) -> Result<ModuleLink<'a, E>, Fault<E>> {
        self.admit_module_heap(budget, heap)?;
        Ok(ModuleLink {
            target: &mut self.module_heap,
            budget,
            heap,
            error: PhantomData,
        })
    }

    /// Reject a foreign destination before retaining another paid image.
    pub fn admit_module_heap(&self, budget: &Budget, heap: ModuleHeap) -> Result<(), Fault<E>> {
        budget.status()?;
        self.check_payer(budget)?;
        if self.module_heap.is_some_and(|owner| owner.heap() != heap) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    pub fn module_heap(&self, budget: &Budget) -> Result<ModuleHeap, Fault<E>> {
        self.check_payer(budget)?;
        Ok(self.module_heap.ok_or(Fault::InvalidState)?.heap())
    }

    /// Module numbers are local to this live scope index, not its payer.
    pub fn module_scopes(&self, budget: &Budget) -> Result<ModuleScopes, Fault<E>> {
        self.slots.check_payer(budget)?;
        Ok(self.modules.as_ref().ok_or(Fault::InvalidState)?.owner)
    }

    pub fn nest_module(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        program: u32,
    ) -> Result<EnvironmentId, Fault<E>> {
        self.slots.check_payer(budget)?;
        budget.poll(host).map_err(Stop::fault)?;
        self.push_module(program, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    const fn can_append_module(&self, program: u32) -> bool {
        match &self.modules {
            Some(index) => program > index.last,
            None => true,
        }
    }

    /// Module scopes never belong to a reclaimable call suffix. Keep
    /// the search links in those scopes and rebuild them in wire order,
    /// so a queued delivery need not scan unrelated lexical records.
    fn push_module<P>(
        &mut self,
        program: u32,
        mut work: impl FnMut() -> Result<(), P>,
    ) -> Result<EnvironmentId, P>
    where
        P: From<Fault<E>>,
    {
        let binding = ModuleBinding::new(program, None);
        if !self.can_append_module(binding.program) {
            return Err(Fault::InvalidState.into());
        }
        let owner = match &self.modules {
            Some(index) => index.owner,
            None => ModuleScopes(MODULE_SCOPES.issue().ok_or(Fault::Overflow)?),
        };
        let position = self.module_position(binding.program, &mut work)?;
        let (id, len) = self.stage(Scope {
            realm: RealmId::PRIMARY,
            outer: Some(NonZeroU32::MIN),
            kind: ScopeKind::Module(binding),
            head: None,
            root: None,
        })?;
        let root = match position {
            ModulePosition::Root => {
                work()?;
                id
            }
            ModulePosition::Vacant { root, parent, side } => {
                let link = self
                    .module_mut(parent.get())?
                    .children
                    .get_mut(side)
                    .ok_or(Fault::InvalidState)?;
                if link.is_some() {
                    return Err(Fault::InvalidState.into());
                }
                work()?;
                *link = Some(id);
                root
            }
            ModulePosition::Present(..) => return Err(Fault::InvalidState.into()),
        };
        // Nothing fallible may separate the new link, high-water mark and extent.
        self.modules = Some(ModuleIndex {
            owner,
            root,
            last: binding.program,
            results: self.modules.as_ref().and_then(|index| index.results),
        });
        self.len = len;
        Ok(EnvironmentId(id.get()))
    }

    /// Bind a fresh top-level promise once. The scope owns the guest
    /// identity even after evaluation resolves or rejects.
    pub fn start_module(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scope: EnvironmentId,
        program: u32,
        promise: ObjectId,
    ) -> Result<(), Fault<E>> {
        let claim = self
            .claim(host, budget, scope, program, promise)?
            .ok_or(Fault::InvalidState)?;
        budget.poll(host).map_err(Stop::fault)?;
        claim.publish();
        Ok(())
    }

    /// Every step consumes a bit of the promise number. Even a descending
    /// sequence of restored numbers takes bounded work per module.
    fn claim(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scope: EnvironmentId,
        program: u32,
        promise: ObjectId,
    ) -> Result<Option<Claim<'_>>, Fault<E>> {
        let scope = NonZeroU32::new(scope.index()).ok_or(Fault::InvalidState)?;
        let at = self.position(scope.get())?;
        let results = &mut self.modules.as_mut().ok_or(Fault::InvalidState)?.results;
        let slots = self
            .slots
            .write_funded(host, budget)?
            .get_mut(..self.len)
            .ok_or(Fault::Capacity)?;
        let (owner, link) = if let Some(root) = *results {
            let position = Self::search(slots, root, Search::Result(promise), || {
                Ok::<_, Fault<E>>(())
            })?;
            let ModulePosition::Vacant { parent, side, .. } = position else {
                return Ok(None);
            };
            let offset = Self::position_in(slots.len(), parent.get())?;
            let [owner, parent] = slots
                .get_disjoint_mut([at, offset])
                .map_err(|_| Fault::InvalidState)?;
            let link = Self::binding_at(&mut parent.0)?
                .evaluation
                .as_mut()
                .ok_or(Fault::InvalidState)?
                .children
                .get_mut(side)
                .ok_or(Fault::InvalidState)?;
            (owner, link)
        } else {
            (slots.get_mut(at).ok_or(Fault::InvalidState)?, results)
        };
        owner.0.check_slot(at)?;
        let binding = Self::binding_at(&mut owner.0)?;
        if binding.program != program || binding.evaluation.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(Some(Claim {
            link,
            scope,
            result: &mut binding.evaluation,
            promise,
        }))
    }

    fn module_mut(&mut self, index: u32) -> Result<&mut ModuleBinding, Fault<E>> {
        Self::binding_at(self.record_mut(index)?)
    }

    const fn binding_at(record: &mut Record) -> Result<&mut ModuleBinding, Fault<E>> {
        let Record::Scope(
            _,
            Scope {
                kind: ScopeKind::Module(binding),
                ..
            },
        ) = record
        else {
            return Err(Fault::InvalidState);
        };
        Ok(binding)
    }

    /// Carry the result selected by this scope across async dispatch.
    /// An unrelated pending Promise is not a module evaluation.
    pub fn evaluation_target(
        &self,
        budget: &mut Budget,
        scope: EnvironmentId,
        program: CodeId,
    ) -> Result<EvaluationTarget, Fault<E>> {
        self.slots.check_payer(budget)?;
        let ScopeKind::Module(binding) = self.kind(scope)? else {
            return Err(Fault::InvalidState);
        };
        if binding.program() != program.0 {
            return Err(Fault::InvalidState);
        }
        self.check_payer(budget)?;
        Ok(EvaluationTarget {
            results: self.module_heap.ok_or(Fault::InvalidState)?.results(),
            payer: budget.account().ok_or(Fault::Overflow)?,
            scope,
            program,
            promise: binding.evaluation(),
        })
    }

    /// Cached imports and restored jobs consult the same module identity.
    /// A missing owner is distinct from a synchronous evaluation.
    pub fn module_evaluation<P>(
        &self,
        program: u32,
        work: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<ObjectId>, P>
    where
        P: From<Fault<E>>,
    {
        Ok(self.module_scope(program, work)?.1.evaluation())
    }

    pub fn module_scope<P>(
        &self,
        program: u32,
        work: impl FnMut() -> Result<(), P>,
    ) -> Result<(EnvironmentId, ModuleBinding), P>
    where
        P: From<Fault<E>>,
    {
        let ModulePosition::Present(scope, binding) = self.module_position(program, work)? else {
            return Err(Fault::InvalidState.into());
        };
        Ok((scope, binding))
    }

    /// Each link consumes one bit of the exact program ID. Even adversarial
    /// gaps between module IDs cannot make a path longer than 32 links.
    fn module_position<P>(
        &self,
        program: u32,
        work: impl FnMut() -> Result<(), P>,
    ) -> Result<ModulePosition, P>
    where
        P: From<Fault<E>>,
    {
        let Some(index) = &self.modules else {
            return Ok(ModulePosition::Root);
        };
        let slots = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        Self::search(slots, index.root, Search::Program(program), work)
    }

    fn search<P>(
        slots: &[EnvironmentSlot],
        root: NonZeroU32,
        search: Search,
        mut work: impl FnMut() -> Result<(), P>,
    ) -> Result<ModulePosition, P>
    where
        P: From<Fault<E>>,
    {
        let mut current = root;
        let key = match search {
            Search::Program(program) => program,
            Search::Result(id) => id.index(),
        };
        let mut bits = key;
        for _ in 0..=u32::BITS {
            work()?;
            let offset = Self::position_in(slots.len(), current.get())?;
            let slot = slots.get(offset).ok_or(Fault::InvalidState)?;
            slot.0.check_slot(offset)?;
            let binding = slot.module().ok_or(Fault::InvalidState)?;
            let (id, children) = match search {
                Search::Program(_) => (binding.program, binding.children),
                Search::Result(_) => {
                    let evaluation = binding.evaluation.ok_or(Fault::InvalidState)?;
                    (evaluation.id.index(), evaluation.children)
                }
            };
            if id == key {
                let scope = EnvironmentId(current.get());
                return Ok(ModulePosition::Present(scope, binding));
            }
            let side = usize::from(bits & 1 != 0);
            let Some(child) = *children.get(side).ok_or(Fault::InvalidState)? else {
                return Ok(ModulePosition::Vacant {
                    root,
                    parent: current,
                    side,
                });
            };
            current = child;
            bits >>= 1;
        }
        Err(Fault::InvalidState.into())
    }

    /// Check the executable realm's scopes, including settled modules
    /// and historical records that existed only in standalone stores.
    pub fn check_realm_scopes<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        mut check: impl FnMut(
            &mut Decoder<'_, H, R>,
            ModuleBinding,
        ) -> Result<(), SnapshotError<E, R::Error>>,
    ) -> Result<(), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
    {
        if input.expected(Resource::Modules) == 0 {
            return Ok(());
        }
        let slots = self.slots.read()?;
        for (offset, slot) in slots
            .get(..self.len)
            .ok_or(Fault::Capacity)?
            .iter()
            .enumerate()
        {
            input.check()?;
            slot.0.check_slot(offset)?;
            if let Some(binding) = slot.module() {
                check(input, binding)?;
            }
        }
        Ok(())
    }

    pub fn nest_with(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
        object: ObjectId,
    ) -> Result<EnvironmentId, Fault<E>> {
        self.push_scope(host, budget, outer, ScopeKind::With(object))
    }

    pub fn with_object(&self, id: EnvironmentId) -> Result<Option<ObjectId>, Fault<E>> {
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
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
        kind: ScopeKind,
    ) -> Result<EnvironmentId, Fault<E>> {
        let (scope, len) = self.stage_nested(host, budget, outer, kind)?;
        self.len = len;
        Ok(scope)
    }

    fn stage_nested(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
        kind: ScopeKind,
    ) -> Result<(EnvironmentId, usize), Fault<E>> {
        budget.poll(host).map_err(Stop::fault)?;
        let realm = self.realm(outer)?;
        let staged = self.stage_scope(host, budget, realm, Some(outer), kind)?;
        budget.poll(host).map_err(Stop::fault)?;
        Ok(staged)
    }

    fn stage_scope(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        realm: RealmId,
        outer: Option<EnvironmentId>,
        kind: ScopeKind,
    ) -> Result<(EnvironmentId, usize), Fault<E>> {
        self.slots.check_payer(budget)?;
        budget.poll(host).map_err(Stop::fault)?;
        let (index, len) = self.stage(Scope {
            realm,
            outer: match outer {
                None => None,
                Some(id) => Some(
                    id.index()
                        .checked_add(1)
                        .and_then(NonZeroU32::new)
                        .ok_or(Fault::Overflow)?,
                ),
            },
            kind,
            head: None,
            root: None,
        })?;
        Ok((EnvironmentId(index.get()), len))
    }

    /// Check a closure or snapshot index before using it as a scope.
    pub fn environment(&self, index: u32) -> Result<EnvironmentId, Fault<E>> {
        let id = EnvironmentId(index);
        self.scope(id)?;
        Ok(id)
    }

    /// Inspect only this scope when linking a saved activation. Following
    /// parents here would accept a nested block as a function's base.
    pub fn kind(&self, id: EnvironmentId) -> Result<ScopeKind, Fault<E>> {
        Ok(self.scope(id)?.kind)
    }

    /// Arrows and blocks inherit both values. The global this is supplied
    /// by the realm when the entire chain is lexical.
    pub fn this(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: EnvironmentId,
    ) -> Result<Option<FunctionBinding>, Fault<E>> {
        Ok(self
            .receiver_scope(host, budget, start)?
            .map(|(_, binding)| binding))
    }

    /// Bind a derived constructor exactly once, through any intervening
    /// lexical scopes. The caller checks the callee and new object's kind.
    pub fn bind_receiver(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: EnvironmentId,
        callee: ObjectId,
        object: ObjectId,
    ) -> Result<bool, Fault<E>> {
        self.slots.check_payer(budget)?;
        let (id, prior) = self
            .receiver_scope(host, budget, start)?
            .ok_or(Fault::InvalidState)?;
        if prior.callee != Some(callee) || prior.new_target.is_none() {
            return Err(Fault::InvalidState);
        }
        if prior.this.is_some() {
            return Ok(false);
        }
        let Record::Scope(
            _,
            Scope {
                kind: ScopeKind::Function(binding),
                ..
            },
        ) = self.funded_record(host, budget, id.index())?
        else {
            return Err(Fault::InvalidState);
        };
        if binding.view() != prior {
            return Err(Fault::InvalidState);
        }
        binding.receiver = Receiver::Bound {
            this: Value::Object(object),
            new_target: prior.new_target,
        };
        Ok(true)
    }

    fn receiver_scope(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: EnvironmentId,
    ) -> Result<Option<(EnvironmentId, FunctionBinding)>, Fault<E>> {
        let mut next = Some(start);
        while let Some(id) = next {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            let scope = self.scope(id)?;
            if let ScopeKind::Function(binding) = scope.kind {
                return Ok(Some((id, binding.view())));
            }
            if let ScopeKind::Module(_) = scope.kind {
                let binding = FunctionBinding {
                    callee: None,
                    this: Some(Value::Undefined),
                    new_target: None,
                };
                return Ok(Some((id, binding)));
            }
            next = scope.outer();
        }
        Ok(None)
    }

    /// `CreatePerIterationEnvironment` for an initialized for-let scope.
    /// The caller must also ensure this is inside the active frame.
    pub async fn clone_scope<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<E>>
    where
        H: Cancellation
            + EnvironmentAccess<
                EnvironmentError = E,
                EnvironmentStorage: EnvironmentHost<EnvironmentBuffer = B>,
            >,
    {
        self.slots.check_payer(budget)?;
        let scope = *self.scope(id)?;
        let outer = scope.outer().ok_or(Fault::InvalidState)?;
        if !matches!(scope.kind, ScopeKind::Lexical) {
            return Err(Fault::InvalidState);
        }
        let mut next = scope.head;
        let count = self.iteration_size(host, budget, next)?;
        pin!(self.reserve(host, budget, count)).await?;
        let (sibling, len) = self.stage_nested(host, budget, outer, ScopeKind::Lexical)?;
        let mut batch = self.declarations_through(sibling, len)?;
        while let Some(id) = next {
            budget.fuel(host, 1).await.map_err(Stop::fault)?;
            let b = *batch.env.binding(id)?;
            batch
                .create(host, budget, b.name, b.kind(), b.value())?
                .ok_or(Fault::InvalidState)?;
            next = b.previous;
        }
        batch.commit(host, budget)?;
        Ok(sibling)
    }

    fn iteration_size(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        mut next: Option<BindingId>,
    ) -> Result<usize, Fault<E>> {
        let mut count = 1usize;
        while let Some(id) = next {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            let b = self.binding(id)?;
            if b.kind() != BindingKind::Mutable || b.value().is_none() {
                return Err(Fault::InvalidState);
            }
            next = b.previous;
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
        }
        Ok(count)
    }

    pub fn outer(&self, id: EnvironmentId) -> Result<Option<EnvironmentId>, Fault<E>> {
        Ok(self.scope(id)?.outer())
    }

    pub fn own(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
    ) -> Result<Option<BindingId>, Fault<E>> {
        self.find(self.chain(id)?, name, false, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    /// A saved local reference can outlive a deletable variable. Its
    /// original name must still occur in the scope's retained records.
    pub fn known_binding(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
    ) -> Result<bool, Fault<E>> {
        Ok(self
            .find(self.chain(id)?, name, true, || {
                budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
            })?
            .is_some())
    }

    fn chain(&self, scope: EnvironmentId) -> Result<Chain, Fault<E>> {
        let record = self.scope(scope)?;
        Ok(Chain {
            scope,
            head: record.head,
            root: record.root,
        })
    }

    fn find<P>(
        &self,
        chain: Chain,
        name: StringId,
        include_deleted: bool,
        work: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<BindingId>, P>
    where
        P: From<Fault<E>>,
    {
        let position = self.name_position(self.len, chain, name, work)?;
        Ok(match position {
            NamePosition::Present(id) => Some(id),
            NamePosition::Deleted(id) if include_deleted => Some(id),
            NamePosition::First | NamePosition::Deleted(_) | NamePosition::Vacant(_, _) => None,
        })
    }

    /// The first declaration of each spelling owns a node. Each edge
    /// consumes one low bit of the exact interned ID, giving at most 32
    /// edges even when the guest controls declaration and interning order.
    fn name_position<P>(
        &self,
        len: usize,
        chain: Chain,
        name: StringId,
        mut work: impl FnMut() -> Result<(), P>,
    ) -> Result<NamePosition, P>
    where
        P: From<Fault<E>>,
    {
        work()?;
        let Some(mut current) = chain.root else {
            return Ok(NamePosition::First);
        };
        let slots = self.slots.read()?;
        let head = chain.head.ok_or(Fault::InvalidState)?;
        Self::position_in(len, head.index())?;
        let prefix = slots
            .get(..usize::try_from(head.index()).map_err(|_| Fault::Overflow)?)
            .ok_or(Fault::Capacity)?;
        let mut mask = 0u32;
        let mut bits = name.index();
        for _ in 0..=u32::BITS {
            work()?;
            let binding =
                Record::at::<E>(prefix, Self::position_in(len, current.index())?)?.binding()?;
            if !binding.belongs_to(chain.scope, current) {
                return Err(Fault::InvalidState.into());
            }
            if binding.name == name {
                let BindingValue::Deleted(replacement) = binding.value else {
                    return Ok(NamePosition::Present(current));
                };
                // Retain the tombstone for old references. Recreating
                // the spelling updates the same node, never a longer chain.
                if let Some(id) = replacement
                    && let Some(cell) = chain.candidate(prefix, id)
                    && cell.is_replacement
                    && cell.name == name
                    && !cell.deleted()
                {
                    return Ok(NamePosition::Present(id));
                }
                return Ok(NamePosition::Deleted(current));
            }
            let side = usize::from(bits & 1 != 0);
            bits >>= 1;
            mask = (mask << 1) | 1;
            if let Some(id) = *binding.children.get(side).ok_or(Fault::InvalidState)?
                && let Some(child) = chain.candidate(prefix, id)
                && !child.is_replacement
                && (child.name.index() ^ name.index()) & mask == 0
            {
                current = id;
            } else {
                return Ok(NamePosition::Vacant(current, side));
            }
        }
        Err(Fault::InvalidState.into())
    }

    pub fn resolve(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: EnvironmentId,
        name: StringId,
    ) -> Result<Option<BindingId>, Fault<E>> {
        let mut next = Some(start);
        while let Some(id) = next {
            if let Some(binding) = self.own(host, budget, id, name)? {
                return Ok(Some(binding));
            }
            next = self.outer(id)?;
        }
        Ok(None)
    }

    /// Look for a reusable spelling. Only an immediate read can consume the
    /// direct value of a matching local. Stop at object environments or
    /// when another probe would exceed the cost of staging the text.
    pub fn nearby_name(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: EnvironmentId,
        staging: usize,
        mut matches: impl FnMut(&mut Budget, StringId) -> Result<bool, Fault<E>>,
    ) -> Result<NameSource, Fault<E>> {
        if let Err(stop) = budget.poll(host) {
            return Err(stop.fault());
        }
        let fallback = budget.used(Resource::Fuel).saturating_add(staging);
        let mut next = Some(start);
        while let Some(id) = next {
            if budget.used(Resource::Fuel) >= fallback {
                break;
            }
            if let Err(stop) = budget.spend(host, Resource::Fuel, 1) {
                return Err(stop.fault());
            }
            // Select the head and follow the declarations in the same view.
            // Only the spelling comparison can return a host error.
            let slots = match self.slots.read() {
                Ok(slots) => slots,
                Err(error) => return Err(error.widen()),
            };
            let record = |index| Record::at(slots, self.position(index)?);
            let scope = if id == EnvironmentId::GLOBAL {
                &self.global
            } else {
                match record(id.index()).and_then(Record::scope) {
                    Ok(scope) => scope,
                    Err(error) => return Err(error.widen()),
                }
            };
            if matches!(scope.kind, ScopeKind::With(_)) {
                break;
            }
            let mut head = scope.head;
            while let Some(index) = head {
                if budget.used(Resource::Fuel) >= fallback {
                    return Ok(NameSource::Unknown);
                }
                if let Err(stop) = budget.spend(host, Resource::Fuel, 1) {
                    return Err(stop.fault());
                }
                let binding = match record(index.index()).and_then(Record::binding) {
                    Ok(binding) => binding,
                    Err(error) => return Err(error.widen()),
                };
                if !binding.belongs_to(id, index) {
                    return Err(Fault::InvalidState);
                }
                if !binding.deleted() && matches(budget, binding.name)? {
                    if let Err(stop) = budget.poll(host) {
                        return Err(stop.fault());
                    }
                    let mut name = NameOperand::spelling(binding.name);
                    if start == id {
                        name.local = self.visible(index, *binding).direct_value();
                    }
                    return Ok(NameSource::Declared(name));
                }
                head = binding.previous;
            }
            if scope.outer.is_none() && budget.used(Resource::Fuel) < fallback {
                return Ok(NameSource::Global {
                    realm: scope.realm,
                    fallback,
                });
            }
            next = scope.outer();
        }
        Ok(NameSource::Unknown)
    }

    /// `ResolvePrivateIdentifier` walks the captured class scopes. Private
    /// records never participate in ordinary name lookup or imports.
    pub fn resolve_private(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: EnvironmentId,
        name: StringId,
    ) -> Result<Option<PrivateId>, Fault<E>> {
        self.resolve_private_by(host, budget, start, |_, key| Ok(key == name))
    }

    /// Compare captured names to a verified operand without allocating
    /// text for it. The caller meters any work in the comparison.
    pub fn resolve_private_by(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        start: EnvironmentId,
        mut matches: impl FnMut(&mut Budget, StringId) -> Result<bool, Fault<E>>,
    ) -> Result<Option<PrivateId>, Fault<E>> {
        let mut next = Some(start);
        while let Some(id) = next {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            let scope = self.scope(id)?;
            if let ScopeKind::Class(head) = scope.kind
                && let Some(key) = self.find_private(self.len, id, Some(head), |prior| {
                    budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
                    if matches(budget, prior.name)? {
                        Ok::<_, Fault<E>>(PrivateSearch::Found)
                    } else {
                        Ok(PrivateSearch::Earlier)
                    }
                })?
            {
                return Ok(Some(key));
            }
            next = scope.outer();
        }
        Ok(None)
    }

    /// A class may use enclosing private names, but may define methods
    /// only for private identities declared in its own scope.
    pub fn check_private(&self, id: PrivateId) -> Result<(EnvironmentId, StringId), Fault<E>> {
        let key = self.private_name(self.len, id)?;
        Ok((key.owner, key.name))
    }

    fn private_name(&self, len: usize, id: PrivateId) -> Result<&PrivateName, Fault<E>> {
        let offset = Self::position_in(len, id.index())?;
        let Record::Private(key) = Record::at(self.slots.read()?, offset)? else {
            return Err(Fault::InvalidState);
        };
        Ok(key)
    }

    fn find_private<P>(
        &self,
        len: usize,
        owner: EnvironmentId,
        mut next: Option<PrivateId>,
        mut visit: impl FnMut(&PrivateName) -> Result<PrivateSearch, P>,
    ) -> Result<Option<PrivateId>, P>
    where
        P: From<Fault<E>>,
    {
        while let Some(id) = next {
            let prior = self.private_name(len, id)?;
            if prior.owner != owner {
                return Err(Fault::InvalidState.into());
            }
            match visit(prior)? {
                PrivateSearch::Found => return Ok(Some(id)),
                PrivateSearch::Absent => break,
                PrivateSearch::Earlier => next = prior.previous,
            }
        }
        Ok(None)
    }

    /// Declaration instantiation checks name conflicts before reaching this
    /// operation. Only direct bindings can be targets of imports.
    pub fn create(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
        kind: BindingKind,
    ) -> Result<BindingId, Fault<E>> {
        let mut declarations = self.declarations(id)?;
        let binding = declarations
            .stage_binding(host, budget, name, kind, None)?
            .ok_or(Fault::InvalidState)?;
        declarations.commit(host, budget)?;
        Ok(binding)
    }

    pub fn declarations(&mut self, id: EnvironmentId) -> Result<Declarations<'_, B, E>, Fault<E>> {
        self.declarations_through(id, self.len)
    }

    fn declarations_through(
        &mut self,
        id: EnvironmentId,
        len: usize,
    ) -> Result<Declarations<'_, B, E>, Fault<E>> {
        // A loop sibling stays outside the live prefix until its bindings commit.
        let scope = self.scope_in(len, id)?;
        let lexical = Chain {
            scope: id,
            head: scope.head,
            root: scope.root,
        };
        let private = match scope.kind {
            ScopeKind::Class(id) => Some(id),
            ScopeKind::With(_) => return Err(Fault::InvalidState),
            ScopeKind::Lexical
            | ScopeKind::Catch
            | ScopeKind::Function(_)
            | ScopeKind::Module(_) => None,
        };
        Ok(Declarations {
            lexical,
            private,
            variables: None,
            len,
            env: self,
        })
    }

    /// Eval always has a fresh lexical scope. Its variables can also
    /// target an enclosing scope in the current activation.
    pub fn eval_declarations(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        lexical: EnvironmentId,
        variable: EnvironmentId,
    ) -> Result<Declarations<'_, B, E>, Fault<E>> {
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
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            let current = self.scope(id)?;
            if current.kind.is_activation() {
                return Err(Fault::InvalidState);
            }
            id = current.outer().ok_or(Fault::InvalidState)?;
        }
        let mut batch = self.declarations(lexical)?;
        if variable != lexical {
            batch.variables = Some(batch.env.chain(variable)?);
        }
        Ok(batch)
    }

    /// The declarative part of a global destination is lexical. A local
    /// destination contains variables and is excluded from this search.
    pub fn eval_conflict(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        mut from: EnvironmentId,
        variable: EnvironmentId,
        name: StringId,
    ) -> Result<bool, Fault<E>> {
        while from != variable {
            let current = self.scope(from)?;
            if current.kind.is_activation() {
                return Err(Fault::InvalidState);
            }
            // §19.2.1.4 and B.3.4 skip catch parameters for declaration
            // conflicts. Ordinary identifier resolution still visits them.
            if matches!(current.kind, ScopeKind::Catch) {
                budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
            } else if self.own(host, budget, from, name)?.is_some() {
                return Ok(true);
            }
            from = current.outer().ok_or(Fault::InvalidState)?;
        }
        Ok(self.is_global(variable)? && self.own(host, budget, variable, name)?.is_some())
    }

    /// Link the initialized parameters of a sloppy function to freshly
    /// allocated arguments cells. The caller commits its heap batch only
    /// on success. No links escape on failure or cancellation.
    pub async fn map_arguments(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scope: EnvironmentId,
        mut linker: impl ParameterLink<E>,
    ) -> Result<(), Fault<E>> {
        self.slots.check_payer(budget)?;
        // Ordinary cancellation clears its borrowed prefix in Drop. If
        // the caller forgot the future, the prefix is still hidden. Clear
        // it before reusing the sole pending mapping, paying for recovery.
        if let Some(mapping) = self.mapping {
            let start = usize::try_from(mapping.scope.index()).map_err(|_| Fault::Overflow)?;
            let end = usize::try_from(mapping.last.index())
                .map_err(|_| Fault::Overflow)?
                .min(self.len);
            let slots = self.slots.write()?;
            for offset in start..end {
                budget.fuel(host, 1).await.map_err(Stop::fault)?;
                let slot = slots.get_mut(offset).ok_or(Fault::Capacity)?;
                slot.0.check_slot(offset)?;
                if let Record::Binding(id, binding) = &mut slot.0 {
                    mapping.undo(*id, binding);
                }
            }
            self.mapping = None;
        }
        let record = self.scope(scope)?;
        if !record.accepts_parameters() {
            return Err(Fault::InvalidState);
        }
        let Some(last) = record.head else {
            return budget.poll(host).map_err(Stop::fault);
        };
        // Every owned binding follows its scope. Keep one slice view so
        // cancellation, including dropping a parked future, can roll back.
        let start = usize::try_from(scope.index()).map_err(|_| Fault::Overflow)?;
        let end = usize::try_from(last.index()).map_err(|_| Fault::Overflow)?;
        let slots = self
            .slots
            .write()?
            .get_mut(start..end)
            .ok_or(Fault::Capacity)?;
        let mut batch = ParameterLinks {
            slots,
            mapping: &mut self.mapping,
            linked: 0,
        };
        let mut parameters = self.parameters;
        for (at, slot) in (0..batch.slots.len()).zip(batch.slots.iter_mut()) {
            budget.fuel(host, 1).await.map_err(Stop::fault)?;
            slot.0
                .check_slot(start.checked_add(at).ok_or(Fault::Overflow)?)?;
            if let Record::Binding(binding, b) = &mut slot.0
                && b.owner == scope
            {
                if b.shared().is_some() {
                    return Err(Fault::InvalidState);
                }
                if let Some(id) = linker.link(budget, b.name).await? {
                    if b.kind() != BindingKind::Mutable || b.value().is_none() {
                        return Err(Fault::InvalidState);
                    }
                    parameters = parameters.checked_add(1).ok_or(Fault::Overflow)?;
                    // A shared binding never reads or serializes its local
                    // value. Keeping it avoids a second, uninterruptible
                    // commit pass and lets rollback just remove the link.
                    batch.linked = at.checked_add(1).ok_or(Fault::Overflow)?;
                    *batch.mapping = Some(Mapping {
                        scope,
                        last: *binding,
                    });
                    b.source = BindingSource::Parameter(id);
                }
            }
        }
        budget.poll(host).map_err(Stop::fault)?;
        self.parameters = parameters;
        *batch.mapping = None;
        Ok(())
    }

    /// Compare against the heap's parameter count before accepting a
    /// restored realm. Each validated link must have a distinct cell.
    pub const fn parameter_count(&self) -> u32 {
        self.parameters
    }

    /// Mapped bindings read and write the heap's live parameter cell.
    pub fn parameter(&self, id: BindingId) -> Result<Option<ParameterId>, Fault<E>> {
        Ok(match Mapping::shared(self.mapping, id, self.binding(id)?) {
            Some(Shared::Parameter(parameter)) => Some(parameter),
            Some(Shared::Export(_)) | None => None,
        })
    }

    pub fn binding_kind(&self, id: BindingId) -> Result<BindingKind, Fault<E>> {
        Ok(self.binding(id)?.kind())
    }

    /// Only a direct module binding can own a live namespace cell.
    pub fn export(&self, id: BindingId) -> Result<Option<ExportId>, Fault<E>> {
        Ok(match self.binding(id)?.shared() {
            Some(Shared::Export(export)) => Some(export),
            Some(Shared::Parameter(_)) | None => None,
        })
    }

    /// Check a provisional heap cell's back-reference before publication.
    pub fn owns_export(&self, owner: u32, id: ExportId) -> Result<bool, Fault<E>> {
        let owner = BindingId(NonZeroU32::new(owner).ok_or(Fault::InvalidState)?);
        Ok(self.export(owner)? == Some(id))
    }

    /// The caller stages a heap cell with this binding's current value,
    /// then commits that batch immediately after this check succeeds.
    pub fn link_export(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: BindingId,
        export: ExportId,
    ) -> Result<(), Fault<E>> {
        self.slots.check_payer(budget)?;
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        let owner = self.binding(id)?.owner;
        if !self.scope(owner)?.accepts_exports() {
            return Err(Fault::InvalidState);
        }
        let binding = self.binding_mut(host, budget, id)?;
        if binding.owner != owner {
            return Err(Fault::InvalidState);
        }
        binding.link(Shared::Export(export))?;
        binding.value = BindingValue::Live(None);
        Ok(())
    }

    pub fn initialize(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: BindingId,
        value: Value,
    ) -> Result<(), Fault<E>> {
        let binding = self.binding_mut(host, budget, id)?;
        if binding.value().is_some()
            || binding.shared().is_some()
            || matches!(
                binding.kind(),
                BindingKind::Import(_) | BindingKind::EvalVar
            )
        {
            return Err(Fault::InvalidState);
        }
        binding.value = BindingValue::Live(Some(value));
        Ok(())
    }

    /// An uninitialized binding yields `None` and must produce a guest
    /// `ReferenceError` even in a `typeof` expression.
    pub fn get(&self, id: BindingId) -> Result<Option<Value>, Fault<E>> {
        let binding = self.binding(id)?;
        let (id, binding) = if let BindingKind::Import(target) = binding.kind() {
            (target, self.binding(target)?)
        } else {
            (id, binding)
        };
        if Mapping::shared(self.mapping, id, binding).is_some() || binding.deleted() {
            return Err(Fault::InvalidState);
        }
        Ok(binding.value())
    }

    pub fn set(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        id: BindingId,
        value: Value,
        strict: bool,
    ) -> Result<Assignment, Fault<E>> {
        let binding = self.binding_mut(host, budget, id)?;
        if binding.shared().is_some() || binding.deleted() {
            return Err(Fault::InvalidState);
        }
        // The indirect binding itself is initialized even when its target
        // still belongs to the temporal dead zone.
        if binding.value().is_none() && !matches!(binding.kind(), BindingKind::Import(_)) {
            return Ok(Assignment::Uninitialized);
        }
        Ok(match binding.kind() {
            BindingKind::Mutable | BindingKind::EvalVar => {
                binding.value = BindingValue::Live(Some(value));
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
        host: &impl Cancellation,
        budget: &mut Budget,
        id: BindingId,
    ) -> Result<bool, Fault<E>> {
        let binding = self.binding_mut(host, budget, id)?;
        if binding.kind() != BindingKind::EvalVar {
            return Ok(false);
        }
        if !binding.deleted() {
            binding.value = BindingValue::Deleted(None);
        }
        Ok(true)
    }

    /// Identity reserved for the next record. Link a new global to its
    /// intrinsic table before publishing either store.
    pub fn next_index(&self) -> Result<NonZeroU32, Fault<E>> {
        self.next_after(self.len)
    }

    fn next_after(&self, len: usize) -> Result<NonZeroU32, Fault<E>> {
        let len = len.checked_add(1).ok_or(Fault::Overflow)?;
        self.slots.require_live()?;
        if len > self.slots.storage.capacity() {
            return Err(Fault::Capacity);
        }
        NonZeroU32::try_from(u32::try_from(len).map_err(|_| Fault::Overflow)?)
            .map_err(|_| Fault::InvalidState)
    }

    fn stage(&mut self, scope: Scope) -> Result<(NonZeroU32, usize), Fault<E>> {
        let index = self.next_index()?;
        let len = usize::try_from(index.get()).map_err(|_| Fault::Overflow)?;
        let (_, slot) = self.append_view(self.len)?;
        slot.0 = Record::Scope(EnvironmentId(index.get()), scope);
        Ok((index, len))
    }

    /// A vacant or previously abandoned destination has no reliable ID.
    /// Check the last record of the borrowed prefix before extending it.
    fn append_view(
        &mut self,
        len: usize,
    ) -> Result<(&mut [EnvironmentSlot], &mut EnvironmentSlot), Fault<E>> {
        let (prior, next) = self
            .slots
            .write()?
            .split_at_mut_checked(len)
            .ok_or(Fault::Capacity)?;
        if let Some((last, rest)) = prior.split_last() {
            last.0.check_slot(rest.len())?;
        }
        Ok((prior, next.first_mut().ok_or(Fault::Capacity)?))
    }

    /// Environment zero is the primary global and has no arena slot.
    pub fn gc_len(&self) -> GcResult<usize> {
        self.slots.require_live()?;
        self.len.checked_add(1).ok_or(Fault::Overflow)
    }

    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult<EnvironmentTrace<'_, B, E>> {
        let key = gc.bind(Space::Environment, self.gc_len()?)?;
        gc.index(Space::Environment, 0)?;
        let slots = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        for (offset, slot) in slots.iter().enumerate() {
            gc.check()?;
            slot.0.check_slot(offset)?;
            if let Record::Scope(
                id,
                Scope {
                    kind: ScopeKind::Module(_),
                    ..
                },
            ) = slot.0
            {
                gc.index(Space::Environment, id.index())?;
            }
        }
        Ok(EnvironmentTrace { arena: self, key })
    }

    fn gc_record(record: &mut Record, gc: &mut Gc<'_>) -> GcResult {
        match record {
            Record::Scope(_, scope) => scope.gc(gc)?,
            Record::Binding(_, b) => {
                b.owner.gc(gc)?;
                b.name = gc.string(b.name)?;
                if let Some(id) = &mut b.previous {
                    id.gc(gc)?;
                }
                if let BindingValue::Live(Some(value)) = &mut b.value {
                    *value = gc.value(*value)?;
                }
                match &mut b.source {
                    BindingSource::Local(BindingKind::Import(id)) => id.gc(gc)?,
                    BindingSource::MutableExport(id) | BindingSource::ImmutableExport(id) => {
                        *id = ExportId::new(gc.index(Space::Heap, id.index())?)
                            .ok_or(Fault::InvalidState)?;
                    }
                    BindingSource::Parameter(id) => {
                        *id = ParameterId::new(gc.index(Space::Heap, id.index())?)
                            .ok_or(Fault::InvalidState)?;
                    }
                    BindingSource::Local(_) => {}
                }
            }
            Record::Private(key) => {
                key.owner.gc(gc)?;
                key.name = gc.string(key.name)?;
                key.largest = gc.string(StringId::new(key.largest))?.index();
                if let Some(previous) = &mut key.previous {
                    *previous = gc_private(gc, *previous)?;
                }
            }
            Record::Vacant => return Err(Fault::InvalidState),
        }
        Ok(())
    }

    fn relocate(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        self.slots.check_payer(budget)?;
        if let Some(owner) = self.module_heap {
            owner.payer().check(budget)?;
        }
        let slots = self.slots.storage.write_funded(gc.cancellation(), budget)?;
        let owner = self
            .module_heap
            .map(|owner| owner.relocate(gc))
            .transpose()?;
        let mut global = self.global;
        global.gc(gc)?;
        let mut len = 0;
        for id in 1..=u32::try_from(self.len).map_err(|_| Fault::Overflow)? {
            gc.check()?;
            let Some(target) = gc.mapped(Space::Environment, id)? else {
                continue;
            };
            let index = Self::position_in(self.len, id)?;
            let mut record = *Record::at(slots, index)?;
            Self::gc_record(&mut record, gc)?;
            match &mut record {
                Record::Scope(id, _) => *id = EnvironmentId(target),
                Record::Binding(id, _) => {
                    *id = BindingId(NonZeroU32::new(target).ok_or(Fault::InvalidState)?)
                }
                Record::Private(key) => {
                    key.id = PrivateId::new(target).ok_or(Fault::InvalidState)?
                }
                Record::Vacant => return Err(Fault::InvalidState),
            }
            record.check_slot(len)?;
            slots.get_mut(len).ok_or(Fault::Capacity)?.0 = record;
            self.slots.retired = true;
            len = usize::try_from(target).map_err(|_| Fault::Overflow)?;
        }
        self.gc_reindex(gc, budget, global, len)?;
        self.module_heap = owner;
        self.slots.retired = false;
        self.len = len;
        self.retain_scopes();
        Ok(())
    }

    /// Relocation changes the bits of name and program IDs. Replay
    /// insertions over the compacted prefix so lookups take the same
    /// paths and spend the same fuel as after a snapshot import.
    fn gc_reindex(
        &mut self,
        gc: &mut Gc<'_>,
        budget: &mut Budget,
        global: Scope,
        len: usize,
    ) -> GcResult {
        let mut replay = Replay {
            destination: &mut self.slots.storage,
            prefix: EnvironmentArena::<B, Infallible>::new(),
        };
        let prefix = &mut replay.prefix;
        prefix.global = global;
        prefix.global.head = None;
        prefix.global.root = None;
        core::mem::swap(replay.destination, &mut prefix.slots.storage);
        Self::gc_replay(gc, budget, prefix, len)?;
        match (&self.modules, &mut prefix.modules) {
            (Some(old), Some(new)) => new.owner = old.owner,
            (None, None) => {}
            _ => return Err(Fault::InvalidState),
        }
        if len == 0 {
            let bytes = core::mem::size_of_val(prefix.slots.read()?);
            let refund = budget.memory_refund(bytes)?;
            self.slots.retired = true;
            prefix.slots.storage = BoundTable::empty();
            refund.commit();
        }
        self.parameters = prefix.parameters;
        self.global = prefix.global;
        self.modules = prefix.modules.take();
        Ok(())
    }

    fn gc_replay(
        gc: &mut Gc<'_>,
        budget: &mut Budget,
        prefix: &mut EnvironmentArena<B, Infallible>,
        len: usize,
    ) -> GcResult {
        for index in 0..len {
            gc.check()?;
            match *Record::at(prefix.slots.read()?, index)? {
                Record::Scope(
                    _,
                    Scope {
                        kind: ScopeKind::Module(m),
                        ..
                    },
                ) => {
                    let scope = prefix.push_module(m.program, || gc.check())?;
                    if let Some(promise) = m.evaluation() {
                        let claim = prefix
                            .claim(gc.cancellation(), budget, scope, m.program, promise)?
                            .ok_or(Fault::InvalidState)?;
                        gc.check()?;
                        claim.publish();
                    }
                }
                Record::Scope(_, mut scope) => {
                    scope.head = None;
                    scope.root = None;
                    prefix.len = prefix.stage(scope)?.1;
                }
                Record::Binding(_, b) => {
                    let chain = prefix.chain(b.owner)?;
                    let position =
                        prefix.name_position(prefix.len, chain, b.name, || gc.check())?;
                    let mut batch = prefix.declarations(b.owner)?;
                    let id = batch.append(b.name, b.kind(), b.value(), position)?;
                    gc.check()?;
                    batch.commit(gc.cancellation(), budget)?;
                    if let Some(link) = b.shared() {
                        prefix
                            .binding_mut(gc.cancellation(), budget, id)?
                            .link(link)?;
                    }
                    if matches!(b.source, BindingSource::Parameter(_)) {
                        prefix.parameters =
                            prefix.parameters.checked_add(1).ok_or(Fault::Overflow)?;
                    }
                }
                Record::Private(_) => {
                    prefix.len = index.checked_add(1).ok_or(Fault::Overflow)?;
                }
                Record::Vacant => return Err(Fault::InvalidState),
            }
        }
        Ok(())
    }

    fn position<F>(&self, index: u32) -> Result<usize, Fault<F>> {
        Self::position_in(self.len, index)
    }

    fn position_in<F>(len: usize, index: u32) -> Result<usize, Fault<F>> {
        let offset = usize::try_from(index).map_err(|_| Fault::Overflow)?;
        if offset > len {
            return Err(Fault::InvalidState);
        }
        offset.checked_sub(1).ok_or(Fault::InvalidState)
    }

    fn record(&self, index: u32) -> Result<&Record, Fault<E>> {
        let offset = self.position(index)?;
        Record::at(self.slots.read()?, offset)
    }

    fn record_mut(&mut self, index: u32) -> Result<&mut Record, Fault<E>> {
        self.record_in_mut(self.len, index)
    }

    /// Keep the payer borrowed until the checked write completes.
    fn funded_record<'a>(
        &'a mut self,
        host: &impl Cancellation,
        budget: &'a mut Budget,
        index: u32,
    ) -> Result<&'a mut Record, Fault<E>> {
        let offset = self.position(index)?;
        let slots = self.slots.write_funded(host, budget)?;
        let record = &mut slots.get_mut(offset).ok_or(Fault::Capacity)?.0;
        record.check_slot(offset)?;
        Ok(record)
    }

    fn record_in_mut(&mut self, len: usize, index: u32) -> Result<&mut Record, Fault<E>> {
        let offset = Self::position_in(len, index)?;
        let slots = self.slots.write()?;
        let record = &mut slots.get_mut(offset).ok_or(Fault::Capacity)?.0;
        record.check_slot(offset)?;
        Ok(record)
    }

    fn scope(&self, id: EnvironmentId) -> Result<&Scope, Fault<E>> {
        self.scope_in(self.len, id)
    }

    fn scope_in(&self, len: usize, id: EnvironmentId) -> Result<&Scope, Fault<E>> {
        if id == EnvironmentId::GLOBAL {
            self.slots.require_live()?;
            return Ok(&self.global);
        }
        let offset = Self::position_in(len, id.index())?;
        Record::at(self.slots.read()?, offset)?.scope()
    }

    fn binding(&self, id: BindingId) -> Result<&Binding, Fault<E>> {
        self.record(id.index())?.binding()
    }

    fn visible(&self, id: BindingId, mut binding: Binding) -> Binding {
        if let Some(mapping) = self.mapping {
            mapping.undo(id, &mut binding);
        }
        binding
    }

    /// Match the live payer before borrowing a writable cell. The host can
    /// cancel while lending that view, before even a pending link is undone.
    fn binding_mut<'a>(
        &'a mut self,
        host: &impl Cancellation,
        budget: &'a mut Budget,
        id: BindingId,
    ) -> Result<&'a mut Binding, Fault<E>> {
        let mapping = self.mapping;
        let record = self.funded_record(host, budget, id.index())?;
        let Record::Binding(_, binding) = record else {
            return Err(Fault::InvalidState);
        };
        if let Some(mapping) = mapping {
            mapping.undo(id, binding);
        }
        Ok(binding)
    }
}

impl<B, E> EnvironmentArena<B, E>
where
    B: ScopeBuffer,
{
    /// Keep stable scope and binding IDs, but derive declaration list links
    /// from their owners on import.
    pub fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<E, W::Error>>
    where
        H: Host<Error = E>,
        W: Writer,
    {
        self.check_payer(out.budget())?;
        out.begin("environments")?;
        out.named_u32(
            "capacity",
            u32::try_from(self.slots.storage.capacity()).map_err(|_| Fault::Overflow)?,
        )?;
        out.named_u32(
            "count",
            u32::try_from(self.len).map_err(|_| Fault::Overflow)?,
        )?;
        let slots = self.slots.read()?;
        for (position, slot) in slots
            .get(..self.len)
            .ok_or(Fault::Capacity)?
            .iter()
            .enumerate()
        {
            slot.0.check_slot(position)?;
            out.begin("environment")?;
            match slot.0 {
                Record::Vacant => return Err(Fault::InvalidState.into()),
                Record::Scope(_, scope) => scope.write(out)?,
                Record::Private(key) => {
                    out.named_u8("kind", 9)?;
                    out.named_u32("owner", key.owner.index())?;
                    out.named_u32("name_id", key.name.index())?;
                }
                Record::Binding(id, binding) => self.visible(id, binding).write(out)?,
            }
            out.end()?;
        }
        out.end()
    }

    /// Check mapped bindings together so a function invocation can own
    /// indices of only one arguments object. The argument values and the
    /// visible 'arguments' binding may have changed independently.
    pub fn check_parameters<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        mut check: impl FnMut(
            &mut Decoder<'_, H, R>,
            ParameterBinding,
            Option<ObjectId>,
        ) -> Result<ObjectId, SnapshotError<E, R::Error>>,
    ) -> Result<(), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
    {
        if self.parameters == 0 {
            return Ok(());
        }
        let slots = self.slots.read()?;
        for (offset, slot) in slots
            .get(..self.len)
            .ok_or(Fault::Capacity)?
            .iter()
            .enumerate()
        {
            input.check()?;
            slot.0.check_slot(offset)?;
            let Record::Scope(
                _,
                Scope {
                    kind: ScopeKind::Function(FunctionScope { callee, .. }),
                    mut head,
                    ..
                },
            ) = slot.0
            else {
                continue;
            };
            let mut owner = None;
            while let Some(id) = head {
                input.check()?;
                let b = self.binding(id).map_err(SnapshotError::link)?;
                head = b.previous;
                if let Some(Shared::Parameter(id)) = Mapping::shared(self.mapping, id, b) {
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
    pub fn read_snapshot<H, R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> bool,
        is_constructor: impl Fn(ObjectId) -> bool,
    ) -> impl Future<Output = Result<Self, SnapshotError<E, R::Error>>>
    where
        H: Host<Error = E>
            + EnvironmentAccess<
                EnvironmentError = E,
                EnvironmentStorage: EnvironmentHost<EnvironmentBuffer = B>,
            >,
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
    pub fn read_mapped_snapshot<H, R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> bool,
        is_constructor: impl Fn(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<bool, SnapshotError<E, R::Error>>,
        valid_parameter: impl Fn(ParameterId) -> bool,
        valid_callee: impl Fn(EnvironmentId, ObjectId, &FunctionBinding) -> bool,
    ) -> impl Future<Output = Result<Self, SnapshotError<E, R::Error>>>
    where
        H: Host<Error = E>
            + EnvironmentAccess<
                EnvironmentError = E,
                EnvironmentStorage: EnvironmentHost<EnvironmentBuffer = B>,
            >,
        R: Reader,
    {
        let links = SnapshotLinks::new(
            move |value| Ok(valid_value(value)),
            move |link| match link {
                SnapshotLink::Parameter { id, .. } => Ok(valid_parameter(id)),
                SnapshotLink::Global { .. }
                | SnapshotLink::Export { .. }
                | SnapshotLink::PrivateName(_)
                | SnapshotLink::Module(_) => Ok(false),
            },
        );
        Self::read_scopes(
            host,
            budget,
            input,
            links,
            is_constructor,
            move |parent, id, binding| Ok(valid_callee(parent, id, binding)),
            |_, _, _, _, _| Err(SnapshotRecordError::Reference.into()),
        )
    }

    /// Check links with the caller's provisional programs and heap.
    pub fn read_linked_snapshot<H, R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> Result<bool, Fault<E>>,
        is_constructor: impl Fn(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<bool, SnapshotError<E, R::Error>>,
        valid_link: impl FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
        valid_callee: impl Fn(EnvironmentId, ObjectId, &FunctionBinding) -> Result<bool, Fault<E>>,
    ) -> impl Future<Output = Result<Self, SnapshotError<E, R::Error>>>
    where
        H: SecondaryRealmHost
            + Host<Error = E>
            + EnvironmentAccess<
                EnvironmentError = E,
                EnvironmentStorage: EnvironmentHost<EnvironmentBuffer = B>,
            >,
        R: Reader,
    {
        Self::read_scopes(
            host,
            budget,
            input,
            SnapshotLinks::new(valid_value, valid_link),
            is_constructor,
            valid_callee,
            move |env, budget, link, realm, scope| {
                SnapshotError::require_link(link(SnapshotLink::Global { realm, scope }))?;
                env.create_global(host, budget, realm)?;
                Ok(())
            },
        )
    }

    /// Only a linked restore can publish an authorized secondary root.
    /// Primary-only readers have no access to a secondary realm provider.
    async fn read_scopes<H, R, V, L>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        mut links: SnapshotLinks<V, L>,
        is_constructor: impl Fn(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<bool, SnapshotError<E, R::Error>>,
        valid_callee: impl Fn(EnvironmentId, ObjectId, &FunctionBinding) -> Result<bool, Fault<E>>,
        global: impl Fn(
            &mut Self,
            &mut Budget,
            &mut L,
            RealmId,
            NonZeroU32,
        ) -> Result<(), SnapshotError<E, R::Error>>,
    ) -> Result<Self, SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>
            + EnvironmentAccess<
                EnvironmentError = E,
                EnvironmentStorage: EnvironmentHost<EnvironmentBuffer = B>,
            >,
        R: Reader,
        V: Fn(Value) -> Result<bool, Fault<E>>,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
    {
        input.begin("environments")?;
        let (capacity, len) = Self::read_capacity(input, budget)?;
        let mut env = Self::new();
        if capacity == 0 {
            input.end()?;
            return Ok(env);
        }
        let (slots, mut guard) = pin!(BoundTable::reserve(host, budget, capacity, || {
            host.environment_provider().environment_buffer(capacity)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))?;
        env.slots.storage = slots;
        for _ in 0..len {
            input.begin("environment")?;
            match env.read_header(input, &links.valid_value)? {
                Header::Global(realm) => {
                    let scope = env.next_index()?;
                    global(&mut env, &mut guard, &mut links.valid_link, realm, scope)?;
                }
                Header::Scope(parent, prefix) => {
                    let kind = env.read_scope(
                        input,
                        parent,
                        prefix,
                        &links,
                        &is_constructor,
                        &valid_callee,
                    )?;
                    if let ScopeKind::Module(binding) = kind {
                        let scope = env.push_module(binding.program, || input.check())?;
                        if let Some(promise) = binding.evaluation() {
                            let claim = env
                                .claim(host, &mut guard, scope, binding.program, promise)?
                                .ok_or(SnapshotError::Invalid)?;
                            input.check()?;
                            claim.publish();
                        }
                        SnapshotError::require_link((links.valid_link)(SnapshotLink::Module(
                            binding,
                        )))?;
                    } else {
                        env.push_scope(host, &mut guard, parent, kind)?;
                    }
                }
                Header::Binding(record) => {
                    env.read_binding(host, &mut guard, input, record, &mut links)?;
                }
            }
            input.end()?;
        }
        input.end()?;
        guard.poll(host).map_err(Stop::fault)?;
        guard.keep();
        env.retain_scopes();
        Ok(env)
    }

    fn read_capacity<H, R>(
        input: &mut Decoder<'_, H, R>,
        budget: &Budget,
    ) -> Result<(usize, usize), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
    {
        let capacity =
            usize::try_from(input.named_u32("capacity")?).map_err(|_| SnapshotError::Invalid)?;
        let len = usize::try_from(input.named_u32("count")?).map_err(|_| SnapshotError::Invalid)?;
        if len > capacity {
            return Err(SnapshotError::Invalid);
        }
        input.require_remaining(len.checked_mul(6).ok_or(SnapshotError::Invalid)?)?;
        // Binding and scope IDs index the same ordered slots after restore.
        input.require_store::<EnvironmentSlot>(budget, capacity)?;
        Ok((capacity, len))
    }

    fn read_header<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        valid_value: impl Fn(Value) -> Result<bool, Fault<E>>,
    ) -> Result<Header, SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
    {
        let number = NonZeroU8::new(input.named_u8("kind")?);
        let owner = input.named_u32("owner")?;
        let prefix = match number {
            Some(number) => Prefix::Tagged(number),
            None if input.named_flag("scope_flag")? => Prefix::Receiver,
            None => Prefix::Lexical,
        };
        let tag = prefix.tag();
        if tag == 16 {
            let realm = RealmId::new(owner);
            if input.named_flag("reserved")? || realm == RealmId::PRIMARY {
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
        let name = StringId::new(input.named_u32("name_id")?);
        SnapshotError::require_link(valid_value(Value::String(name)))?;
        Ok(Header::Binding(BindingHeader { parent, name, tag }))
    }

    /// Resolve activation links in the unpublished table before appending the scope.
    fn read_scope<H, R, V, L>(
        &self,
        input: &mut Decoder<'_, H, R>,
        parent: EnvironmentId,
        prefix: Prefix,
        links: &SnapshotLinks<V, L>,
        is_constructor: impl Fn(
            &mut Decoder<'_, H, R>,
            ObjectId,
        ) -> Result<bool, SnapshotError<E, R::Error>>,
        valid_callee: impl Fn(EnvironmentId, ObjectId, &FunctionBinding) -> Result<bool, Fault<E>>,
    ) -> Result<ScopeKind, SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
        V: Fn(Value) -> Result<bool, Fault<E>>,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
    {
        let kind = ScopeKind::read(prefix, input, &links.valid_value, is_constructor)?;
        match kind {
            ScopeKind::Function(binding) => {
                SnapshotError::require_link(valid_callee(parent, binding.callee, &binding.view()))?;
            }
            ScopeKind::Module(binding) => {
                if parent != EnvironmentId::GLOBAL || !self.can_append_module(binding.program) {
                    return Err(SnapshotError::Invalid);
                }
            }
            ScopeKind::Lexical | ScopeKind::Catch | ScopeKind::Class(_) | ScopeKind::With(_) => {}
        }
        Ok(kind)
    }

    fn read_binding<H, R, V, L>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        record: BindingHeader,
        links: &mut SnapshotLinks<V, L>,
    ) -> Result<(), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
        V: Fn(Value) -> Result<bool, Fault<E>>,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
    {
        let pending = self.read_declaration(input, record, links)?;
        let mut batch = self.declarations(record.parent)?;
        batch.restore(record.name, &pending, input, &mut links.valid_link)?;
        batch.commit(host, budget)?;
        Ok(())
    }

    fn read_declaration<H, R, V, L>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        record: BindingHeader,
        links: &mut SnapshotLinks<V, L>,
    ) -> Result<PendingDeclaration, SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
        V: Fn(Value) -> Result<bool, Fault<E>>,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
    {
        let BindingHeader { parent, name, tag } = record;
        let kind = match tag {
            1 => BindingKind::Mutable,
            2 => BindingKind::Immutable,
            3 => BindingKind::FunctionName,
            4 => BindingKind::Import(BindingId(
                NonZeroU32::new(input.named_u32("import_id")?).ok_or(SnapshotError::Invalid)?,
            )),
            5 => BindingKind::EvalVar,
            6 => {
                let id = self.read_parameter(input, parent, links)?;
                return Ok(PendingDeclaration::Parameter(id));
            }
            9 => {
                SnapshotError::require_link((links.valid_link)(SnapshotLink::PrivateName(name)))?;
                return Ok(PendingDeclaration::Private);
            }
            11 | 12 => {
                if !self.scope(parent)?.accepts_exports() {
                    return Err(SnapshotError::Invalid);
                }
                let id =
                    ExportId::new(input.named_u32("shared_id")?).ok_or(SnapshotError::Invalid)?;
                return Ok(if tag == 11 {
                    PendingDeclaration::MutableExport(id)
                } else {
                    PendingDeclaration::ImmutableExport(id)
                });
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let value = if input.named_flag("initialized")? {
            let v = input.named_value("value")?;
            SnapshotError::require_link((links.valid_value)(v))?;
            Some(v)
        } else {
            None
        };
        Ok(PendingDeclaration::Local(kind, value))
    }

    fn read_parameter<H, R, V, L>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        parent: EnvironmentId,
        links: &mut SnapshotLinks<V, L>,
    ) -> Result<ParameterId, SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
    {
        let id = ParameterId::new(input.named_u32("shared_id")?).ok_or(SnapshotError::Invalid)?;
        let ScopeKind::Function(FunctionScope { callee, .. }) = self.scope(parent)?.kind else {
            return Err(SnapshotError::Invalid);
        };
        SnapshotError::require_link((links.valid_link)(SnapshotLink::Parameter { id, callee }))?;
        // A newly highest ID cannot have appeared earlier. For
        // reordered links, check all preceding bindings explicitly.
        if id.index() <= links.largest_parameter {
            let prior = self.slots.read()?;
            for (offset, slot) in prior
                .get(..self.len)
                .ok_or(Fault::Capacity)?
                .iter()
                .enumerate()
            {
                input.check()?;
                slot.0.check_slot(offset)?;
                if matches!(slot.0, Record::Binding(_,b) if b.shared() == Some(Shared::Parameter(id)))
                {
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

impl<B, E> Default for EnvironmentArena<B, E>
where
    B: ScopeBuffer,
{
    fn default() -> Self {
        Self::new()
    }
}

/// Lend the admitted payer through installation without releasing either
/// the environment or its heap choice. Dropping the link changes neither.
#[must_use]
pub struct ModuleLink<'a, E> {
    target: &'a mut Option<ScopeOwner>,
    budget: &'a mut Budget,
    heap: ModuleHeap,
    error: PhantomData<fn() -> E>,
}

impl<E> ModuleLink<'_, E> {
    pub const fn budget(&mut self) -> &mut Budget {
        self.budget
    }

    pub fn commit(self, owner: ScopeOwner) -> Result<(), Fault<E>> {
        self.budget.status()?;
        owner.payer().check(self.budget)?;
        if owner.heap() != self.heap {
            return Err(Fault::InvalidState);
        }
        self.target.get_or_insert(owner);
        Ok(())
    }
}

/// Stage one prologue's declarations before making any of them visible.
/// Only the batch counts the staged suffix. Forgetting the batch cannot
/// expose slots to arena lookups or the snapshot writer.
#[must_use]
pub struct Declarations<'a, B, E> {
    lexical: Chain,
    private: Option<PrivateId>,
    variables: Option<Chain>,
    len: usize,
    env: &'a mut EnvironmentArena<B, E>,
}

impl<B, E> Declarations<'_, B, E>
where
    B: ScopeBuffer,
{
    /// Class methods share one identity for each distinct spelling.
    /// Resolve the identity after committing this group.
    pub fn private(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<Option<()>, Fault<E>> {
        self.env.check_payer(budget)?;
        self.private_with(name, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    fn private_with<P>(
        &mut self,
        name: StringId,
        mut work: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<()>, P>
    where
        P: From<Fault<E>>,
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
        let mut largest = name.index();
        let duplicate = self
            .env
            .find_private(self.len, owner, self.private, |prior| {
                work()?;
                largest = largest.max(prior.largest);
                if name == prior.name {
                    Ok::<_, P>(PrivateSearch::Found)
                } else if name.index() > prior.largest {
                    Ok(PrivateSearch::Absent)
                } else {
                    Ok(PrivateSearch::Earlier)
                }
            })?;
        if duplicate.is_some() {
            return Ok(None);
        }
        let id = PrivateId::new(self.env.next_after(self.len)?.get()).ok_or(Fault::InvalidState)?;
        let len = usize::try_from(id.index()).map_err(|_| Fault::Overflow)?;
        let (_, slot) = self.env.append_view(self.len)?;
        slot.0 = Record::Private(PrivateName {
            id,
            owner,
            name,
            largest,
            previous: self.private,
        });
        self.len = len;
        self.private = Some(id);
        Ok(Some(()))
    }

    pub fn contains(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<E>> {
        Ok(matches!(
            self.env.name_position(self.len, self.lexical, name, || {
                budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
            })?,
            NamePosition::Present(_)
        ))
    }

    /// A sloppy eval variable cannot pass a same-named lexical binding.
    /// For a global destination its declarative part is also lexical.
    pub fn variable_conflict(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<E>> {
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

    /// Report duplicates without issuing a binding identity for a reusable slot.
    pub fn create(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
    ) -> Result<Option<()>, Fault<E>> {
        Ok(self
            .stage_binding(host, budget, name, kind, value)?
            .map(|_| ()))
    }

    fn stage_binding(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
    ) -> Result<Option<BindingId>, Fault<E>> {
        self.env.check_payer(budget)?;
        if kind == BindingKind::EvalVar && value.is_none() {
            return Err(Fault::InvalidState);
        }
        self.create_with(name, kind, value, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    fn create_with<P>(
        &mut self,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
        work: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<BindingId>, P>
    where
        P: From<Fault<E>>,
    {
        let chain = self.chain(kind);
        if kind != BindingKind::Mutable && matches!(self.env.kind(chain.scope)?, ScopeKind::Catch) {
            return Err(Fault::InvalidState.into());
        }
        if kind == BindingKind::EvalVar && self.env.is_global(chain.scope)? {
            return Err(Fault::InvalidState.into());
        }
        let position = self.env.name_position(self.len, chain, name, work)?;
        if matches!(position, NamePosition::Present(_)) {
            return Ok(None);
        }
        if let BindingKind::Import(target) = kind
            && (value.is_some()
                || self.env.parameter(target)?.is_some()
                || matches!(
                    self.env.binding(target)?.kind(),
                    BindingKind::Import(_) | BindingKind::EvalVar
                ))
        {
            return Err(Fault::InvalidState.into());
        }
        Ok(Some(self.append(name, kind, value, position)?))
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
        position: NamePosition,
    ) -> Result<BindingId, Fault<E>> {
        let mut chain = self.chain(kind);
        let id = BindingId(self.env.next_after(self.len)?);
        let len = usize::try_from(id.index()).map_err(|_| Fault::Overflow)?;
        let (prior, cell) = self.env.append_view(self.len)?;
        match position {
            NamePosition::First => chain.root = Some(id),
            NamePosition::Present(_) => return Err(Fault::InvalidState),
            NamePosition::Vacant(parent, _) | NamePosition::Deleted(parent) => {
                let offset = usize::try_from(parent.index())
                    .map_err(|_| Fault::Overflow)?
                    .checked_sub(1)
                    .ok_or(Fault::InvalidState)?;
                let Record::Binding(found, owner) =
                    &mut prior.get_mut(offset).ok_or(Fault::Capacity)?.0
                else {
                    return Err(Fault::InvalidState);
                };
                if *found != parent || !owner.belongs_to(chain.scope, parent) {
                    return Err(Fault::InvalidState);
                }
                let link = if let NamePosition::Vacant(_, side) = position {
                    owner.children.get_mut(side).ok_or(Fault::InvalidState)?
                } else {
                    let BindingValue::Deleted(link) = &mut owner.value else {
                        return Err(Fault::InvalidState);
                    };
                    link
                };
                *link = Some(id);
            }
        }
        cell.0 = Record::Binding(
            id,
            Binding {
                children: [None; 2],
                is_replacement: matches!(position, NamePosition::Deleted(_)),
                owner: chain.scope,
                source: BindingSource::Local(kind),
                previous: chain.head,
                name,
                value: if kind == BindingKind::EvalVar && value.is_none() {
                    BindingValue::Deleted(None)
                } else {
                    BindingValue::Live(value)
                },
            },
        );
        self.len = len;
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
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
        copy: bool,
    ) -> Result<(), Fault<E>> {
        self.env.check_payer(budget)?;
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

    fn restore<H, R, L>(
        &mut self,
        name: StringId,
        pending: &PendingDeclaration,
        input: &mut Decoder<'_, H, R>,
        valid_link: &mut L,
    ) -> Result<(), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
    {
        let (kind, value, shared) = match *pending {
            PendingDeclaration::Private => {
                Self::inserted(self.private_with(name, || input.check()))?;
                return Ok(());
            }
            PendingDeclaration::Local(kind, value) => (kind, value, None),
            PendingDeclaration::Parameter(id) => {
                (BindingKind::Mutable, None, Some(Shared::Parameter(id)))
            }
            PendingDeclaration::MutableExport(id) => {
                (BindingKind::Mutable, None, Some(Shared::Export(id)))
            }
            PendingDeclaration::ImmutableExport(id) => {
                (BindingKind::Immutable, None, Some(Shared::Export(id)))
            }
        };
        let owner = Self::inserted(self.create_with(name, kind, value, || input.check()))?;
        if let Some(cell) = shared {
            if let Shared::Export(id) = cell {
                SnapshotError::require_link(valid_link(SnapshotLink::Export { owner, id }))?;
            }
            let Record::Binding(_, binding) = self.env.record_in_mut(self.len, owner.index())?
            else {
                return Err(Fault::InvalidState.into());
            };
            binding.link(cell)?;
        }
        Ok(())
    }

    /// Each snapshot record must insert a distinct private or ordinary name.
    fn inserted<T, C>(
        result: Result<Option<T>, SnapshotError<E, C>>,
    ) -> Result<T, SnapshotError<E, C>> {
        match result {
            Ok(Some(id)) => Ok(id),
            Ok(None) | Err(SnapshotError::Fault(Fault::InvalidState)) => {
                Err(SnapshotError::Invalid)
            }
            Err(error) => Err(error),
        }
    }

    pub fn commit(self, host: &impl Cancellation, budget: &mut Budget) -> Result<(), Fault<E>> {
        self.commit_with(host, budget, |_| Ok(()))
    }

    /// Obtain the final mutable host view before committing related data.
    /// The publisher must check cancellation after acquiring its own
    /// views. Installing the chain head then needs no further host call.
    pub fn commit_with(
        self,
        host: &impl Cancellation,
        budget: &mut Budget,
        publish: impl FnOnce(&mut Budget) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        self.env.check_payer(budget)?;
        let publish = |budget: &mut Budget| {
            budget.poll(host).map_err(Stop::fault)?;
            publish(budget)
        };
        let scope = if self.lexical.scope == EnvironmentId::GLOBAL {
            &mut self.env.global
        } else if let Some(vars) = self.variables
            && vars.scope != EnvironmentId::GLOBAL
        {
            let a = self.env.position(self.lexical.scope.index())?;
            let b = self.env.position(vars.scope.index())?;
            let slots = self.env.slots.write_funded(host, budget)?;
            let [left, right] = slots
                .get_disjoint_mut([a, b])
                .map_err(|_| Fault::Capacity)?;
            let (Record::Scope(lexical_id, lexical), Record::Scope(variable_id, variable)) =
                (&mut left.0, &mut right.0)
            else {
                return Err(Fault::InvalidState);
            };
            if *lexical_id != self.lexical.scope || *variable_id != vars.scope {
                return Err(Fault::InvalidState);
            }
            publish(budget)?;
            lexical.head = self.lexical.head;
            lexical.root = self.lexical.root;
            variable.head = vars.head;
            variable.root = vars.root;
            self.env.len = self.len;
            return Ok(());
        } else {
            let at = EnvironmentArena::<B, E>::position_in(self.len, self.lexical.scope.index())?;
            let slots = self.env.slots.write_funded(host, budget)?;
            let record = &mut slots.get_mut(at).ok_or(Fault::Capacity)?.0;
            record.check_slot(at)?;
            let Record::Scope(_, scope) = record else {
                return Err(Fault::InvalidState);
            };
            scope
        };
        publish(budget)?;
        scope.head = self.lexical.head;
        scope.root = self.lexical.root;
        if let Some(key) = self.private {
            scope.kind = ScopeKind::Class(key);
        }
        self.env.len = self.len;
        Ok(())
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

/// Unlike module receiver lookups, saved function scopes always have a callee.
#[derive(Clone, Copy)]
pub struct FunctionScope {
    callee: ObjectId,
    receiver: Receiver,
}

#[derive(Clone, Copy)]
enum Receiver {
    Bound {
        this: Value,
        new_target: Option<ObjectId>,
    },
    Derived(ObjectId),
}

impl FunctionScope {
    /// Finish a saved call after decoding its callee and optional receiver.
    /// An unbound constructor always has a target and omits the presence flag.
    fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
        callee: ObjectId,
        this: Option<Value>,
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
        if let Some(value) = this {
            SnapshotError::require_link(valid_value(value))?;
        }
        let receiver = if let Some(this) = this
            && !input.named_flag("has_new_target")?
        {
            Receiver::Bound {
                this,
                new_target: None,
            }
        } else {
            let target = ObjectId::new(input.named_u32("new_target_id")?);
            SnapshotError::require_link(valid_value(Value::Object(target)))?;
            if !is_constructor(input, target)? {
                return Err(SnapshotRecordError::Reference.into());
            }
            match this {
                Some(this) => Receiver::Bound {
                    this,
                    new_target: Some(target),
                },
                None => Receiver::Derived(target),
            }
        };
        Ok(Self { callee, receiver })
    }

    /// Constructors and calls both own the arguments captured in this scope.
    pub const fn callee(self) -> ObjectId {
        self.callee
    }

    /// Identify a non-constructing call for tail calls and suspended activation restore.
    pub const fn plain_callee(self) -> Option<ObjectId> {
        match self.receiver {
            Receiver::Bound {
                new_target: None, ..
            } => Some(self.callee),
            Receiver::Bound {
                new_target: Some(_),
                ..
            }
            | Receiver::Derived(_) => None,
        }
    }

    const fn view(self) -> FunctionBinding {
        let (this, new_target) = match self.receiver {
            Receiver::Bound { this, new_target } => (Some(this), new_target),
            Receiver::Derived(target) => (None, Some(target)),
        };
        FunctionBinding {
            this,
            new_target,
            callee: Some(self.callee),
        }
    }

    fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
        parent: EnvironmentId,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let tag = match self.receiver {
            Receiver::Bound { .. } => 7,
            Receiver::Derived(_) => 10,
        };
        out.named_u8("kind", tag)?;
        out.named_u32("owner", parent.index())?;
        out.named_u32("object_id", self.callee.index())?;
        let target = match self.receiver {
            Receiver::Bound { this, new_target } => {
                out.named_value("receiver", this)?;
                out.named_flag("has_new_target", new_target.is_some())?;
                new_target
            }
            Receiver::Derived(target) => Some(target),
        };
        if let Some(target) = target {
            return out.named_u32("new_target_id", target.index());
        }
        Ok(())
    }
}

struct ParameterLinks<'a> {
    slots: &'a mut [EnvironmentSlot],
    mapping: &'a mut Option<Mapping>,
    linked: usize,
}

impl Drop for ParameterLinks<'_> {
    fn drop(&mut self) {
        let Some(mapping) = self.mapping.take() else {
            return;
        };
        for slot in self.slots.iter_mut().take(self.linked) {
            if let Record::Binding(id, binding) = &mut slot.0 {
                mapping.undo(*id, binding);
            }
        }
    }
}

/// A visited prefix cannot contain a previously committed parameter
/// for this scope: the mapper stops before crossing any shared binding.
#[derive(Clone, Copy)]
struct Mapping {
    scope: EnvironmentId,
    last: BindingId,
}

impl Mapping {
    fn shared(mapping: Option<Self>, id: BindingId, binding: &Binding) -> Option<Shared> {
        let shared = binding.shared()?;
        if mapping.is_some_and(|m| m.hides(id, binding)) {
            return None;
        }
        Some(shared)
    }

    fn hides(self, id: BindingId, binding: &Binding) -> bool {
        id.index() <= self.last.index()
            && binding.owner == self.scope
            && matches!(binding.source, BindingSource::Parameter(_))
    }

    fn undo(self, id: BindingId, binding: &mut Binding) {
        if self.hides(id, binding) {
            binding.source = BindingSource::Local(BindingKind::Mutable);
        }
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
}

impl<V, L> SnapshotLinks<V, L> {
    const fn new(valid_value: V, valid_link: L) -> Self {
        Self {
            valid_value,
            valid_link,
            largest_parameter: 0,
        }
    }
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

/// A decoded declaration in an unpublished environment. Shared cells
/// are represented by their original ID alone.
enum PendingDeclaration {
    Private,
    Local(BindingKind, Option<Value>),
    Parameter(ParameterId),
    MutableExport(ExportId),
    ImmutableExport(ExportId),
}

/// The retained source identity and optional top-level Promise of one
/// module instance. Neither conveys a loader grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleBinding {
    program: u32,
    evaluation: Option<Evaluation>,
    children: [Option<NonZeroU32>; 2],
}

impl ModuleBinding {
    const fn new(program: u32, evaluation: Option<ObjectId>) -> Self {
        Self {
            program,
            evaluation: match evaluation {
                None => None,
                Some(id) => Some(Evaluation::new(id)),
            },
            children: [None; 2],
        }
    }

    pub const fn program(self) -> u32 {
        self.program
    }

    pub const fn evaluation(self) -> Option<ObjectId> {
        match self.evaluation {
            None => None,
            Some(result) => Some(result.id),
        }
    }
}

/// A module with no deferred result still needs a top-level capability.
/// Consume this selection once, before creating its resolving callbacks.
pub struct EvaluationTarget {
    results: ResultSlots,
    payer: Account,
    scope: EnvironmentId,
    program: CodeId,
    promise: Option<ObjectId>,
}

impl EvaluationTarget {
    pub fn check<E>(
        &self,
        budget: &Budget,
        results: CurrentResults<'_>,
        scope: EnvironmentId,
        program: CodeId,
    ) -> Result<(), Fault<E>> {
        if self.scope != scope || self.program != program {
            return Err(Fault::InvalidState);
        }
        self.check_results(budget, results)
    }

    pub fn into_promise<E>(
        self,
        budget: &Budget,
        results: CurrentResults<'_>,
    ) -> Result<Option<ObjectId>, Fault<E>> {
        self.check_results(budget, results)?;
        Ok(self.promise)
    }

    fn check_results<E>(
        &self,
        budget: &Budget,
        results: CurrentResults<'_>,
    ) -> Result<(), Fault<E>> {
        self.payer.check(budget)?;
        if !results.accepts(self.results) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

/// A second trie in module scopes indexes evaluation owners independently
/// of program order. No other lexical record is visited during admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Evaluation {
    id: ObjectId,
    children: [Option<NonZeroU32>; 2],
}

impl Evaluation {
    const fn new(id: ObjectId) -> Self {
        Self {
            id,
            children: [None; 2],
        }
    }
}

/// Both vacant destinations come from the same exclusive arena view.
struct Claim<'a> {
    link: &'a mut Option<NonZeroU32>,
    scope: NonZeroU32,
    result: &'a mut Option<Evaluation>,
    promise: ObjectId,
}

impl Claim<'_> {
    const fn publish(self) {
        *self.link = Some(self.scope);
        *self.result = Some(Evaluation::new(self.promise));
    }
}

/// Rebuild the owner with the module index on restore.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ModuleScopes(Identity);

/// A nonempty search trie always records its last published program.
struct ModuleIndex {
    owner: ModuleScopes,
    results: Option<NonZeroU32>,
    root: NonZeroU32,
    last: u32,
}

#[derive(Clone, Copy)]
enum Search {
    Program(u32),
    Result(ObjectId),
}

enum ModulePosition {
    Root,
    Vacant {
        root: NonZeroU32,
        parent: NonZeroU32,
        side: usize,
    },
    Present(EnvironmentId, ModuleBinding),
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

    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        self.0 = gc.index(Space::Environment, self.0)?;
        Ok(())
    }
}

/// Scope coordinates from the outgoing frame. Only the live arena can
/// establish that these still describe a private, contiguous chain.
#[derive(Clone, Copy)]
pub struct TailScopes {
    pub base: EnvironmentId,
    pub current: EnvironmentId,
    pub depth: u32,
}

impl TailScopes {
    /// Inspect the very view in which the incoming base will be moved.
    /// An abandoned sibling, indirect cell or nonlocal declaration keeps
    /// the suffix alive. The scan needs no auxiliary stack or lookup.
    fn owns_suffix(
        self,
        host: &impl Cancellation,
        budget: &mut Budget,
        caller: &Scope,
        locals: &[EnvironmentSlot],
        mapping: Option<Mapping>,
    ) -> Result<bool, Stop> {
        let mut owner = self.base;
        let mut depth = 0u32;
        let mut head = caller.head;
        let mut previous = None;
        let mut index = NonZeroU32::new(self.base.index()).ok_or(Stop::InvalidState)?;
        for slot in locals {
            budget.spend(host, Resource::Fuel, 1)?;
            index = index.checked_add(1).ok_or(Stop::Overflow)?;
            match &slot.0 {
                Record::Scope(found, scope) => {
                    if found.index() != index.get()
                        || !matches!(scope.kind, ScopeKind::Lexical | ScopeKind::Catch)
                        || scope.outer() != Some(owner)
                        || scope.realm != caller.realm
                        || head != previous
                    {
                        return Ok(false);
                    }
                    owner = EnvironmentId(index.get());
                    head = scope.head;
                    previous = None;
                    depth = depth.checked_add(1).ok_or(Stop::Overflow)?;
                }
                Record::Binding(found, binding) => {
                    if found.index() != index.get()
                        || binding.owner != owner
                        || !matches!(
                            binding.kind(),
                            BindingKind::Mutable | BindingKind::Immutable
                        )
                        || Mapping::shared(mapping, *found, binding).is_some()
                        || binding.previous != previous
                    {
                        return Ok(false);
                    }
                    previous = Some(BindingId(index));
                }
                Record::Private(_) | Record::Vacant => return Ok(false),
            }
        }
        Ok(owner == self.current && depth == self.depth && head == previous)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindingId(NonZeroU32);

impl BindingId {
    pub const fn index(self) -> u32 {
        self.0.get()
    }

    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        self.0 = NonZeroU32::new(gc.index(Space::Environment, self.index())?)
            .ok_or(Fault::InvalidState)?;
        Ok(())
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

/// A spelling can carry the value read from a direct local declaration.
/// It never grants access to a binding or stands in for a saved reference.
pub struct NameOperand {
    name: StringId,
    local: Option<Value>,
}

impl NameOperand {
    pub const fn spelling(name: StringId) -> Self {
        Self { name, local: None }
    }

    pub const fn name(&self) -> StringId {
        self.name
    }

    pub const fn into_local(self) -> Option<Value> {
        self.local
    }
}

pub enum NameSource {
    Declared(NameOperand),
    Global { realm: RealmId, fallback: usize },
    Unknown,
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
    base: NonZeroU32,
    heap_slots: u32,
}

impl EnvironmentSlot {
    const fn module(&self) -> Option<ModuleBinding> {
        if let Record::Scope(
            _,
            Scope {
                kind: ScopeKind::Module(binding),
                ..
            },
        ) = self.0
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
    Scope(EnvironmentId, Scope),
    Binding(BindingId, Binding),
    Private(PrivateName),
}

impl Record {
    /// Host views can shift between calls. Check the identity in the
    /// borrowed record before reading or updating it through an arena ID.
    fn check_slot<E>(&self, offset: usize) -> Result<(), Fault<E>> {
        let index = match self {
            Self::Scope(id, _) => id.index(),
            Self::Binding(id, _) => id.index(),
            Self::Private(key) => key.id.index(),
            Self::Vacant => return Err(Fault::InvalidState),
        };
        if usize::try_from(index).ok().and_then(|id| id.checked_sub(1)) != Some(offset) {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn at<E>(slots: &[EnvironmentSlot], offset: usize) -> Result<&Self, Fault<E>> {
        let record = &slots.get(offset).ok_or(Fault::Capacity)?.0;
        record.check_slot(offset)?;
        Ok(record)
    }

    const fn scope<E>(&self) -> Result<&Scope, Fault<E>> {
        let Self::Scope(_, scope) = self else {
            return Err(Fault::InvalidState);
        };
        Ok(scope)
    }

    const fn binding<E>(&self) -> Result<&Binding, Fault<E>> {
        let Self::Binding(_, binding) = self else {
            return Err(Fault::InvalidState);
        };
        Ok(binding)
    }
}

/// Private declarations are immutable. Track the largest string ID in
/// each prefix so appending fresh names need not rescan the class. Import
/// derives this bound again from the checked declarations.
#[derive(Clone, Copy)]
struct PrivateName {
    id: PrivateId,
    owner: EnvironmentId,
    name: StringId,
    largest: u32,
    previous: Option<PrivateId>,
}

enum PrivateSearch {
    Found,
    Absent,
    Earlier,
}

#[derive(Clone, Copy)]
struct Scope {
    realm: RealmId,
    kind: ScopeKind,
    // Store parent + 1 so the global scope (ID zero) and no parent
    // both fit alongside the index root without growing arena slots.
    outer: Option<NonZeroU32>,
    head: Option<BindingId>,
    root: Option<BindingId>,
}

impl Scope {
    const fn outer(self) -> Option<EnvironmentId> {
        match self.outer {
            Some(parent) => Some(EnvironmentId(parent.get().saturating_sub(1))),
            None => None,
        }
    }

    fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        if self.realm != RealmId::PRIMARY {
            self.realm = RealmId::new(gc.index(Space::Heap, self.realm.index())?);
        }
        if let Some(mut id) = self.outer() {
            id.gc(gc)?;
            self.outer = Some(
                id.index()
                    .checked_add(1)
                    .and_then(NonZeroU32::new)
                    .ok_or(Fault::Overflow)?,
            );
        }
        if let Some(id) = &mut self.head {
            id.gc(gc)?;
        }
        match &mut self.kind {
            ScopeKind::Lexical | ScopeKind::Catch => {}
            ScopeKind::Module(module) => {
                module.program = gc.index(Space::Program, module.program)?;
                if let Some(result) = &mut module.evaluation {
                    result.id = gc.object(result.id)?;
                }
            }
            ScopeKind::Class(id) => *id = gc_private(gc, *id)?,
            ScopeKind::With(id) => *id = gc.object(*id)?,
            ScopeKind::Function(f) => {
                f.callee = gc.object(f.callee)?;
                match &mut f.receiver {
                    Receiver::Bound { this, new_target } => {
                        *this = gc.value(*this)?;
                        if let Some(id) = new_target {
                            *id = gc.object(*id)?;
                        }
                    }
                    Receiver::Derived(id) => *id = gc.object(*id)?,
                }
            }
        }
        Ok(())
    }

    const fn plain_call(&self) -> bool {
        matches!(self.kind, ScopeKind::Lexical)
            || matches!(self.kind, ScopeKind::Function(binding) if binding.plain_callee().is_some())
    }

    const fn accepts_exports(self) -> bool {
        matches!(self.kind, ScopeKind::Module(_))
    }

    const fn accepts_parameters(self) -> bool {
        matches!(self.kind, ScopeKind::Function(_))
    }
    fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let Some(outer) = self.outer() else {
            if self.realm == RealmId::PRIMARY || !matches!(self.kind, ScopeKind::Lexical) {
                return Err(Fault::InvalidState.into());
            }
            out.named_u8("kind", 16)?;
            out.named_u32("owner", self.realm.index())?;
            return out.named_flag("reserved", false);
        };
        let parent = outer.index();
        match self.kind {
            ScopeKind::Lexical | ScopeKind::Class(_) | ScopeKind::Catch => {
                out.named_u8(
                    "kind",
                    if matches!(self.kind, ScopeKind::Catch) {
                        17
                    } else {
                        0
                    },
                )?;
                out.named_u32("owner", parent)?;
                out.named_flag("scope_flag", false)
            }
            ScopeKind::Module(ModuleBinding {
                program,
                evaluation,
                ..
            }) => {
                out.named_u8("kind", 0)?;
                out.named_u32("owner", parent)?;
                out.named_flag("scope_flag", true)?;
                out.named_u32("program", program)?;
                out.named_flag("has_evaluation", evaluation.is_some())?;
                if let Some(result) = evaluation {
                    out.named_u32("evaluation", result.id.index())?;
                }
                Ok(())
            }
            ScopeKind::Function(binding) => binding.write(out, outer),
            ScopeKind::With(id) => {
                out.named_u8("kind", 8)?;
                out.named_u32("owner", parent)?;
                out.named_u32("object_id", id.index())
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
    Function(FunctionScope),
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
            17 if !input.named_flag("scope_flag")? => return Ok(Self::Catch),
            0 if prefix == Prefix::Lexical => return Ok(Self::Lexical),
            0 => {
                let program = input.named_u32("program")?;
                let evaluation = if input.named_flag("has_evaluation")? {
                    Some(ObjectId::new(input.named_u32("evaluation")?))
                } else {
                    None
                };
                return Ok(Self::Module(ModuleBinding::new(program, evaluation)));
            }
            7 | 8 | 10 => {
                let id = ObjectId::new(input.named_u32("object_id")?);
                SnapshotError::require_link(valid_value(Value::Object(id)))?;
                if tag == 8 {
                    return Ok(Self::With(id));
                }
                id
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let this = if tag == 10 {
            None
        } else {
            Some(input.named_value("receiver")?)
        };
        let binding = FunctionScope::read(input, callee, this, valid_value, is_constructor)?;
        Ok(Self::Function(binding))
    }
}

#[derive(Clone, Copy)]
struct Binding {
    owner: EnvironmentId,
    // Derived on insertion, including when cloning or reading a snapshot.
    children: [Option<BindingId>; 2],
    is_replacement: bool,
    source: BindingSource,
    previous: Option<BindingId>,
    name: StringId,
    value: BindingValue,
}

#[derive(Clone, Copy)]
enum BindingValue {
    Live(Option<Value>),
    Deleted(Option<BindingId>),
}

/// Only direct mutable parameters can be mapped. Exports retain their
/// declared mutability. One tag leaves room for the slot identity.
#[derive(Clone, Copy)]
enum BindingSource {
    Local(BindingKind),
    Parameter(ParameterId),
    MutableExport(ExportId),
    ImmutableExport(ExportId),
}

impl Binding {
    const fn kind(&self) -> BindingKind {
        match self.source {
            BindingSource::Local(kind) => kind,
            BindingSource::Parameter(_) | BindingSource::MutableExport(_) => BindingKind::Mutable,
            BindingSource::ImmutableExport(_) => BindingKind::Immutable,
        }
    }

    const fn shared(&self) -> Option<Shared> {
        match self.source {
            BindingSource::Local(_) => None,
            BindingSource::Parameter(id) => Some(Shared::Parameter(id)),
            BindingSource::MutableExport(id) | BindingSource::ImmutableExport(id) => {
                Some(Shared::Export(id))
            }
        }
    }

    const fn link<E>(&mut self, cell: Shared) -> Result<(), Fault<E>> {
        self.source = match (self.source, cell) {
            (BindingSource::Local(BindingKind::Mutable), Shared::Parameter(id)) => {
                BindingSource::Parameter(id)
            }
            (BindingSource::Local(BindingKind::Mutable), Shared::Export(id)) => {
                BindingSource::MutableExport(id)
            }
            (BindingSource::Local(BindingKind::Immutable), Shared::Export(id)) => {
                BindingSource::ImmutableExport(id)
            }
            _ => return Err(Fault::InvalidState),
        };
        Ok(())
    }

    const fn value(&self) -> Option<Value> {
        match self.value {
            BindingValue::Live(value) => value,
            BindingValue::Deleted(_) => None,
        }
    }

    /// Mapped parameters, live exports and imports read another cell.
    /// An uninitialized declaration has no direct value to return.
    const fn direct_value(&self) -> Option<Value> {
        if self.shared().is_some() {
            return None;
        }
        match self.kind() {
            BindingKind::Import(_) => None,
            BindingKind::Mutable
            | BindingKind::Immutable
            | BindingKind::FunctionName
            | BindingKind::EvalVar => self.value(),
        }
    }

    fn belongs_to(&self, scope: EnvironmentId, id: BindingId) -> bool {
        self.owner == scope
            && scope.index() < id.index()
            && self
                .previous
                .is_none_or(|prior| scope.index() < prior.index() && prior.index() < id.index())
    }

    const fn deleted(&self) -> bool {
        matches!(self.value, BindingValue::Deleted(_))
    }

    fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let (tag, shared) = match self.source {
            BindingSource::Parameter(id) => (6, Some(id.index())),
            BindingSource::MutableExport(id) => (11, Some(id.index())),
            BindingSource::ImmutableExport(id) => (12, Some(id.index())),
            BindingSource::Local(kind) => {
                let tag = match kind {
                    BindingKind::Mutable => 1,
                    BindingKind::Immutable => 2,
                    BindingKind::FunctionName => 3,
                    BindingKind::Import(_) => 4,
                    BindingKind::EvalVar => 5,
                };
                (tag, None)
            }
        };
        out.named_u8("kind", tag)?;
        out.named_u32("owner", self.owner.index())?;
        out.named_u32("name_id", self.name.index())?;
        if let Some(index) = shared {
            return out.named_u32("shared_id", index);
        }
        if let BindingKind::Import(id) = self.kind() {
            out.named_u32("import_id", id.index())?;
        }
        out.named_flag("initialized", self.value().is_some())?;
        if let Some(value) = self.value() {
            return out.named_value("value", value);
        }
        Ok(())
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
    root: Option<BindingId>,
}

impl Chain {
    /// A failed batch rolls back its extent without a host call. A forward
    /// link only becomes visible under a published head. If a later batch
    /// reuses that ID, a new node with the same owner and bit prefix
    /// necessarily installs the same link. Replacements are not nodes:
    /// only a tombstone with the exact same name may point at one.
    fn candidate(self, slots: &[EnvironmentSlot], id: BindingId) -> Option<&Binding> {
        let offset = usize::try_from(id.index()).ok()?.checked_sub(1)?;
        let Record::Binding(found, binding) = &slots.get(offset)?.0 else {
            return None;
        };
        (*found == id && binding.owner == self.scope).then_some(binding)
    }
}

#[derive(Clone, Copy)]
enum NamePosition {
    First,
    Present(BindingId),
    Vacant(BindingId, usize),
    Deleted(BindingId),
}

/// Keep a failed rebuild funded but exclude its rows from every lookup.
struct Records<B> {
    storage: BoundTable<B, EnvironmentSlot>,
    retired: bool,
}

impl<B: ScopeBuffer> Records<B> {
    const fn require_live<E>(&self) -> Result<(), Fault<E>> {
        if self.retired {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn check_payer<E>(&self, budget: &Budget) -> Result<(), Fault<E>> {
        self.require_live()?;
        self.storage.check_payer(budget)
    }

    fn read<E>(&self) -> Result<&[EnvironmentSlot], Fault<E>> {
        self.require_live()?;
        self.storage.read()
    }

    fn write_funded<E>(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<&mut [EnvironmentSlot], Fault<E>> {
        self.require_live()?;
        self.storage.write_funded(host, budget)
    }

    fn write<E>(&mut self) -> Result<&mut [EnvironmentSlot], Fault<E>> {
        self.require_live()?;
        self.storage.write()
    }
}

/// Replay borrows the arena's only allocation. Return it on every exit,
/// including a host unwind. Only a complete replay can publish the indexes.
struct Replay<'a, B> {
    destination: &'a mut BoundTable<B, EnvironmentSlot>,
    prefix: EnvironmentArena<B, Infallible>,
}

impl<B> Drop for Replay<'_, B> {
    fn drop(&mut self) {
        core::mem::swap(self.destination, &mut self.prefix.slots.storage);
    }
}

fn gc_private(gc: &mut Gc<'_>, id: PrivateId) -> GcResult<PrivateId> {
    PrivateId::new(gc.index(Space::Environment, id.index())?).ok_or(Fault::InvalidState)
}
