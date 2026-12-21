//! Property references, assignment and object literals for the interpreter.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection, Set};
use jillclimb_bigint::BigInt;
use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_coerce::{InlinePrimitive, InlineText, PrimitiveKey};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter, PropertyRead};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_property::{Descriptor, Partial};
use jillclimb_proxy_trap::{Reflect, ReflectKey};
use jillclimb_to_object::to_object_in;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Resolve a compound assignment key before reading. Plain assignment
/// converts its key after evaluating the right-hand side.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    /// Convert a key on its own. Compound references check their base
    /// before this step. Computed definitions have no base to check.
    ResolveKey,
    Get,
    Delete {
        strict: bool,
    },
    Set {
        value: Value,
        strict: bool,
    },
    /// Look up the key on this base, preserving a distinct receiver.
    GetFrom(ObjectId),
    /// Start [[Set]] on this base. Any resulting own property belongs to
    /// the receiver, and setters receive it even if it is nullish.
    SetFrom {
        base: ObjectId,
        value: Value,
        strict: bool,
    },
    /// Own data definition bypasses any inherited setter.
    Define(Value),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Progress);

impl Resume {
    /// A computed key still in conversion cannot yet be a getter.
    pub const fn getter(self) -> Option<Getter> {
        match self.0 {
            Progress::Key(..) => None,
            Progress::Access(next) => next.getter(),
        }
    }
}

impl From<Resolved> for Resume {
    fn from(next: Resolved) -> Self {
        Self(Progress::Access(next))
    }
}

#[derive(Clone, Copy, Debug)]
enum Progress {
    Key(
        PendingIntegers<PendingGetter<Reference>>,
        jillclimb_primitive::Resume,
    ),
    Access(Resolved),
}

/// The key is already known. This continuation needs no integer table
/// and cannot restart `ToPropertyKey`.
#[derive(Clone, Copy, Debug)]
pub struct Resolved(Phase);

impl Resolved {
    /// An assignment with no result must still check the strict write reply.
    pub const fn strict_effect(self) -> Option<StrictEffect> {
        let phase = match self.0 {
            Phase::Reply(owner, Reply::Setter(_)) => Effect::Setter(owner),
            Phase::Reply(
                owner,
                Reply::Checked {
                    value: Some(_),
                    strict: true,
                },
            ) => Effect::Checked(owner),
            Phase::Define {
                strict: true, next, ..
            } => Effect::Define(next),
            Phase::Reply(..) | Phase::Define { strict: false, .. } => return None,
        };
        Some(StrictEffect(phase))
    }

    /// A read of an already resolved key can suspend only on its getter.
    pub const fn getter(self) -> Option<Getter> {
        if let Phase::Reply(owner, Reply::Getter) = self.0 {
            Some(Getter(owner))
        } else {
            None
        }
    }
}

/// Only for a caller that discards the original assignment value.
#[derive(Clone, Copy, Debug)]
pub struct StrictEffect(Effect);

