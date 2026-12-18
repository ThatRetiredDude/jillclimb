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

use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Resource, Stop};
use jillclimb_realm_permission::SecondaryRealmHost;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer};
use jillclimb_value::{ExportId, ObjectId, ParameterId, PrivateId, RealmId, StringId, Value};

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
    slots: Storage<B>,
    error: PhantomData<fn() -> E>,
    len: usize,
    parameters: u32,
    module_root: Option<NonZeroU32>,
    private_call: Option<PrivateCall>,
    retained: usize,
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
            slots: Storage::empty(),
            error: PhantomData,
            len: 0,
            parameters: 0,
            module_root: None,
            private_call: None,
            retained: 0,
        }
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
        let count = match self.growth(host, budget, additional) {
            Ok(Some(count)) => count,
            Ok(None) => return pin!(prepare(budget)).await,
            Err(error) => return Err(error.widen()),
        };
        let (buffer, mut memory) = pin!(budget.storage(host, count, || {
            host.environment_provider().environment_buffer(count)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))?;
        let mut slots = Storage::accepted(buffer, count);
        let source = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        jillclimb_heap_storage::copy(host, &mut memory, source, slots.write()?)?;
        let old_bytes = self
            .slots
            .capacity()
            .checked_mul(size_of::<EnvironmentSlot>())
            .ok_or(Fault::Overflow)?;
        memory.poll(host).map_err(Stop::fault)?;
        pin!(prepare(&mut memory)).await?;
        memory.release(Resource::MemoryBytes, old_bytes)?;
        self.slots = slots;
        memory.keep();
        Ok(())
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
        let capacity = self.slots.capacity();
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
            if !binding.belongs_to(EnvironmentId::GLOBAL, id) || binding.shared.is_some() {
                return Err(Fault::InvalidState);
            }
            if visit(binding.name, binding.kind, binding.value())?.is_break() {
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
        host: &impl Cancellation,
        budget: &mut Budget,
        mut base: EnvironmentId,
        previous: Option<TailScopes>,
        heap_slots: u32,
    ) -> Result<EnvironmentId, Fault<E>> {
        budget.poll(host).map_err(Stop::fault)?;
        if usize::try_from(base.index()).ok() != Some(self.len) || base == EnvironmentId::GLOBAL {
            return Err(Fault::InvalidState);
        }
        if let (Some(prior), Some(scopes)) = (self.private_call, previous)
            && prior.base == scopes.base
            && prior.heap_slots == heap_slots
        {
            base = self.retire_call(host, budget, scopes, base)?;
        }
        self.private_call = Some(PrivateCall { base, heap_slots });
        Ok(base)
    }

    fn retire_call(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        scopes: TailScopes,
        new: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<E>> {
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
        let (Record::Scope(caller), Record::Scope(callee)) = (&retiring.0, &incoming.0) else {
            return Err(Fault::InvalidState);
        };
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        let parent = callee.outer().ok_or(Fault::InvalidState)?;
        if !caller.plain_call()
            || caller
                .outer()
                .is_none_or(|outer| outer.index() >= old.index())
            || !callee.plain_call()
            || callee.head.is_some()
            || parent.index() >= old.index()
            || !scopes
                .owns_suffix(host, budget, caller, locals)
                .map_err(Stop::fault)?
        {
            return Ok(new);
        }
        budget.poll(host).map_err(Stop::fault)?;
        *retiring = *incoming;
        self.len = length;
        Ok(old)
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
        host: &impl Cancellation,
        budget: &mut Budget,
        outer: EnvironmentId,
        callee: ObjectId,
        new_target: ObjectId,
    ) -> Result<EnvironmentId, Fault<E>> {
        let binding = FunctionBinding {
            callee: Some(callee),
            this: None,
            new_target: Some(new_target),
        };
        self.push_scope(host, budget, outer, ScopeKind::Function(binding))
    }

    pub fn nest_module(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        program: u32,
    ) -> Result<EnvironmentId, Fault<E>> {
        budget.poll(host).map_err(Stop::fault)?;
        self.push_module(ModuleBinding::new(program, None), || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    /// Module scopes never belong to a reclaimable call suffix. Keep
    /// the search links in those scopes and rebuild them in wire order,
    /// so a queued delivery need not scan unrelated lexical records.
    fn push_module<P>(
        &mut self,
        binding: ModuleBinding,
        mut work: impl FnMut() -> Result<(), P>,
    ) -> Result<EnvironmentId, P>
    where
        P: From<Fault<E>>,
    {
        let position = self.module_position(binding.program, &mut work)?;
        let (id, len) = self.stage(Record::Scope(Scope {
            realm: RealmId::PRIMARY,
            outer: Some(NonZeroU32::MIN),
            kind: ScopeKind::Module(binding),
            head: None,
            root: None,
        }))?;
        let link = match position {
            ModulePosition::Root => &mut self.module_root,
            ModulePosition::Vacant(parent, side) => self
                .module_mut(parent.get())?
                .children
                .get_mut(side)
                .ok_or(Fault::InvalidState)?,
            ModulePosition::Present(..) => return Err(Fault::InvalidState.into()),
        };
        if link.is_some() {
            return Err(Fault::InvalidState.into());
        }
        // No host call can intervene between publishing the link and
        // advancing the visible extent of the arena.
        work()?;
        *link = Some(id);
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
        let binding = self.module_mut(scope.index())?;
        if binding.program != program || binding.evaluation.is_some() {
            return Err(Fault::InvalidState);
        }
        budget.poll(host).map_err(Stop::fault)?;
        binding.evaluation = Some(promise);
        Ok(())
    }

    fn module_mut(&mut self, index: u32) -> Result<&mut ModuleBinding, Fault<E>> {
        let Record::Scope(Scope {
            kind: ScopeKind::Module(binding),
            ..
        }) = self.record_mut(index)?
        else {
            return Err(Fault::InvalidState);
        };
        Ok(binding)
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
        Ok(self.module_scope(program, work)?.1.evaluation)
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
        mut work: impl FnMut() -> Result<(), P>,
    ) -> Result<ModulePosition, P>
    where
        P: From<Fault<E>>,
    {
        let Some(mut current) = self.module_root else {
            return Ok(ModulePosition::Root);
        };
        let slots = self.slots.read()?;
        let mut bits = program;
        for _ in 0..=u32::BITS {
            work()?;
            let binding = slots
                .get(self.position(current.get())?)
                .and_then(EnvironmentSlot::module)
                .ok_or(Fault::InvalidState)?;
            if binding.program == program {
                let scope = EnvironmentId(current.get());
                return Ok(ModulePosition::Present(scope, binding));
            }
            let side = usize::from(bits & 1 != 0);
            let Some(child) = *binding.children.get(side).ok_or(Fault::InvalidState)? else {
                return Ok(ModulePosition::Vacant(current, side));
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
        budget.poll(host).map_err(Stop::fault)?;
        let realm = self.realm(outer)?;
        let (scope, len) = self.stage_scope(host, budget, realm, Some(outer), kind)?;
        budget.poll(host).map_err(Stop::fault)?;
        self.len = len;
        Ok(scope)
    }

    fn stage_scope(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        realm: RealmId,
        outer: Option<EnvironmentId>,
        kind: ScopeKind,
    ) -> Result<(EnvironmentId, usize), Fault<E>> {
        budget.poll(host).map_err(Stop::fault)?;
        let (index, len) = self.stage(Record::Scope(Scope {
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
        }))?;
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
        budget.poll(host).map_err(Stop::fault)?;
        binding.this = Some(Value::Object(object));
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
        let scope = *self.scope(id)?;
        let outer = scope.outer().ok_or(Fault::InvalidState)?;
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
            budget.fuel(host, 1).await.map_err(Stop::fault)?;
            let b = *batch.env.binding(id)?;
            batch
                .create(host, budget, b.name, b.kind, b.value())?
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
            if b.kind != BindingKind::Mutable || b.value().is_none() {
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
        let position = self.name_position(chain, name, work)?;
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
        let prefix = slots
            .get(..usize::try_from(head.index()).map_err(|_| Fault::Overflow)?)
            .ok_or(Fault::Capacity)?;
        let mut mask = 0u32;
        let mut bits = name.index();
        for _ in 0..=u32::BITS {
            work()?;
            let binding = Record::at::<E>(prefix, self.position(current.index())?)?.binding()?;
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
                        name.local = binding.direct_value();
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
                && let Some(key) = self.find_private(id, Some(head), |prior| {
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
        let key = self.private_name(id)?;
        Ok((key.owner, key.name))
    }

    fn private_name(&self, id: PrivateId) -> Result<&PrivateName, Fault<E>> {
        let Record::Private(key) = self.record(id.index())? else {
            return Err(Fault::InvalidState);
        };
        if key.id != id {
            return Err(Fault::InvalidState);
        }
        Ok(key)
    }

    fn find_private<P>(
        &self,
        owner: EnvironmentId,
        mut next: Option<PrivateId>,
        mut visit: impl FnMut(&PrivateName) -> Result<PrivateSearch, P>,
    ) -> Result<Option<PrivateId>, P>
    where
        P: From<Fault<E>>,
    {
        while let Some(id) = next {
            let prior = self.private_name(id)?;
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
            .create(host, budget, name, kind, None)?
            .ok_or(Fault::InvalidState)?;
        declarations.commit(host, budget)?;
        Ok(binding)
    }

    pub fn declarations(&mut self, id: EnvironmentId) -> Result<Declarations<'_, B, E>, Fault<E>> {
        self.declarations_since(id, self.len)
    }

    fn declarations_since(
        &mut self,
        id: EnvironmentId,
        saved: usize,
    ) -> Result<Declarations<'_, B, E>, Fault<E>> {
        // A staged scope belongs to this batch even if its first read fails.
        let mut batch = Declarations {
            lexical: Chain {
                scope: id,
                head: None,
                root: None,
            },
            private: None,
            variables: None,
            saved,
            env: self,
        };
        let scope = batch.env.scope(id)?;
        batch.lexical.head = scope.head;
        batch.lexical.root = scope.root;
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
            scope,
            linked: 0,
        };
        let mut parameters = self.parameters;
        for (at, slot) in (0..batch.slots.len()).zip(batch.slots.iter_mut()) {
            budget.fuel(host, 1).await.map_err(Stop::fault)?;
            if let Record::Binding(b) = &mut slot.0
                && b.owner == scope
            {
                if b.shared.is_some() {
                    return Err(Fault::InvalidState);
                }
                if let Some(id) = linker.link(budget, b.name).await? {
                    if b.kind != BindingKind::Mutable || b.value().is_none() {
                        return Err(Fault::InvalidState);
                    }
                    parameters = parameters.checked_add(1).ok_or(Fault::Overflow)?;
                    // A shared binding never reads or serializes its local
                    // value. Keeping it avoids a second, uninterruptible
                    // commit pass and lets rollback just remove the link.
                    batch.linked = at.checked_add(1).ok_or(Fault::Overflow)?;
                    b.shared = Some(Shared::Parameter(id));
                }
            }
        }
        budget.poll(host).map_err(Stop::fault)?;
        self.parameters = parameters;
        batch.linked = 0;
        Ok(())
    }

    /// Compare against the heap's parameter count before accepting a
    /// restored realm. Each validated link must have a distinct cell.
    pub const fn parameter_count(&self) -> u32 {
        self.parameters
    }

    /// Mapped bindings read and write the heap's live parameter cell.
    pub fn parameter(&self, id: BindingId) -> Result<Option<ParameterId>, Fault<E>> {
        Ok(match self.binding(id)?.shared {
            Some(Shared::Parameter(parameter)) => Some(parameter),
            Some(Shared::Export(_)) | None => None,
        })
    }

    pub fn binding_kind(&self, id: BindingId) -> Result<BindingKind, Fault<E>> {
        Ok(self.binding(id)?.kind)
    }

    /// Only a direct module binding can own a live namespace cell.
    pub fn export(&self, id: BindingId) -> Result<Option<ExportId>, Fault<E>> {
        Ok(match self.binding(id)?.shared {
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
        budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
        let owner = self.binding(id)?.owner;
        if !self.scope(owner)?.accepts_exports() {
            return Err(Fault::InvalidState);
        }
        let binding = self.binding_mut(id)?;
        budget.poll(host).map_err(Stop::fault)?;
        if binding.owner != owner
            || binding.shared.is_some()
            || !matches!(binding.kind, BindingKind::Mutable | BindingKind::Immutable)
        {
            return Err(Fault::InvalidState);
        }
        binding.shared = Some(Shared::Export(export));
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
        let binding = self.binding_mut(id)?;
        budget.poll(host).map_err(Stop::fault)?;
        if binding.value().is_some()
            || binding.shared.is_some()
            || matches!(binding.kind, BindingKind::Import(_) | BindingKind::EvalVar)
        {
            return Err(Fault::InvalidState);
        }
        binding.value = BindingValue::Live(Some(value));
        Ok(())
    }

    /// An uninitialized binding yields `None` and must produce a guest
    /// `ReferenceError` even in a `typeof` expression.
    pub fn get(&self, id: BindingId) -> Result<Option<Value>, Fault<E>> {
        let mut binding = self.binding(id)?;
        if let BindingKind::Import(target) = binding.kind {
            binding = self.binding(target)?;
        }
        if binding.shared.is_some() || binding.deleted() {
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
        let binding = self.binding_mut(id)?;
        budget.poll(host).map_err(Stop::fault)?;
        if binding.shared.is_some() || binding.deleted() {
            return Err(Fault::InvalidState);
        }
        // The indirect binding itself is initialized even when its target
        // still belongs to the temporal dead zone.
        if binding.value().is_none() && !matches!(binding.kind, BindingKind::Import(_)) {
            return Ok(Assignment::Uninitialized);
        }
        Ok(match binding.kind {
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
        let binding = self.binding_mut(id)?;
        budget.poll(host).map_err(Stop::fault)?;
        if binding.kind != BindingKind::EvalVar {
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
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        if len > self.slots.capacity() {
            return Err(Fault::Capacity);
        }
        NonZeroU32::try_from(u32::try_from(len).map_err(|_| Fault::Overflow)?)
            .map_err(|_| Fault::InvalidState)
    }

    fn stage(&mut self, record: Record) -> Result<(NonZeroU32, usize), Fault<E>> {
        let index = self.next_index()?;
        let len = usize::try_from(index.get()).map_err(|_| Fault::Overflow)?;
        let slots = self.slots.write()?;
        slots.get_mut(self.len).ok_or(Fault::Capacity)?.0 = record;
        Ok((index, len))
    }

    /// Environment zero is the primary global and has no arena slot.
    pub fn gc_len(&self) -> GcResult<usize> {
        self.len.checked_add(1).ok_or(Fault::Overflow)
    }

    pub fn gc_roots(&mut self, gc: &mut Gc<'_>) -> GcResult {
        gc.index(Space::Environment, 0)?;
        let slots = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        for (index, slot) in (1..=u32::MAX).zip(slots) {
            gc.check()?;
            if slot.module().is_some() {
                gc.index(Space::Environment, index)?;
            }
        }
        Ok(())
    }

    pub fn gc_visit(&mut self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        if id == 0 {
            return self.global.gc(gc);
        }
        let index = self.position(id)?;
        let record = &mut self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?.0;
        match record {
            Record::Scope(scope) => scope.gc(gc)?,
            Record::Binding(b) => {
                b.owner.gc(gc)?;
                b.name = gc.string(b.name)?;
                if let Some(id) = &mut b.previous {
                    id.gc(gc)?;
                }
                if let BindingKind::Import(id) = &mut b.kind {
                    id.gc(gc)?;
                }
                if let BindingValue::Live(Some(value)) = &mut b.value {
                    *value = gc.value(*value)?;
                }
                match &mut b.shared {
                    Some(Shared::Export(id)) => {
                        *id = ExportId::new(gc.index(Space::Heap, id.index())?)
                            .ok_or(Fault::InvalidState)?;
                    }
                    Some(Shared::Parameter(id)) => {
                        *id = ParameterId::new(gc.index(Space::Heap, id.index())?)
                            .ok_or(Fault::InvalidState)?;
                    }
                    None => {}
                }
            }
            Record::Private(key) => {
                key.owner.gc(gc)?;
                key.id = gc_private(gc, key.id)?;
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

    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        self.gc_visit(0, gc)?;
        let mut len = 0;
        self.parameters = 0;
        for id in 1..=u32::try_from(self.len).map_err(|_| Fault::Overflow)? {
            gc.check()?;
            let Some(target) = gc.mapped(Space::Environment, id)? else {
                continue;
            };
            self.gc_visit(id, gc)?;
            let index = self.position(id)?;
            let slots = self.slots.write()?;
            let record = slots.get(index).ok_or(Fault::Capacity)?.0;
            slots.get_mut(len).ok_or(Fault::Capacity)?.0 = record;
            len = usize::try_from(target).map_err(|_| Fault::Overflow)?;
        }
        self.len = len;
        self.gc_reindex(gc)?;
        self.retain_scopes();
        if len == 0 {
            let bytes = core::mem::size_of_val(self.slots.read()?);
            self.slots = Storage::empty();
            budget.release(Resource::MemoryBytes, bytes)?;
        }
        Ok(())
    }

    /// Relocation changes the bits of name and program IDs. Replay
    /// insertions over the compacted prefix so lookups take the same
    /// paths and spend the same fuel as after a snapshot import.
    fn gc_reindex(&mut self, gc: &mut Gc<'_>) -> GcResult {
        let slots = self
            .slots
            .write()?
            .get_mut(..self.len)
            .ok_or(Fault::Capacity)?;
        let mut prefix = EnvironmentArena::<_, Infallible>::new();
        prefix.slots = Storage::accepted(slots, self.len);
        prefix.global = self.global;
        prefix.global.head = None;
        prefix.global.root = None;
        for index in 0..self.len {
            gc.check()?;
            match *Record::at(prefix.slots.read()?, index)? {
                Record::Scope(Scope {
                    kind: ScopeKind::Module(m),
                    ..
                }) => {
                    prefix
                        .push_module(ModuleBinding::new(m.program, m.evaluation), || gc.check())?;
                }
                Record::Scope(mut scope) => {
                    scope.head = None;
                    scope.root = None;
                    prefix.len = prefix.stage(Record::Scope(scope))?.1;
                }
                Record::Binding(b) => {
                    let chain = prefix.chain(b.owner)?;
                    let position = prefix.name_position(chain, b.name, || gc.check())?;
                    let mut batch = prefix.declarations(b.owner)?;
                    let id = batch.append(b.name, b.kind, b.value(), position)?;
                    batch.commit_with(|| gc.check())?;
                    prefix.binding_mut(id)?.shared = b.shared;
                    if matches!(b.shared, Some(Shared::Parameter(_))) {
                        self.parameters = self.parameters.checked_add(1).ok_or(Fault::Overflow)?;
                    }
                }
                Record::Private(_) => {
                    prefix.len = index.checked_add(1).ok_or(Fault::Overflow)?;
                }
                Record::Vacant => return Err(Fault::InvalidState),
            }
        }
        self.global = prefix.global;
        self.module_root = prefix.module_root;
        Ok(())
    }

    fn position<F>(&self, index: u32) -> Result<usize, Fault<F>> {
        let offset = usize::try_from(index).map_err(|_| Fault::Overflow)?;
        if offset > self.len {
            return Err(Fault::InvalidState);
        }
        offset.checked_sub(1).ok_or(Fault::InvalidState)
    }

    fn record(&self, index: u32) -> Result<&Record, Fault<E>> {
        let offset = self.position(index)?;
        Record::at(self.slots.read()?, offset)
    }

    fn record_mut(&mut self, index: u32) -> Result<&mut Record, Fault<E>> {
        let offset = self.position(index)?;
        let slots = self.slots.write()?;
        Ok(&mut slots.get_mut(offset).ok_or(Fault::Capacity)?.0)
    }

    fn scope(&self, id: EnvironmentId) -> Result<&Scope, Fault<E>> {
        if id == EnvironmentId::GLOBAL {
            return Ok(&self.global);
        }
        self.record(id.index())?.scope()
    }

    fn binding(&self, id: BindingId) -> Result<&Binding, Fault<E>> {
        self.record(id.index())?.binding()
    }

    fn binding_mut(&mut self, id: BindingId) -> Result<&mut Binding, Fault<E>> {
        let Record::Binding(binding) = self.record_mut(id.index())? else {
            return Err(Fault::InvalidState);
        };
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
        out.begin("environments")?;
        out.named_u32(
            "capacity",
            u32::try_from(self.slots.capacity()).map_err(|_| Fault::Overflow)?,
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
            out.begin("environment")?;
            match slot.0 {
                Record::Vacant => return Err(Fault::InvalidState.into()),
                Record::Scope(scope) => scope.write(out)?,
                Record::Private(key) => {
                    if self.position(key.id.index())? != position {
                        return Err(Fault::InvalidState.into());
                    }
                    out.named_u8("kind", 9)?;
                    out.named_u32("owner", key.owner.index())?;
                    out.named_u32("name_id", key.name.index())?;
                }
                Record::Binding(binding) => binding.write(out)?,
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
        let (slots, mut guard) = pin!(budget.storage(host, capacity, || {
            host.environment_provider().environment_buffer(capacity)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))?;
        env.slots = Storage::accepted(slots, capacity);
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
                        &mut links,
                        &is_constructor,
                        &valid_callee,
                    )?;
                    if let ScopeKind::Module(binding) = kind {
                        env.push_module(binding, || input.check())?;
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
        links: &mut SnapshotLinks<V, L>,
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
                let callee = binding.callee.ok_or(SnapshotError::Invalid)?;
                SnapshotError::require_link(valid_callee(parent, callee, &binding))?;
            }
            ScopeKind::Module(binding) => self.check_module(input, parent, binding, links)?,
            ScopeKind::Lexical | ScopeKind::Catch | ScopeKind::Class(_) | ScopeKind::With(_) => {}
        }
        Ok(kind)
    }

    /// Scope order follows retained program order. Each asynchronous
    /// evaluation must own a distinct Promise even when IDs arrive out of order.
    fn check_module<H, R, V, L>(
        &self,
        input: &mut Decoder<'_, H, R>,
        parent: EnvironmentId,
        binding: ModuleBinding,
        links: &mut SnapshotLinks<V, L>,
    ) -> Result<(), SnapshotError<E, R::Error>>
    where
        H: Host<Error = E>,
        R: Reader,
        L: FnMut(SnapshotLink) -> Result<bool, Fault<E>>,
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

impl<B, E> Default for EnvironmentArena<B, E>
where
    B: ScopeBuffer,
{
    fn default() -> Self {
        Self::new()
    }
}

/// Stage one prologue's declarations before making any of them visible.
#[must_use]
pub struct Declarations<'a, B, E> {
    lexical: Chain,
    private: Option<PrivateId>,
    variables: Option<Chain>,
    saved: usize,
    env: &'a mut EnvironmentArena<B, E>,
}

impl<B, E> Declarations<'_, B, E>
where
    B: ScopeBuffer,
{
    /// Class methods share one identity for each distinct spelling.
    /// The caller retains the ID only after committing this group.
    pub fn private(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<Option<PrivateId>, Fault<E>> {
        self.private_with(name, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })
    }

    fn private_with<P>(
        &mut self,
        name: StringId,
        mut work: impl FnMut() -> Result<(), P>,
    ) -> Result<Option<PrivateId>, P>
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
        let duplicate = self.env.find_private(owner, self.private, |prior| {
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
        let id = PrivateId::new(self.env.next_index()?.get()).ok_or(Fault::InvalidState)?;
        let (_, len) = self.env.stage(Record::Private(PrivateName {
            id,
            owner,
            name,
            largest,
            previous: self.private,
        }))?;
        self.env.len = len;
        self.private = Some(id);
        Ok(Some(id))
    }

    pub fn contains(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<E>> {
        Ok(self
            .env
            .find(self.lexical, name, false, || {
                budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
            })?
            .is_some())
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

    /// Return None on a duplicate. A staged ID may only be retained once
    /// the transaction commits.
    pub fn create(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
    ) -> Result<Option<BindingId>, Fault<E>> {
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
        let position = self.env.name_position(chain, name, work)?;
        if matches!(position, NamePosition::Present(_)) {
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
        let id = BindingId(self.env.next_index()?);
        let len = usize::try_from(id.index()).map_err(|_| Fault::Overflow)?;
        let slots = self.env.slots.write()?;
        let (prior, next) = slots
            .split_at_mut_checked(self.env.len)
            .ok_or(Fault::Capacity)?;
        let cell = next.first_mut().ok_or(Fault::Capacity)?;
        match position {
            NamePosition::First => chain.root = Some(id),
            NamePosition::Present(_) => return Err(Fault::InvalidState),
            NamePosition::Vacant(parent, _) | NamePosition::Deleted(parent) => {
                let offset = usize::try_from(parent.index())
                    .map_err(|_| Fault::Overflow)?
                    .checked_sub(1)
                    .ok_or(Fault::InvalidState)?;
                let Record::Binding(owner) = &mut prior.get_mut(offset).ok_or(Fault::Capacity)?.0
                else {
                    return Err(Fault::InvalidState);
                };
                if !owner.belongs_to(chain.scope, parent) {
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
        cell.0 = Record::Binding(Binding {
            children: [None; 2],
            is_replacement: matches!(position, NamePosition::Deleted(_)),
            owner: chain.scope,
            shared: None,
            previous: chain.head,
            name,
            kind,
            value: if kind == BindingKind::EvalVar && value.is_none() {
                BindingValue::Deleted(None)
            } else {
                BindingValue::Live(value)
            },
        });
        self.env.len = len;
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
            self.env.binding_mut(owner)?.shared = Some(cell);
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
        self.commit_with(|| budget.poll(host).map_err(Stop::fault))
    }

    /// Obtain the final mutable host view before committing related data.
    /// The publisher must check cancellation after acquiring its own
    /// views. Installing the chain head then needs no further host call.
    pub fn commit_with(
        mut self,
        publish: impl FnOnce() -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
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
            lexical.root = self.lexical.root;
            variable.head = vars.head;
            variable.root = vars.root;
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
        scope.root = self.lexical.root;
        if let Some(key) = self.private {
            scope.kind = ScopeKind::Class(key);
        }
        self.saved = self.env.len;
        Ok(())
    }
}

impl<B, E> Drop for Declarations<'_, B, E> {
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
        let new_target = if this.is_none() || input.named_flag("has_new_target")? {
            let target = ObjectId::new(input.named_u32("new_target_id")?);
            SnapshotError::require_link(valid_value(Value::Object(target)))?;
            if !is_constructor(input, target)? {
                return Err(SnapshotRecordError::Reference.into());
            }
            Some(target)
        } else {
            None
        };
        Ok(Self {
            callee: Some(callee),
            this,
            new_target,
        })
    }

    /// Absent until a derived constructor binds the result of `super()`.
    pub const fn receiver(self) -> Option<Value> {
        self.this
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
        let callee = self.callee.ok_or(Fault::InvalidState)?;
        let tag = match (self.this, self.new_target) {
            (Some(_), _) => 7,
            (None, Some(_)) => 10,
            (None, None) => return Err(Fault::InvalidState.into()),
        };
        out.named_u8("kind", tag)?;
        out.named_u32("owner", parent.index())?;
        out.named_u32("object_id", callee.index())?;
        if let Some(receiver) = self.this {
            out.named_value("receiver", receiver)?;
            out.named_flag("has_new_target", self.new_target.is_some())?;
        }
        if let Some(target) = self.new_target {
            return out.named_u32("new_target_id", target.index());
        }
        Ok(())
    }
}

struct ParameterLinks<'a> {
    slots: &'a mut [EnvironmentSlot],
    scope: EnvironmentId,
    linked: usize,
}

impl Drop for ParameterLinks<'_> {
    fn drop(&mut self) {
        for slot in self.slots.iter_mut().take(self.linked) {
            if let Record::Binding(b) = &mut slot.0
                && b.owner == self.scope
            {
                b.shared = None;
            }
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
    last_module: Option<u32>,
    largest_result: Option<u32>,
}

impl<V, L> SnapshotLinks<V, L> {
    const fn new(valid_value: V, valid_link: L) -> Self {
        Self {
            valid_value,
            valid_link,
            largest_parameter: 0,
            last_module: None,
            largest_result: None,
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
    evaluation: Option<ObjectId>,
    children: [Option<NonZeroU32>; 2],
}

impl ModuleBinding {
    const fn new(program: u32, evaluation: Option<ObjectId>) -> Self {
        Self {
            program,
            evaluation,
            children: [None; 2],
        }
    }

    pub const fn program(self) -> u32 {
        self.program
    }

    pub const fn evaluation(self) -> Option<ObjectId> {
        self.evaluation
    }
}

enum ModulePosition {
    Root,
    Vacant(NonZeroU32, usize),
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
                Record::Scope(scope) => {
                    if !matches!(scope.kind, ScopeKind::Lexical | ScopeKind::Catch)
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
                Record::Binding(binding) => {
                    if binding.owner != owner
                        || !matches!(binding.kind, BindingKind::Mutable | BindingKind::Immutable)
                        || binding.shared.is_some()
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
    Private(PrivateName),
}

impl Record {
    fn at<E>(slots: &[EnvironmentSlot], offset: usize) -> Result<&Self, Fault<E>> {
        Ok(&slots.get(offset).ok_or(Fault::Capacity)?.0)
    }

    const fn scope<E>(&self) -> Result<&Scope, Fault<E>> {
        let Self::Scope(scope) = self else {
            return Err(Fault::InvalidState);
        };
        Ok(scope)
    }

    const fn binding<E>(&self) -> Result<&Binding, Fault<E>> {
        let Self::Binding(binding) = self else {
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
                if let Some(id) = &mut module.evaluation {
                    *id = gc.object(*id)?;
                }
            }
            ScopeKind::Class(id) => *id = gc_private(gc, *id)?,
            ScopeKind::With(id) => *id = gc.object(*id)?,
            ScopeKind::Function(f) => {
                if let Some(value) = &mut f.this {
                    *value = gc.value(*value)?;
                }
                if let Some(id) = &mut f.callee {
                    *id = gc.object(*id)?;
                }
                if let Some(id) = &mut f.new_target {
                    *id = gc.object(*id)?;
                }
            }
        }
        Ok(())
    }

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
                if let Some(id) = evaluation {
                    out.named_u32("evaluation", id.index())?;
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
        let binding = FunctionBinding::read(input, callee, this, valid_value, is_constructor)?;
        Ok(Self::Function(binding))
    }
}

#[derive(Clone, Copy)]
struct Binding {
    owner: EnvironmentId,
    // Derived on insertion, including when cloning or reading a snapshot.
    children: [Option<BindingId>; 2],
    is_replacement: bool,
    shared: Option<Shared>,
    previous: Option<BindingId>,
    name: StringId,
    kind: BindingKind,
    value: BindingValue,
}

#[derive(Clone, Copy)]
enum BindingValue {
    Live(Option<Value>),
    Deleted(Option<BindingId>),
}

impl Binding {
    const fn value(&self) -> Option<Value> {
        match self.value {
            BindingValue::Live(value) => value,
            BindingValue::Deleted(_) => None,
        }
    }

    /// Mapped parameters, live exports and imports read another cell.
    /// An uninitialized declaration has no direct value to return.
    const fn direct_value(&self) -> Option<Value> {
        if self.shared.is_some() {
            return None;
        }
        match self.kind {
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
        let (tag, shared) = match self.shared {
            Some(Shared::Parameter(id)) => (6, Some(id.index())),
            Some(Shared::Export(id)) => match self.kind {
                BindingKind::Mutable => (11, Some(id.index())),
                BindingKind::Immutable => (12, Some(id.index())),
                BindingKind::Import(_) | BindingKind::FunctionName | BindingKind::EvalVar => {
                    return Err(Fault::InvalidState.into());
                }
            },
            None => {
                let tag = match self.kind {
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
        if let BindingKind::Import(id) = self.kind {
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
        let Record::Binding(binding) = &slots.get(offset)?.0 else {
            return None;
        };
        (binding.owner == self.scope).then_some(binding)
    }
}

#[derive(Clone, Copy)]
enum NamePosition {
    First,
    Present(BindingId),
    Vacant(BindingId, usize),
    Deleted(BindingId),
}

fn gc_private(gc: &mut Gc<'_>, id: PrivateId) -> GcResult<PrivateId> {
    PrivateId::new(gc.index(Space::Environment, id.index())?).ok_or(Fault::InvalidState)
}
