//! Callable metadata, bound function creation and iterative forwarding.
#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Partial;
use jillclimb_proxy_trap::Reflect;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const PREFIX: &[u8; 6] = b"bound ";

/// Only the variadic tail stays on the VM stack. Prototype and metadata
/// getters cannot replace the bound receiver or change the argument count.
#[derive(Clone, Copy, Debug)]
pub struct Bind {
    receiver: Value,
    count: usize,
    prototype: Prototype,
    read: ReadMetadata,
}

impl Bind {
    async fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        input: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = self.read.target.enter(heap)?;
        let prototype = match self.prototype {
            Prototype::Pending => {
                if let Value::Object(parent) = input {
                    Some(parent)
                } else if matches!(input, Value::Null) {
                    None
                } else {
                    return Err(Fault::InvalidState);
                }
            }
            Prototype::Ready(parent) => parent,
        };
        let step = pin!(self.read.advance(host, budget, heap, input)).await?;
        let Metadata {
            host,
            budget,
            heap,
            fields: metadata,
        } = match step {
            MetadataStep::Ready(metadata) => metadata,
            MetadataStep::Invoke(step) => {
                return Ok(step.map_resume(|read| Self {
                    prototype: Prototype::Ready(prototype),
                    read,
                    ..self
                }));
            }
        };
        let count = u32::try_from(args.len()).map_err(|_| Fault::Overflow)?;
        let name = metadata.name;
        let size = if let Some(id) = name {
            heap.string(id)?.len()
        } else {
            0
        };
        let width = PREFIX.len().checked_add(size).ok_or(Fault::Overflow)?;
        // Object, receiver, display name, two property keys and two descriptors.
        let slots = args
            .len()
            .checked_add(const { 2 + Fields::SLOTS })
            .ok_or(Fault::Overflow)?;
        let units = width
            .checked_add(Fields::KEY_UNITS)
            .ok_or(Fault::Overflow)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let object =
            batch.create_bound_function(host, budget, target, prototype, self.receiver, args)?;
        let name = batch.create_string(host, budget, width, |strings, output, budget| {
            let (prefix, suffix) = output.split_first_chunk_mut::<6>().ok_or(Fault::Capacity)?;
            *prefix = PREFIX.map(u16::from);
            if let Some(id) = name {
                let source = strings.get(id).ok_or(Fault::InvalidState)?;
                if suffix.len() != source.len() {
                    return Err(Fault::Capacity);
                }
                for (to, from) in suffix.chunks_mut(256).zip(source.chunks(256)) {
                    budget.charge(host, Resource::Fuel, to.len())?;
                    to.copy_from_slice(from);
                }
            }
            Ok(width)
        })?;
        Fields {
            name: Some(name),
            length: (metadata.length - f64::from(count)).max(0.0),
        }
        .define(host, budget, &mut batch, object)?;
        budget.check(host)?;
        batch.commit();
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
            object,
        ))))
    }
}

#[derive(Clone, Copy, Debug)]
enum Prototype {
    Pending,
    Ready(Option<ObjectId>),
}

/// Read an own length, then a possibly inherited name. Each continuation
/// retains its target. The caller handles abrupt guest completions.
#[derive(Clone, Copy, Debug)]
pub struct ReadMetadata {
    target: PendingGetter<ObjectId>,
    next: Next,
}

