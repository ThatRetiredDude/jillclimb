//! Property references, assignment and object literals for the interpreter.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection, Set};
use jillclimb_bigint::BigInt;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PropertyRead};
use jillclimb_intrinsic::{Intrinsic, ReflectMethod};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_property::{Descriptor, Partial};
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
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Key(Reference, jillclimb_primitive::Resume),
    Getter,
    Setter(Value),
    Checked {
        value: Option<Value>,
        strict: bool,
    },
    Define {
        value: Value,
        strict: bool,
        next: jillclimb_property_definition::Resume,
    },
}

/// Finish the name lookup before polling an operation that reserves
/// storage or defines a property. Only the key or read result survives.
enum Lookup<'a> {
    Existing(PropertyKey),
    Stage(Spelling<'a>),
    Read(Get),
    Indexed(ObjectId, Index),
    Error(ErrorKind),
}

enum Spelling<'a> {
    Integer(BigInt<'a>),
    Inline(&'a [u16]),
}

/// Finish polling and drop any primitive wrapper before applying a
/// descriptor. Neither operation needs the other's native poll frame.
enum Prepared {
    Key,
    Define(ObjectId, Value),
    Delete(ObjectId, bool),
    Deleted(bool, bool),
    Selected(Selection),
}

/// Whether a key staged in a heap batch escapes through a guest call
/// or must be published atomically with an own data property.
enum Decision {
    Revoked,
    Step(CallStep<Resume>),
    Publish(CallStep<Resume>),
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

    async fn converted<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &BigInts<H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Key(self, next))));
        };
        let inline;
        let lookup = if let Some(lookup) = self.stored_key(host, budget, integers, value)? {
            lookup
        } else {
            inline = Text::new(value)?;
            let Some(text) = &inline else {
                return Err(Fault::InvalidState);
            };
            pin!(self.spelling(host, budget, heap, text)).await?
        };
        match lookup {
            Lookup::Read(get) => Ok(get.step(self.receiver, &Resume(Phase::Getter))),
            Lookup::Indexed(owner, index) => self.indexed(heap, owner, index),
            Lookup::Error(error) => Ok(CallStep::Complete(BuiltinStep::Error(error))),
            Lookup::Existing(key) => {
                pin!(resolved(
                    host,
                    budget,
                    heap,
                    self.receiver,
                    key,
                    self.action
                ))
                .await
            }
            Lookup::Stage(name) => pin!(self.staged(host, budget, heap, name)).await,
        }
    }

    /// Handle keys with existing storage. Otherwise charge for one
    /// inline spelling and let the caller own its text.
    fn stored_key<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        integers: &'a BigInts<H>,
        key: Value,
    ) -> Result<Option<Lookup<'a>>, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        if let Value::BigInt(id) = key {
            let integer = integers.get(id)?;
            return Ok(Some(Lookup::Stage(Spelling::Integer(integer))));
        }
        budget.check(host)?;
        if self.invalid() {
            return Ok(Some(Lookup::Error(ErrorKind::Type)));
        }
        if let Some(property) = PropertyKey::from_value(key) {
            return Ok(Some(Lookup::Existing(property)));
        }
        budget.charge(host, Resource::Fuel, 1)?;
        Ok(None)
    }

    async fn spelling<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        spelling: &'a Text,
    ) -> Result<Lookup<'a>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = spelling.inline().ok_or(Fault::InvalidState)?;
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
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let units = match spelling {
            Spelling::Integer(integer) => jillclimb_bigint_format::capacity(integer, 10)?,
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
        let mut batch = heap.batch();
        let name = match spelling {
            Spelling::Integer(integer) => {
                pin!(jillclimb_bigint_format::format_in(
                    host, budget, &mut batch, integer, 10
                ))
                .await
            }
            Spelling::Inline(name) => batch.intern(host, budget, name),
        }?;
        let key = PropertyKey::String(name);
        let prepared = pin!(self.prepare(host, budget, &mut batch, key)).await?;
        let decision = self.selected(host, budget, &batch, key, &prepared)?;
        if let Err(stop) = budget.poll(host) {
            return Err(stop.fault());
        }
        let step = match decision {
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
        Ok(step)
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
            return Ok(Prepared::Key);
        }
        heap.check_value(self.receiver)?;
        if let Action::Delete { strict } = self.action {
            // Deletion never consults a prototype.
            if let Value::Object(id) = self.receiver {
                if matches!(heap.kind(id)?, ObjectKind::Proxy { .. }) {
                    return Ok(Prepared::Selected(Selection::Proxy(id)));
                }
                return Ok(Prepared::Delete(id, strict));
            }
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut batch = heap.batch();
            let id = to_object_in(host, budget, &mut batch, self.receiver)?
                .ok_or(Fault::InvalidState)?;
            return batch
                .delete(host, budget, id, key)
                .map(|deleted| Prepared::Deleted(deleted, strict));
        }
        if let Action::Define(value) = self.action {
            let Value::Object(id) = self.receiver else {
                return Err(Fault::InvalidState);
            };
            return Ok(Prepared::Define(id, value));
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
        let name = key.value();
        let selection = match *prepared {
            Prepared::Key => {
                return Ok(Decision::Publish(CallStep::Complete(BuiltinStep::Return(
                    name,
                ))));
            }
            Prepared::Define(id, value) => {
                return Ok(Decision::Write(
                    id,
                    Descriptor::data(value).into(),
                    value,
                    true,
                ));
            }
            Prepared::Delete(id, strict) => return Ok(Decision::Delete(id, strict)),
            Prepared::Deleted(deleted, strict) => {
                return Ok(Decision::Step(assigned(
                    deleted,
                    Value::Boolean(deleted),
                    strict,
                )));
            }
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
            Selection::Proxy(owner) => return self.intercept(heap, owner, name),
            Selection::Indexed(owner, index) => {
                if index == Index::Invalid
                    && let Action::Set { strict, .. } | Action::SetFrom { strict, .. } = self.action
                    && (strict || self.receiver == Value::Object(owner))
                {
                    // Direct writes on mutable buffers coerce the value. On
                    // immutable buffers even inherited strict writes throw.
                    return self.intercept(heap, owner, name);
                }
                return Ok(Decision::Step(self.indexed(heap, owner, index)?));
            }
            Selection::Own(desc) | Selection::Namespace(PropertyRead::Present(desc)) => Some(desc),
            Selection::Absent | Selection::Namespace(PropertyRead::Absent) => None,
        };
        let (Action::Set { value, strict } | Action::SetFrom { value, strict, .. }) = self.action
        else {
            let got = own.map_or(Get::Value(Value::Undefined), Get::from_descriptor);
            return Ok(Decision::Step(
                got.step(self.receiver, &Resume(Phase::Getter)),
            ));
        };
        if let Action::SetFrom { base, .. } = self.action
            && let Value::Object(id) = self.receiver
            && jillclimb_descriptor_value::requires_dispatch(heap.kind(id)?)
        {
            // The original base controls setters and writability. An exotic
            // receiver controls its own descriptor and the final definition.
            return self.intercept(heap, base, name);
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
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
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
        let index = Value::Number(Length::new(i).ok_or(Fault::InvalidState)?.number());
        self.reflect(heap, owner, index)
    }

    fn intercept<H>(
        self,
        heap: &Heap<H>,
        owner: ObjectId,
        name: Value,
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
        name: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = Value::Object(owner);
        let (method, args, phase) = match self.action {
            Action::Get | Action::GetFrom(_) => (
                ReflectMethod::Get,
                Arguments::Three([target, name, self.receiver]),
                Phase::Getter,
            ),
            Action::Set { value, strict } | Action::SetFrom { value, strict, .. } => (
                ReflectMethod::Set,
                Arguments::Four([target, name, value, self.receiver]),
                Phase::Checked {
                    value: Some(value),
                    strict,
                },
            ),
            Action::Delete { strict } => (
                ReflectMethod::DeleteProperty,
                Arguments::Two([target, name]),
                Phase::Checked {
                    value: None,
                    strict,
                },
            ),
            Action::ResolveKey | Action::Define(_) => return Err(Fault::InvalidState),
        };
        jillclimb_proxy_trap::reflect(heap, method, args, Resume(phase))
    }
}

/// Reads and writes check the receiver before any observable key conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    receiver: Value,
    key: Value,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.check(host)?;
    let reference = Reference { receiver, action };
    if reference.invalid() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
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
    pin!(reference.converted(host, budget, heap, integers, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if let Phase::Key(reference, state) = resume.0 {
        let step = pin!(jillclimb_primitive::resume(
            host, budget, heap, state, result
        ))
        .await?;
        return pin!(reference.converted(host, budget, heap, integers, step)).await;
    }
    pin!(resume_resolved(host, budget, heap, resume, result)).await
}

pub async fn resume_resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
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
        Phase::Getter => value,
        Phase::Setter(assigned) => assigned,
        Phase::Checked {
            value: original,
            strict,
        } => {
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
        Phase::Key(..) => return Err(Fault::InvalidState),
    };
    Ok(CallStep::Complete(BuiltinStep::Return(value)))
}

const fn setter(callee: ObjectId, receiver: Value, value: Value) -> CallStep<Resume> {
    CallStep::Call {
        callee,
        receiver,
        args: Arguments::One(value),
        resume: Resume(Phase::Setter(value)),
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
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let reference = Reference { receiver, action };
    if reference.invalid() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    heap.check_value(reference.base())?;
    heap.check_value(receiver)?;
    let prepared = pin!(reference.prepare(host, budget, heap, key)).await?;
    let decision = reference.selected(host, budget, heap, key, &prepared)?;
    budget.check(host)?;
    let (object, update, value, strict) = match decision {
        Decision::Revoked => return pin!(jillclimb_proxy_trap::revoked(host, budget, heap)).await,
        Decision::Step(step) | Decision::Publish(step) => return Ok(step),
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
) -> Result<CallStep<Resume>, Fault<E>> {
    if let CallStep::Complete(BuiltinStep::Return(result)) = step {
        let Value::Boolean(written) = result else {
            return Err(Fault::InvalidState);
        };
        return Ok(assigned(written, value, strict));
    }
    Ok(step.map_resume(|next| {
        Resume(Phase::Define {
            value,
            strict,
            next,
        })
    }))
}

const fn assigned(written: bool, value: Value, strict: bool) -> CallStep<Resume> {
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