impl StrictEffect {
    pub const fn resume(self) -> Resolved {
        let value = Value::Undefined;
        Resolved(match self.0 {
            Effect::Setter(owner) => Phase::Reply(owner, Reply::Setter(value)),
            Effect::Checked(owner) => Phase::Reply(
                owner,
                Reply::Checked {
                    strict: true,
                    value: Some(value),
                },
            ),
            Effect::Define(next) => Phase::Define {
                value,
                strict: true,
                next,
            },
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Effect {
    Setter(PendingGetter<()>),
    Checked(PendingGetter<()>),
    Define(jillclimb_property_definition::Resume),
}

/// A read retains neither a setter value nor a property definition.
#[derive(Clone, Copy, Debug)]
pub struct Getter(PendingGetter<()>);

impl Getter {
    pub const fn resume(self) -> Resolved {
        Resolved(Phase::Reply(self.0, Reply::Getter))
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Reply(PendingGetter<()>, Reply),
    Define {
        value: Value,
        strict: bool,
        next: jillclimb_property_definition::Resume,
    },
}

/// Selection during a key batch describes what to do with an answer.
/// Only an answer bound to the issuing heap may leave as a continuation.
#[derive(Clone, Copy, Debug)]
enum Reply {
    Getter,
    Setter(Value),
    Checked { value: Option<Value>, strict: bool },
}

impl Reply {
    fn issue<H>(
        heap: &mut Heap<H>,
        step: CallStep<Self>,
    ) -> Result<CallStep<Resolved>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let CallStep::Complete(done) = step {
            return Ok(CallStep::Complete(done));
        }
        Ok(Self::bind(heap.suspend_getter(())?, step))
    }

    fn bind(owner: PendingGetter<()>, step: CallStep<Self>) -> CallStep<Resolved> {
        step.map_resume(|answer| Resolved(Phase::Reply(owner, answer)))
    }
}

/// Finish the name lookup before polling an operation that reserves
/// storage or defines a property. Only the key or read result survives.
enum Key<'a> {
    Ready(Lookup<'a>),
    Inline(InlinePrimitive),
}

enum Lookup<'a> {
    Existing(PropertyKey),
    Stage(Spelling<'a>),
    Read(Get),
    Indexed(ObjectId, Index),
    Error(ErrorKind),
}

/// Finish conversion before polling either kind of property access.
/// Borrow fresh spellings until staging commits or rolls back.
enum Converted<'a> {
    Existing(PropertyKey),
    Stage(Spelling<'a>),
    Step(CallStep<Resume>),
}

enum Spelling<'a> {
    Integer(BigInt<'a>),
    Inline(&'a [u16]),
}

/// Finish polling and drop any primitive wrapper before applying a
/// descriptor. Neither operation needs the other's native poll frame.
enum Prepared {
    Direct(Direct),
    Selected(Selection),
}

/// Direct operations do not search a prototype chain. Keep their call-step
/// construction off the native stack used for ordinary receiver lookup.
#[derive(Clone, Copy)]
enum Direct {
    Key,
    Define(ObjectId, Value),
    Delete(ObjectId, bool),
    Deleted(bool, bool),
}

impl Direct {
    fn decide(self, key: PropertyKey) -> Decision {
        match self {
            Self::Key => Decision::Publish(CallStep::Complete(BuiltinStep::Return(key.value()))),
            Self::Define(id, value) => {
                Decision::Write(id, Descriptor::data(value).into(), value, true)
            }
            Self::Delete(id, strict) => Decision::Delete(id, strict),
            Self::Deleted(deleted, strict) => {
                Decision::Step(assigned(deleted, Value::Boolean(deleted), strict))
            }
        }
    }
}

/// Whether a key staged in a heap batch escapes through a guest call
/// or must be published atomically with an own data property.
enum Decision {
    Revoked,
    Step(CallStep<Reply>),
    Publish(CallStep<Reply>),
    Write(ObjectId, Partial, Value, bool),
    Delete(ObjectId, bool),
}

#[derive(Clone, Copy, Debug)]
struct Reference {
    receiver: Value,
    action: Action,
}

impl Reference {
    const fn base(self) -> Value {
        match self.action {
            Action::GetFrom(id) | Action::SetFrom { base: id, .. } => Value::Object(id),
            Action::ResolveKey
            | Action::Get
            | Action::Delete { .. }
            | Action::Set { .. }
            | Action::Define(_) => self.receiver,
        }
    }

    const fn invalid(self) -> bool {
        match self.action {
            Action::ResolveKey | Action::GetFrom(_) | Action::SetFrom { .. } => false,
            Action::Get | Action::Delete { .. } | Action::Set { .. } => {
                matches!(self.receiver, Value::Undefined | Value::Null)
            }
            Action::Define(_) => !matches!(self.receiver, Value::Object(_)),
        }
    }

    async fn converted<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &'a mut BigInts<H>,
        inline: &'a mut Option<InlineText>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Converted<'a>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            if let CallStep::Complete(outcome) = step {
                return Ok(Converted::Step(CallStep::Complete(outcome)));
            }
            let pending = integers.suspend(heap.suspend_getter(self)?)?;
            return Ok(Converted::Step(
                step.map_resume(|next| Resume(Progress::Key(pending, next))),
            ));
        };
        let lookup = match self.key(host, budget, integers, value)? {
            Key::Ready(lookup) => lookup,
            Key::Inline(value) => {
                let text = inline.insert(value.spell()?);
                pin!(self.spelling(host, budget, heap, text)).await?
            }
        };
        let step = match lookup {
            Lookup::Read(get) => get.step(self.receiver, &Reply::Getter),
            Lookup::Indexed(owner, index) => self.indexed(heap, owner, index)?,
            Lookup::Error(error) => CallStep::Complete(BuiltinStep::Error(error)),
            Lookup::Existing(key) => return Ok(Converted::Existing(key)),
            Lookup::Stage(name) => return Ok(Converted::Stage(name)),
        };
        Ok(Converted::Step(
            Reply::issue(heap, step)?.map_resume(Resume::from),
        ))
    }

    /// Handle keys with existing storage. Otherwise charge for one
    /// inline spelling and let the caller own its text.
    fn key<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        integers: &'a BigInts<H>,
        key: Value,
    ) -> Result<Key<'a>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        if let Value::BigInt(id) = key {
            let integer = integers.get(id)?;
            return Ok(Key::Ready(Lookup::Stage(Spelling::Integer(integer))));
        }
        budget.check(host)?;
        if self.invalid() {
            return Ok(Key::Ready(Lookup::Error(ErrorKind::Type)));
        }
        if !matches!(key, Value::String(_) | Value::Symbol(_)) {
            budget.charge(host, Resource::Fuel, 1)?;
        }
        Ok(match PrimitiveKey::new(key)? {
            PrimitiveKey::Stored(property) => Key::Ready(Lookup::Existing(property)),
            PrimitiveKey::Inline(value) => Key::Inline(value),
        })
    }