impl ReadMetadata {
    pub fn new<H>(heap: &mut Heap<H>, target: ObjectId) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if !heap.kind(target)?.is_callable() {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            target: heap.suspend_getter(target)?,
            next: Next::Own,
        })
    }

    pub async fn advance<'a, H>(
        mut self,
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
        mut input: Value,
    ) -> Result<MetadataStep<'a, H>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let target = self.target.enter(heap)?;
        budget.check(host)?;
        if !heap.kind(target)?.is_callable() {
            return Err(Fault::InvalidState);
        }
        let length_key = b"length".map(u16::from);
        let name_key = b"name".map(u16::from);
        loop {
            heap.check_value(input)?;
            let key: &[u16] = match self.next {
                Next::Own => {
                    if matches!(heap.kind(target)?, ObjectKind::Proxy { .. }) {
                        // Every realm installs this key on its original functions.
                        let key = heap
                            .find(host, budget, &length_key)?
                            .ok_or(Fault::InvalidState)?;
                        let step = jillclimb_proxy_trap::reflect(
                            heap,
                            target,
                            Reflect::GetOwnPropertyDescriptor(PropertyKey::String(key)),
                            Self {
                                next: Next::Descriptor,
                                ..self
                            },
                        )?;
                        return Ok(MetadataStep::Invoke(step));
                    }
                    self.next = Next::Length;
                    let desc = heap.own_units(host, budget, target, &length_key)?;
                    input = match desc.map(Get::from_descriptor) {
                        Some(Get::Getter(callee)) => {
                            return Ok(MetadataStep::Invoke(CallStep::Call {
                                callee,
                                receiver: Value::Object(target),
                                args: Arguments::None,
                                resume: self,
                            }));
                        }
                        Some(Get::Value(value)) => value,
                        None => Value::Undefined,
                    };
                    continue;
                }
                Next::Descriptor => {
                    self.next = Next::Length;
                    if matches!(input, Value::Undefined) {
                        continue;
                    }
                    if !matches!(input, Value::Object(_)) {
                        return Err(Fault::InvalidState);
                    }
                    &length_key
                }
                Next::Length => {
                    let length = if let Value::Number(n) = input
                        && n > 0.0
                    {
                        jillclimb_math::trunc(n)
                    } else {
                        0.0
                    };
                    self.next = Next::Name(length);
                    &name_key
                }
                Next::Name(length) => {
                    let name = if let Value::String(id) = input {
                        Some(id)
                    } else {
                        None
                    };
                    return Ok(MetadataStep::Ready(Metadata {
                        host,
                        budget,
                        heap,
                        fields: Fields { name, length },
                    }));
                }
            };
            let step = pin!(jillclimb_proxy_trap::read_named(
                host, budget, heap, target, key
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(MetadataStep::Invoke(step.map_resume(|()| self)));
            };
            input = value;
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Own,
    Descriptor,
    Length,
    Name(f64),
}

pub enum MetadataStep<'a, H: HeapHost> {
    Ready(Metadata<'a, H>),
    Invoke(CallStep<ReadMetadata>),
}

/// A completed name may be an interned string. Keep the issuing heap
/// and its payer borrowed through publication of the fresh function.
pub struct Metadata<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    fields: Fields,
}

impl<H: HeapHost> Metadata<'_, H> {
    pub async fn copy(
        self,
        kind: ObjectKind,
        prototype: Option<ObjectId>,
    ) -> Result<ObjectId, Fault<H::Error>> {
        if !kind.is_callable() {
            return Err(Fault::InvalidState);
        }
        let host = self.host;
        let budget = self.budget;
        pin!(
            self.heap
                .reserve(host, budget, const { Fields::SLOTS + 1 }, Fields::KEY_UNITS)
        )
        .await?;
        let mut batch = self.heap.batch();
        let object = batch.create_object(host, budget, kind, prototype)?;
        self.fields.define(host, budget, &mut batch, object)?;
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }
}

struct Fields {
    name: Option<StringId>,
    length: f64,
}

impl Fields {
    /// Two keys, two descriptors and space for a replacement name.
    const SLOTS: usize = 5;
    const KEY_UNITS: usize = "length".len() + "name".len();

    /// Install non-writable, non-enumerable and configurable own properties
    /// on a newly allocated function. The caller reserves the batch's storage.
    fn define<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        object: ObjectId,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = if let Some(id) = self.name {
            id
        } else {
            batch.intern_str(host, budget, "")?
        };
        for (key, value) in [
            ("length", Value::Number(self.length)),
            ("name", Value::String(name)),
        ] {
            let key = PropertyKey::String(batch.intern_str(host, budget, key)?);
            let descriptor = Partial {
                configurable: Some(true),
                ..Partial::value(value)
            };
            if !batch.define(host, budget, object, key, descriptor)? {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
    }
}

/// A bound target chain can be applied in two passes using a single
/// frame window. The first pass resolves identities and sizes the window.
/// Keep the original heap and resolved header through window preparation.
pub struct BoundCall<'a, H: HeapHost> {
    host: &'a H,
    heap: &'a Heap<H>,
    callee: ObjectId,
    receiver: Value,
    new_target: Option<ObjectId>,
    count: usize,
    outer: ObjectId,
}

