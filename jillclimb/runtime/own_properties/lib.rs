//! Collect ordered own properties for Object and Reflect.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_like::{array_from_list, list_capacity};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_descriptor_value::from_descriptor;
use jillclimb_heap::{Heap, HeapHost, Keys, ObjectKind, PropertyRead, snapshot_keys};
use jillclimb_intrinsic::{Intrinsic, ReflectMethod};
use jillclimb_key_list::Array;
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_proxy_trap::reflect;
use jillclimb_to_object::to_object_in;
use jillclimb_value::{ObjectId, PropertyKey, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Properties {
    AllKeys,
    Names,
    Symbols,
    Keys,
    Entries,
    Values,
    Descriptors,
}

impl Properties {
    /// These operations never invoke `[[GetOwnProperty]]`.
    const fn keys_only(self) -> bool {
        matches!(self, Self::Names | Self::Symbols | Self::AllKeys)
    }

    const fn includes(self, key: PropertyKey, enumerable: bool) -> bool {
        match self {
            Self::AllKeys | Self::Descriptors => true,
            Self::Names => matches!(key, PropertyKey::String(_)),
            Self::Symbols => matches!(key, PropertyKey::Symbol(_)),
            Self::Keys | Self::Entries | Self::Values => {
                enumerable && matches!(key, PropertyKey::String(_))
            }
        }
    }

    fn capacity(
        self,
        count: usize,
        virtual_keys: usize,
        box_target: bool,
    ) -> Option<(usize, usize)> {
        let (mut slots, mut units) = if self == Self::Descriptors {
            // One result object with a data property per complete descriptor.
            let slots = count.checked_mul(jillclimb_descriptor_value::SLOTS.checked_add(1)?)?;
            (
                slots.checked_add(1)?,
                count.checked_mul(jillclimb_descriptor_value::UNITS)?,
            )
        } else {
            list_capacity(count)?
        };
        if self == Self::Entries {
            let (pair_slots, pair_units) = list_capacity(2)?;
            slots = slots.checked_add(count.checked_mul(pair_slots)?)?;
            units = units.checked_add(count.checked_mul(pair_units)?)?;
        }
        // A virtual key is "length" or a decimal index up to ten units long.
        slots = slots
            .checked_add(virtual_keys)?
            .checked_add(usize::from(box_target))?;
        units = units.checked_add(virtual_keys.checked_mul(10)?)?;
        Some((slots, units))
    }
}

/// Own keys are captured once. Descriptors and values are observed in
/// order and can change during any earlier trap or getter.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    const fn keys(self) -> Option<Keys> {
        match self.0 {
            Phase::List(..) => None,
            Phase::Descriptor(scan, _) | Phase::Value(scan) => Some(scan.keys),
        }
    }

    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(keys) = self.keys() {
            keys.release(budget, heap)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    List(ObjectId, Properties),
    Descriptor(Scan, PropertyKey),
    Value(Scan),
}

impl Phase {
    async fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let scan = match self {
            Self::List(source, selection) => {
                let list = Array::new(heap, value)?;
                let keys = pin!(list.capture(host, budget, heap, &[])).await?;
                return pin!(Scan::begin(
                    host, budget, heap, source, keys, selection, true
                ))
                .await;
            }
            Self::Value(mut scan) => {
                scan.stage(host, budget, heap, Descriptor::data(value))?;
                scan
            }
            Self::Descriptor(mut scan, key) => {
                if let Some(desc) = jillclimb_proxy_trap::descriptor(host, budget, heap, value)?
                    && scan.selection.includes(key, desc.enumerable)
                {
                    if matches!(scan.selection, Properties::Entries | Properties::Values) {
                        // A proxy's [[Get]] is independent of its own descriptor.
                        return reflect(
                            heap,
                            ReflectMethod::Get,
                            Arguments::Two([Value::Object(scan.source), key.value()]),
                            Resume(Self::Value(scan)),
                        );
                    }
                    scan.stage(host, budget, heap, desc)?;
                }
                scan
            }
        };
        pin!(scan.collect(host, budget, heap)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    source: ObjectId,
    keys: Keys,
    selection: Properties,
    count: usize,
    intercept: bool,
}

impl Scan {
    async fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: ObjectId,
        keys: Keys,
        selection: Properties,
        intercept: bool,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let scan = Self {
            source,
            keys,
            selection,
            count: 0,
            intercept,
        };
        let mut scope = KeyScope::new(keys, budget, heap)?;
        let (budget, heap) = scope.parts();
        let step = pin!(scan.collect(host, budget, heap)).await;
        scope.finish(step)
    }

    fn stage<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        descriptor: Descriptor,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.keys.stage(host, budget, heap, descriptor.into())?;
        self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    async fn collect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(key) = self.keys.next(host, budget, heap)? {
            if !self.selection.includes(key, true) {
                continue;
            }
            if self.selection.keys_only() {
                // These operations do not check whether the property exists.
                self.stage(host, budget, heap, Descriptor::data(Value::Undefined))?;
                continue;
            }
            if self.intercept {
                return reflect(
                    heap,
                    ReflectMethod::GetOwnPropertyDescriptor,
                    Arguments::Two([Value::Object(self.source), key.value()]),
                    Resume(Phase::Descriptor(self, key)),
                );
            }
            let Some(descriptor) = heap.own(host, budget, self.source, key)? else {
                continue;
            };
            if !self.selection.includes(key, descriptor.enumerable) {
                continue;
            }
            if matches!(self.selection, Properties::Entries | Properties::Values)
                && let Kind::Accessor {
                    get: Some(callee), ..
                } = descriptor.kind
            {
                return Ok(CallStep::Call {
                    callee,
                    receiver: Value::Object(self.source),
                    args: Arguments::None,
                    resume: Resume(Phase::Value(self)),
                });
            }
            self.stage(host, budget, heap, descriptor)?;
        }
        let (slots, units) = self
            .selection
            .capacity(self.count, 0, false)
            .ok_or(Fault::Overflow)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let mut result = Output::new(host, budget, &mut batch, self.selection)?;
        self.keys.rewind();
        while let Some(key) = self.keys.next(host, budget, &batch)? {
            if let Some(update) = self.keys.staged(&batch)? {
                result.push(host, budget, &mut batch, key, update.complete())?;
            }
        }
        budget.check(host)?;
        batch.commit();
        Ok(Complete(BuiltinStep::Return(Value::Object(result.id))))
    }
}