    async fn spelling<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        spelling: &'a InlineText,
    ) -> Result<Lookup<'a>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = spelling.units()?;
        if matches!(self.action, Action::Get | Action::GetFrom(_)) {
            let selection = pin!(jillclimb_access::select_named_v(
                host,
                budget,
                heap,
                self.base(),
                name
            ))
            .await?
            .ok_or(Fault::InvalidState)?;
            match selection {
                Selection::Namespace(PropertyRead::Uninitialized) => {
                    return Ok(Lookup::Error(ErrorKind::Reference));
                }
                Selection::Absent | Selection::Namespace(PropertyRead::Absent) => {
                    return Ok(Lookup::Read(Get::Value(Value::Undefined)));
                }
                Selection::Own(desc) | Selection::Namespace(PropertyRead::Present(desc)) => {
                    return Ok(Lookup::Read(Get::from_descriptor(desc)));
                }
                Selection::Indexed(owner, index) => return Ok(Lookup::Indexed(owner, index)),
                // The trap must see a real string, even for a numeric spelling.
                Selection::Proxy(_) => {}
            }
        }
        if let Some(id) = heap.find(host, budget, name)? {
            return Ok(Lookup::Existing(PropertyKey::String(id)));
        }
        Ok(Lookup::Stage(Spelling::Inline(name)))
    }

    /// Primitive spellings cannot be "length". Stage the name with either
    /// one final property definition or a temporary wrapper. In all other
    /// cases only existing values, a guest call or the resolved key escape.
    async fn staged<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        spelling: Spelling<'_>,
    ) -> Result<CallStep<Resolved>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let units = match spelling {
            Spelling::Integer(integer) => {
                jillclimb_bigint_format::capacity(integer, jillclimb_bigint_format::Radix::DECIMAL)?
            }
            Spelling::Inline(text) => text.len(),
        };
        let slots = match self.action {
            Action::ResolveKey | Action::GetFrom(_) => 1,
            Action::Get | Action::Delete { .. } if matches!(self.receiver, Value::Object(_)) => 1,
            Action::Get
            | Action::Delete { .. }
            | Action::Set { .. }
            | Action::SetFrom { .. }
            | Action::Define(_) => 2,
        };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        // A reflected request can publish the name. Acquire its owner
        // before staging so nothing fallible remains after commit.
        let issuer = heap.suspend_getter(())?;
        let mut batch = heap.batch();
        let name = match spelling {
            Spelling::Integer(integer) => {
                pin!(jillclimb_bigint_format::format_in(
                    host,
                    budget,
                    &mut batch,
                    integer,
                    jillclimb_bigint_format::Radix::DECIMAL
                ))
                .await
            }
            Spelling::Inline(name) => batch.intern(host, budget, name),
        }?;
        let key = PropertyKey::String(name);
        // Borrow the lookup and its decision in place. Moving both creates
        // large temporaries when the guest resumes a property write.
        let prepared = pin!(self.prepare(host, budget, &mut batch, key)).await;
        let selected = match prepared {
            Ok(ref prepared) => self.selected(host, budget, &batch, key, prepared),
            Err(fault) => return Err(fault),
        };
        let decision = match selected {
            Ok(ref decision) => decision,
            Err(fault) => return Err(fault),
        };
        if let Err(stop) = budget.poll(host) {
            return Err(stop.fault());
        }
        let step = match *decision {
            Decision::Revoked => {
                drop(batch);
                return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await;
            }
            Decision::Step(step) => step,
            Decision::Publish(step) => {
                batch.commit();
                step
            }
            Decision::Write(object, descriptor, value, strict) => {
                // Exotic definitions can expose the spelling to a trap.
                // Use the same descriptor dispatch as for an existing key.
                if jillclimb_descriptor_value::requires_dispatch(batch.kind(object)?) {
                    batch.commit();
                    let step = pin!(jillclimb_property_definition::partial(
                        host, budget, heap, object, key, descriptor
                    ))
                    .await?;
                    return definition(step, value, strict);
                }
                let written = batch.commit_define(host, budget, object, key, descriptor)?;
                assigned(written, value, strict)
            }
            Decision::Delete(object, strict) => {
                // A configurable property already has a published, interned
                // key. Release the scratch name before changing that property.
                let own = batch.own(host, budget, object, key)?;
                if let Err(stop) = budget.poll(host) {
                    return Err(stop.fault());
                }
                let deleted = match own {
                    None => true,
                    Some(desc) if desc.configurable => {
                        drop(batch);
                        heap.delete(host, budget, object, key)?
                    }
                    Some(_) => false,
                };
                assigned(deleted, Value::Boolean(deleted), strict)
            }
        };
        Ok(Reply::bind(issuer, step))
    }

    async fn prepare<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: PropertyKey,
    ) -> Result<Prepared, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = key.value();
        heap.check_value(name)?;
        if matches!(self.action, Action::ResolveKey) {
            return Ok(Prepared::Direct(Direct::Key));
        }
        heap.check_value(self.receiver)?;
        if let Action::Delete { strict } = self.action {
            // Deletion never consults a prototype.
            if let Value::Object(id) = self.receiver {
                if matches!(heap.kind(id)?, ObjectKind::Proxy { .. }) {
                    return Ok(Prepared::Selected(Selection::Proxy(id)));
                }
                return Ok(Prepared::Direct(Direct::Delete(id, strict)));
            }
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut batch = heap.batch();
            let id = to_object_in(host, budget, &mut batch, self.receiver)?
                .ok_or(Fault::InvalidState)?;
            return batch
                .delete(host, budget, id, key)
                .map(|deleted| Prepared::Direct(Direct::Deleted(deleted, strict)));
        }
        if let Action::Define(value) = self.action {
            let Value::Object(id) = self.receiver else {
                return Err(Fault::InvalidState);
            };
            return Ok(Prepared::Direct(Direct::Define(id, value)));
        }
        // A primitive wrapper is dropped before any key can be published.
        let selection = pin!(jillclimb_access::select_v(
            host,
            budget,
            heap,
            self.base(),
            key
        ))
        .await?
        .ok_or(Fault::InvalidState)?;
        Ok(Prepared::Selected(selection))
    }

    /// Keep descriptor and guest call temporaries off the stack while
    /// selection polls the host or walks the prototype chain.
    fn selected<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        key: PropertyKey,
        prepared: &Prepared,
    ) -> Result<Decision, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let selection = match *prepared {
            Prepared::Direct(action) => return Ok(action.decide(key)),
            Prepared::Selected(selection) => selection,
        };
        // ECMA-262 10.4.6.9 rejects [[Set]] irrespective of the receiver.
        if matches!(selection, Selection::Namespace(_))
            && let Action::Set { value, strict } | Action::SetFrom { value, strict, .. } =
                self.action
        {
            return Ok(Decision::Step(assigned(false, value, strict)));
        }
        let own = match selection {
            Selection::Namespace(PropertyRead::Uninitialized) => {
                return Ok(Decision::Step(CallStep::Complete(BuiltinStep::Error(
                    ErrorKind::Reference,
                ))));
            }
            Selection::Proxy(owner) => return self.intercept(heap, owner, key.into()),
            Selection::Indexed(owner, index) => {
                if index == Index::Invalid
                    && let Action::Set { strict, .. } | Action::SetFrom { strict, .. } = self.action
                    && (strict || self.receiver == Value::Object(owner))
                {
                    // Direct writes on mutable buffers coerce the value. On
                    // immutable buffers even inherited strict writes throw.
                    return self.intercept(heap, owner, key.into());
                }
                return Ok(Decision::Step(self.indexed(heap, owner, index)?));
            }
            Selection::Own(desc) | Selection::Namespace(PropertyRead::Present(desc)) => Some(desc),
            Selection::Absent | Selection::Namespace(PropertyRead::Absent) => None,
        };
        let (Action::Set { value, strict } | Action::SetFrom { value, strict, .. }) = self.action
        else {
            let got = own.map_or(Get::Value(Value::Undefined), Get::from_descriptor);
            return Ok(Decision::Step(got.step(self.receiver, &Reply::Getter)));
        };
        if let Action::SetFrom { base, .. } = self.action
            && let Value::Object(id) = self.receiver
            && jillclimb_descriptor_value::requires_dispatch(heap.kind(id)?)
        {
            // The original base controls setters and writability. An exotic
            // receiver controls its own descriptor and the final definition.
            return self.intercept(heap, base, key.into());
        }
        let write = jillclimb_access::prepare_descriptor(
            host,
            budget,
            heap,
            own,
            key,
            value,
            self.receiver,
        )?;
        Ok(match write {
            Set::Reject => Decision::Step(assigned(false, value, strict)),
            Set::Setter(callee) => Decision::Step(setter(callee, self.receiver, value)),
            Set::Define {
                object, descriptor, ..
            } => Decision::Write(object, descriptor, value, strict),
        })
    }

    fn indexed<H>(
        self,
        heap: &Heap<H>,
        owner: ObjectId,
        index: Index,
    ) -> Result<CallStep<Reply>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Index::At(i) = index else {
            let result = match self.action {
                Action::Get | Action::GetFrom(_) => Value::Undefined,
                Action::Set { value, .. } | Action::SetFrom { value, .. } => value,
                Action::ResolveKey | Action::Delete { .. } | Action::Define(_) => {
                    return Err(Fault::InvalidState);
                }
            };
            return Ok(CallStep::Complete(BuiltinStep::Return(result)));
        };
        // Bounds depend on the current buffer. Forward an exact numeric
        // index so an inherited element needs no retained string allocation.
        let index = ReflectKey::Index(Length::new(i).ok_or(Fault::InvalidState)?);
        self.reflect(heap, owner, index)
    }

    fn intercept<H>(
        self,
        heap: &Heap<H>,
        owner: ObjectId,
        name: ReflectKey,
    ) -> Result<Decision, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if matches!(heap.kind(owner)?, ObjectKind::Proxy { slots: None, .. }) {
            return Ok(Decision::Revoked);
        }
        Ok(Decision::Publish(self.reflect(heap, owner, name)?))
    }

    fn reflect<H>(
        self,
        heap: &Heap<H>,
        owner: ObjectId,
        name: ReflectKey,
    ) -> Result<CallStep<Reply>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (method, phase) = match self.action {
            Action::Get | Action::GetFrom(_) => (
                Reflect::Get {
                    key: name,
                    receiver: Some(self.receiver),
                },
                Reply::Getter,
            ),
            Action::Set { value, strict } | Action::SetFrom { value, strict, .. } => (
                Reflect::Set {
                    key: name,
                    value,
                    receiver: Some(self.receiver),
                },
                Reply::Checked {
                    value: Some(value),
                    strict,
                },
            ),
            Action::Delete { strict } => (
                Reflect::DeleteProperty(name),
                Reply::Checked {
                    value: None,
                    strict,
                },
            ),
            Action::ResolveKey | Action::Define(_) => return Err(Fault::InvalidState),
        };
        jillclimb_proxy_trap::reflect(heap, owner, method, phase)
    }
}