impl<'a, H: HeapHost> BoundCall<'a, H> {
    pub fn new(
        host: &'a H,
        budget: &mut Budget,
        heap: &'a Heap<H>,
        outer: ObjectId,
        mut new_target: Option<ObjectId>,
        mut count: usize,
    ) -> Result<Self, Fault<H::Error>> {
        let mut callee = outer;
        let mut receiver = Value::Undefined;
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let kind = heap.kind(callee)?;
            let ObjectKind::BoundFunction {
                target,
                count: extra,
            } = kind
            else {
                if callee == outer || !kind.is_callable() {
                    return Err(Fault::InvalidState);
                }
                break;
            };
            if target.index() >= callee.index() {
                return Err(Fault::InvalidState);
            }
            if new_target.is_none() {
                receiver = heap.bound_argument(callee, 0)?;
            } else if new_target == Some(callee) {
                new_target = Some(target);
            }
            let extra = usize::try_from(extra).map_err(|_| Fault::Overflow)?;
            count = count.checked_add(extra).ok_or(Fault::Overflow)?;
            callee = target;
        }
        Ok(Self {
            host,
            heap,
            callee,
            receiver,
            new_target,
            count,
            outer,
        })
    }

    pub const fn callee(&self) -> ObjectId {
        self.callee
    }

    pub const fn receiver(&self) -> Value {
        self.receiver
    }

    pub const fn new_target(&self) -> Option<ObjectId> {
        self.new_target
    }

    pub const fn count(&self) -> usize {
        self.count
    }

    /// Place the original arguments last. Walk toward the innermost target
    /// filling successive prefixes without a scratch list or native recursion.
    pub fn fill(
        &self,
        budget: &mut Budget,
        window: &mut [Value],
        args: &[Value],
    ) -> Result<(), Fault<H::Error>> {
        let host = self.host;
        let heap = self.heap;
        budget.check(host)?;
        if window.len() != self.count {
            return Err(Fault::Capacity);
        }
        let prefix = self
            .count
            .checked_sub(args.len())
            .ok_or(Fault::InvalidState)?;
        let (mut window, suffix) = window.split_at_mut_checked(prefix).ok_or(Fault::Capacity)?;
        for (dst, src) in suffix.iter_mut().zip(args) {
            budget.charge(host, Resource::Fuel, 1)?;
            *dst = *src;
        }
        let mut callee = self.outer;
        while callee != self.callee {
            budget.charge(host, Resource::Fuel, 1)?;
            let ObjectKind::BoundFunction { target, count } = heap.kind(callee)? else {
                return Err(Fault::InvalidState);
            };
            if target.index() >= callee.index() {
                return Err(Fault::InvalidState);
            }
            let len = usize::try_from(count).map_err(|_| Fault::Overflow)?;
            let offset = window.len().checked_sub(len).ok_or(Fault::InvalidState)?;
            let (head, tail) = window.split_at_mut_checked(offset).ok_or(Fault::Capacity)?;
            for (slot, index) in tail.iter_mut().zip(1..=count) {
                budget.charge(host, Resource::Fuel, 1)?;
                *slot = heap.bound_argument(callee, index)?;
            }
            window = head;
            callee = target;
        }
        if !window.is_empty() {
            return Err(Fault::InvalidState);
        }
        budget.check(host)
    }
}

pub async fn bind<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<CallStep<Bind>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let Value::Object(target) = call.receiver else {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    };
    let kind = heap.kind(target)?;
    if call.new_target.is_some() || !kind.is_callable() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let receiver = call.arg(0);
    heap.check_value(receiver)?;
    let args = call.args.get(1..).unwrap_or_default();
    let mut pending = Bind {
        read: ReadMetadata::new(heap, target)?,
        prototype: Prototype::Pending,
        receiver,
        count: args.len(),
    };
    if matches!(kind, ObjectKind::Proxy { .. }) {
        return jillclimb_proxy_trap::reflect(heap, target, Reflect::GetPrototypeOf, pending);
    }
    pending.prototype = Prototype::Ready(heap.prototype(target)?);
    pin!(pending.advance(host, budget, heap, args, Value::Undefined)).await
}

/// The caller lends only the arguments following the original thisArg.
pub async fn resume_bind<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    resume: Bind,
    result: Result<Value, Value>,
) -> Result<CallStep<Bind>, Fault<H::Error>>
where
    H: HeapHost,
{
    resume.read.target.enter(heap)?;
    if args.len() != resume.count {
        return Err(Fault::InvalidState);
    }
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    match result {
        Ok(value) => pin!(resume.advance(host, budget, heap, args, value)).await,
        Err(thrown) => {
            heap.check_value(thrown)?;
            Ok(CallStep::Complete(BuiltinStep::Throw(thrown)))
        }
    }
}