struct Output {
    id: ObjectId,
    index: u32,
    selection: Properties,
}

impl Output {
    fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        selection: Properties,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let id = if selection == Properties::Descriptors {
            let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
            heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?
        } else {
            array_from_list(host, budget, heap, &[])?
        };
        Ok(Self {
            id,
            index: 0,
            selection,
        })
    }

    fn push<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: PropertyKey,
        descriptor: Descriptor,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let item = materialize(host, budget, heap, self.selection, key, descriptor)?;
        let output_key = if self.selection == Properties::Descriptors {
            key
        } else {
            let name = heap.intern_index(host, budget, self.index)?;
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
            PropertyKey::String(name)
        };
        if !heap.define(
            host,
            budget,
            self.id,
            output_key,
            Descriptor::data(item).into(),
        )? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Value,
    selection: Properties,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if let Value::Object(source) = target {
        if jillclimb_descriptor_value::requires_dispatch(heap.kind(source)?) {
            return reflect(
                heap,
                ReflectMethod::OwnKeys,
                Arguments::One(target),
                Resume(Phase::List(source, selection)),
            );
        }
        if matches!(selection, Properties::Entries | Properties::Values) {
            let keys = pin!(snapshot_keys(host, budget, heap, source, &[])).await?;
            return pin!(Scan::begin(
                host, budget, heap, source, keys, selection, false
            ))
            .await;
        }
    }
    let step = pin!(own_properties(host, budget, heap, target, selection)).await?;
    Ok(Complete(step))
}

pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    let scope = KeyScope::optional(state.keys(), budget, heap);
    async move {
        let mut scope = scope?;
        let (budget, heap) = scope.parts();
        budget.charge(host, Resource::Fuel, 1)?;
        let value = match result {
            Ok(value) => value,
            Err(value) => {
                heap.check_value(value)?;
                return scope.finish(Ok(Complete(BuiltinStep::Throw(value))));
            }
        };
        heap.check_value(value)?;
        let step = pin!(state.0.advance(host, budget, heap, value)).await;
        scope.finish(step)
    }
}

/// Reserve once, then build a private result without invoking guest code.
/// Reflect must require an object before calling with `AllKeys`.
pub async fn own_properties<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Value,
    selection: Properties,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.check_value(target)?;
    if matches!(target, Value::Undefined | Value::Null) {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    let (count, virtual_keys) = if let Value::Object(id) = target {
        let count = heap.own_key_count(host, budget, id)?;
        let kind = heap.kind(id)?;
        let virtual_keys = if let ObjectKind::String(text) = kind {
            heap.string(text)?
                .len()
                .checked_add(1)
                .ok_or(Fault::Overflow)?
        } else {
            usize::from(matches!(kind, ObjectKind::Array { .. }))
        };
        (count, virtual_keys)
    } else if let Value::String(text) = target {
        let count = heap
            .string(text)?
            .len()
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        (count, count)
    } else {
        (0, 0)
    };
    let (slots, units) = selection
        .capacity(count, virtual_keys, !matches!(target, Value::Object(_)))
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let object = to_object_in(host, budget, &mut batch, target)?.ok_or(Fault::InvalidState)?;
    let mut result = Output::new(host, budget, &mut batch, selection)?;
    let mut cursor = batch.own_keys(host, budget, object)?;
    while let Some(key) = cursor.next(host, budget, &mut batch)? {
        if !selection.includes(key, true) {
            continue;
        }
        let descriptor = if selection.keys_only() {
            // Namespace keys exist even before their bindings initialize.
            Descriptor::data(Value::Undefined)
        } else {
            match batch.read_own(host, budget, object, key)? {
                PropertyRead::Present(desc) => desc,
                PropertyRead::Uninitialized => return Ok(BuiltinStep::Error(ErrorKind::Reference)),
                PropertyRead::Absent => return Err(Fault::InvalidState),
            }
        };
        if !selection.includes(key, descriptor.enumerable) {
            continue;
        }
        result.push(host, budget, &mut batch, key, descriptor)?;
    }
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(result.id)))
}

fn materialize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selection: Properties,
    key: PropertyKey,
    descriptor: Descriptor,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = key.value();
    match selection {
        Properties::Keys | Properties::AllKeys | Properties::Names | Properties::Symbols => {
            Ok(name)
        }
        Properties::Descriptors => Ok(Value::Object(from_descriptor(
            host, budget, heap, descriptor,
        )?)),
        Properties::Entries | Properties::Values => {
            let value = match descriptor.kind {
                Kind::Data { value, .. } => value,
                Kind::Accessor { get: None, .. } => Value::Undefined,
                // Call begin instead to run guest getters on VM frames.
                Kind::Accessor { get: Some(_), .. } => return Err(Fault::Unsupported),
            };
            if selection == Properties::Entries {
                Ok(Value::Object(array_from_list(
                    host,
                    budget,
                    heap,
                    &[name, value],
                )?))
            } else {
                Ok(value)
            }
        }
    }
}