/// Reads and writes check the receiver before any observable key conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    receiver: Value,
    key: Value,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    budget.check(host)?;
    let reference = Reference { receiver, action };
    if reference.invalid() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    integers.check_account(budget)?;
    heap.check_value(reference.base())?;
    heap.check_value(receiver)?;
    let step = pin!(jillclimb_primitive::begin(
        host,
        budget,
        heap,
        key,
        Hint::String
    ))
    .await?;
    let mut inline = None;
    let next = pin!(reference.converted(host, budget, heap, integers, &mut inline, step)).await;
    let step = match next {
        Ok(Converted::Existing(key)) => {
            pin!(resolved(host, budget, heap, receiver, key, action)).await
        }
        Ok(Converted::Stage(name)) => pin!(reference.staged(host, budget, heap, name)).await,
        Ok(Converted::Step(step)) => return Ok(step),
        Err(error) => return Err(error),
    };
    step.map(|step| step.map_resume(Resume::from))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let step = match resume.0 {
        Progress::Key(pending, state) => {
            heap.check_payer(budget)?;
            integers.check_account(budget)?;
            let reference = pending.enter(integers)?.enter(heap)?;
            let step = pin!(jillclimb_primitive::resume(
                host, budget, heap, state, result
            ))
            .await?;
            let mut inline = None;
            let next =
                pin!(reference.converted(host, budget, heap, integers, &mut inline, step)).await;
            match next {
                Ok(Converted::Existing(key)) => {
                    let Reference { receiver, action } = reference;
                    pin!(resolved(host, budget, heap, receiver, key, action)).await
                }
                Ok(Converted::Stage(name)) => {
                    pin!(reference.staged(host, budget, heap, name)).await
                }
                Ok(Converted::Step(step)) => return Ok(step),
                Err(error) => return Err(error),
            }
        }
        Progress::Access(ready) => pin!(resume_resolved(host, budget, heap, ready, result)).await,
    };
    step.map(|step| step.map_resume(Resume::from))
}

