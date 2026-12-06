//! Collect ordered own properties for Object and Reflect.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use array_like::{array_from_list, list_capacity};
use call::CallStep::Complete;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use descriptor_value::from_descriptor;
use heap::{Heap, HeapHost, Keys, ObjectKind, snapshot_keys};
use intrinsic::Intrinsic;
use key_scope::KeyScope;
use policy::{Budget, Fault, Resource};
use property::{Descriptor, Kind};
use to_object::to_object_in;
use value::{ObjectId, PropertyKey, Value};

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
            let slots = count.checked_mul(descriptor_value::SLOTS.checked_add(1)?)?;
            (
                slots.checked_add(1)?,
                count.checked_mul(descriptor_value::UNITS)?,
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

/// Values of enumerable string properties are collected in the active
/// key list. No output objects escape if a getter throws.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    source: ObjectId,
    keys: Keys,
    selection: Properties,
    count: usize,
}

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.keys.release(budget, heap)
    }

    async fn collect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut returned: Option<Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let value = if let Some(value) = returned.take() {
                value
            } else {
                let Some(key) = self.keys.next(host, budget, heap)? else {
                    break;
                };
                if matches!(key, PropertyKey::Symbol(_)) {
                    continue;
                }
                // Earlier getters can delete, replace or hide a property
                // or make a previously hidden one enumerable.
                let Some(descriptor) = heap.own(host, budget, self.source, key)? else {
                    continue;
                };
                if !descriptor.enumerable {
                    continue;
                }
                match descriptor.kind {
                    Kind::Data { value, .. } => value,
                    Kind::Accessor { get: None, .. } => Value::Undefined,
                    Kind::Accessor {
                        get: Some(callee), ..
                    } => {
                        return Ok(CallStep::Call {
                            callee,
                            receiver: Value::Object(self.source),
                            args: Arguments::None,
                            resume: self,
                        });
                    }
                }
            };
            self.keys
                .stage(host, budget, heap, Descriptor::data(value).into())?;
            self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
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
    if matches!(selection, Properties::Entries | Properties::Values)
        && let Value::Object(source) = target
    {
        let keys = pin!(snapshot_keys(host, budget, heap, source, &[])).await?;
        let state = Resume {
            source,
            keys,
            selection,
            count: 0,
        };
        let mut scope = KeyScope::new(keys, budget, heap)?;
        let (budget, heap) = scope.parts();
        let step = pin!(state.collect(host, budget, heap, None)).await;
        return scope.finish(step);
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
    let scope = KeyScope::new(state.keys, budget, heap);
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
        let step = pin!(state.collect(host, budget, heap, Some(value))).await;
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
        let descriptor = batch
            .own(host, budget, object, key)?
            .ok_or(Fault::InvalidState)?;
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
    let name = match key {
        PropertyKey::String(id) => Value::String(id),
        PropertyKey::Symbol(id) => Value::Symbol(id),
    };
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