pub async fn resume_resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resolved,
    result: Result<Value, Value>,
) -> Result<CallStep<Resolved>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    match resume.0 {
        Phase::Reply(owner, _) => owner.enter(heap)?,
        Phase::Define { next, .. } => next.check_heap(heap)?,
    }
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let value = match resume.0 {
        Phase::Reply(_, Reply::Getter) => value,
        Phase::Reply(_, Reply::Setter(assigned)) => assigned,
        Phase::Reply(
            _,
            Reply::Checked {
                value: original,
                strict,
            },
        ) => {
            let Value::Boolean(written) = value else {
                return Err(Fault::InvalidState);
            };
            return Ok(assigned(written, original.unwrap_or(value), strict));
        }
        Phase::Define {
            value: assigned,
            strict,
            next,
        } => {
            let step = pin!(jillclimb_property_definition::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return definition(step, assigned, strict);
        }
    };
    Ok(CallStep::Complete(BuiltinStep::Return(value)))
}

const fn setter(callee: ObjectId, receiver: Value, value: Value) -> CallStep<Reply> {
    CallStep::Call {
        callee,
        receiver,
        args: Arguments::One(value),
        resume: Reply::Setter(value),
    }
}

/// Operate on an already-converted key. Getter and setter calls always
/// receive the original receiver, even when it is a primitive value.
pub async fn resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    key: PropertyKey,
    action: Action,
) -> Result<CallStep<Resolved>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.check(host)?;
    let reference = Reference { receiver, action };
    if reference.invalid() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    heap.check_value(reference.base())?;
    heap.check_value(receiver)?;
    // Borrow the lookup and its decision in place. Moving both creates
    // large temporaries when the guest resumes a property write.
    let prepared = pin!(reference.prepare(host, budget, heap, key)).await;
    let selected = match prepared {
        Ok(ref prepared) => reference.selected(host, budget, heap, key, prepared),
        Err(fault) => return Err(fault),
    };
    let decision = match selected {
        Ok(ref decision) => decision,
        Err(fault) => return Err(fault),
    };
    budget.check(host)?;
    let (object, update, value, strict) = match *decision {
        Decision::Revoked => return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await,
        Decision::Step(step) | Decision::Publish(step) => return Reply::issue(heap, step),
        Decision::Delete(id, strict) => {
            let deleted = heap.delete(host, budget, id, key)?;
            return Ok(assigned(deleted, Value::Boolean(deleted), strict));
        }
        Decision::Write(object, update, value, strict) => (object, update, value, strict),
    };
    let step = pin!(jillclimb_property_definition::partial(
        host, budget, heap, object, key, update
    ))
    .await?;
    definition(step, value, strict)
}

fn definition<E>(
    step: CallStep<jillclimb_property_definition::Resume>,
    value: Value,
    strict: bool,
) -> Result<CallStep<Resolved>, Fault<E>> {
    if let CallStep::Complete(BuiltinStep::Return(result)) = step {
        let Value::Boolean(written) = result else {
            return Err(Fault::InvalidState);
        };
        return Ok(assigned(written, value, strict));
    }
    Ok(step.map_resume(|next| {
        Resolved(Phase::Define {
            value,
            strict,
            next,
        })
    }))
}

const fn assigned<R>(written: bool, value: Value, strict: bool) -> CallStep<R>
where
    R: Copy,
{
    CallStep::Complete(if !written && strict {
        TYPE_ERROR
    } else {
        BuiltinStep::Return(value)
    })
}

pub async fn new_object<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(create(
        host,
        budget,
        heap,
        ObjectKind::Ordinary,
        Intrinsic::ObjectPrototype,
    ))
    .await
}

pub async fn new_array<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(create(
        host,
        budget,
        heap,
        ObjectKind::Array {
            length: 0,
            writable: true,
        },
        Intrinsic::ArrayPrototype,
    ))
    .await
}

async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    kind: ObjectKind,
    prototype: Intrinsic,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(prototype)?;
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let mut batch = heap.batch();
    let id = batch.create_object(host, budget, kind, Some(prototype))?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(id)))
}
