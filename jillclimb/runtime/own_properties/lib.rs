//! Collect ordered own properties for Object and Reflect.
#![no_std]

use core::pin::pin;

use jillclimb_array_like::{array_from_list, list_capacity};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_descriptor_value::from_descriptor;
use jillclimb_heap::{
    Batch, Heap, HeapHost, KeyInquiry, KeyReply, Keys, ObjectKind, PropertyRead, snapshot_keys,
};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_key_list::Array;
use jillclimb_key_scope::{KeyOwner, KeyScope, Retained};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_proxy_trap::{Reflect, reflect};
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

    /// Estimate storage before suspension. Read properties afresh in the result batch.
    async fn required<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        target: Value,
    ) -> Result<(usize, usize), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (count, virtual_keys) = if let Value::Object(id) = target {
            let count = heap.own_key_count_funded(host, budget, id).await?;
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
        self.capacity(count, virtual_keys, !matches!(target, Value::Object(_)))
            .ok_or(Fault::Overflow)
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
pub struct Resume(Phase<KeyReply>);

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.retained().abandon(budget, heap)
    }
}

impl KeyOwner for Resume {
    fn retained(&self) -> Retained {
        match self.0 {
            Phase::List((inquiry, ..)) => Retained::inquiry(inquiry),
            Phase::Scan(scan) => Retained::reply(scan.keys),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase<K, L = (KeyInquiry, ObjectId, Properties)> {
    List(L),
    Scan(Scan<K, Query>),
}

#[derive(Clone, Copy, Debug)]
enum Query {
    Descriptor,
    Attributes,
    Value,
}

impl Query {
    async fn advance<H>(
        self,
        scan: &mut Scan,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Value => {
                scan.stage(host, budget, heap, Descriptor::data(value))?;
            }
            Self::Descriptor => {
                if let Some(desc) = jillclimb_proxy_trap::descriptor(host, budget, heap, value)? {
                    scan.stage(host, budget, heap, desc)?;
                } else {
                    scan.keys.skip(host, budget, heap)?;
                }
            }
            Self::Attributes => {
                if let Some(own) = jillclimb_proxy_trap::attributes(host, budget, heap, value)?
                    && own.enumerable
                {
                    if matches!(scan.selection, Properties::Entries | Properties::Values) {
                        // A proxy's [[Get]] is independent of its own descriptor.
                        let key = scan.keys.current_key(heap)?;
                        budget.check(host)?;
                        return reflect(
                            heap,
                            scan.source,
                            Reflect::Get {
                                key: key.into(),
                                receiver: None,
                            },
                            Self::Value,
                        );
                    }
                    scan.stage(host, budget, heap, Descriptor::data(Value::Undefined))?;
                } else {
                    scan.keys.skip(host, budget, heap)?;
                }
            }
        }
        pin!(scan.collect(host, budget, heap)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Scan<K = Keys, Q = ()> {
    query: Q,
    source: ObjectId,
    keys: K,
    selection: Properties,
    count: usize,
    intercept: bool,
}

impl<K, Q> Scan<K, Q> {
    fn with<L, R>(self, keys: L, query: R) -> Scan<L, R> {
        Scan {
            query,
            source: self.source,
            keys,
            selection: self.selection,
            count: self.count,
            intercept: self.intercept,
        }
    }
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
        let mut scan = Self {
            query: (),
            source,
            keys,
            selection,
            count: 0,
            intercept,
        };
        let mut scope = KeyScope::start(keys, budget, heap)?;
        let (budget, heap) = scope.parts();
        let step = pin!(scan.collect(host, budget, heap)).await;
        scan.finish(scope, step)
    }

    fn finish<H>(
        self,
        scope: KeyScope<'_, H, Resume>,
        step: Result<CallStep<Query>, Fault<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match step {
            Ok(Complete(done)) => scope.finish(Ok(Complete(done))),
            Ok(step) => {
                let keys = scope.suspend(self.keys)?;
                Ok(step.map_resume(|query| Resume(Phase::Scan(self.with(keys, query)))))
            }
            Err(e) => scope.finish(Err(e)),
        }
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
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Query>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(key) = self.keys.next(host, budget, heap)? {
            if !self.selection.includes(key, true) {
                self.keys.skip(host, budget, heap)?;
                continue;
            }
            if self.selection.keys_only() {
                // These operations do not check whether the property exists.
                self.stage(host, budget, heap, Descriptor::data(Value::Undefined))?;
                continue;
            }
            if self.intercept {
                if self.selection == Properties::Descriptors {
                    return reflect(
                        heap,
                        self.source,
                        Reflect::GetOwnPropertyDescriptor(key),
                        Query::Descriptor,
                    );
                }
                return jillclimb_proxy_trap::own_attributes(
                    heap,
                    self.source,
                    key,
                    Query::Attributes,
                );
            }
            let Some(descriptor) = heap.own(host, budget, self.source, key)? else {
                self.keys.skip(host, budget, heap)?;
                continue;
            };
            if !self.selection.includes(key, descriptor.enumerable) {
                self.keys.skip(host, budget, heap)?;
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
                    resume: Query::Value,
                });
            }
            self.stage(host, budget, heap, descriptor)?;
        }
        let (slots, units) = self
            .selection
            .capacity(self.count, 0, false)
            .ok_or(Fault::Overflow)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let result = Output::new(host, budget, heap.batch(), self.selection)?;
        result.staged(host, budget, self.keys).map(Complete)
    }
}

/// Keep the result and its unpublished writes in the same transaction.
/// No guest callback or storage request runs while the batch is open.
struct Output<'a, H: HeapHost> {
    batch: Batch<'a, H>,
    id: ObjectId,
    index: u32,
    selection: Properties,
}

impl<'a, H: HeapHost> Output<'a, H> {
    fn new(
        host: &H,
        budget: &mut Budget,
        mut batch: Batch<'a, H>,
        selection: Properties,
    ) -> Result<Self, Fault<H::Error>> {
        let id = if selection == Properties::Descriptors {
            let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
            batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?
        } else {
            array_from_list(host, budget, &mut batch, &[])?
        };
        Ok(Self {
            batch,
            id,
            index: 0,
            selection,
        })
    }

    async fn direct(
        mut self,
        host: &H,
        budget: &mut Budget,
        object: ObjectId,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let mut cursor = self.batch.own_keys(host, budget, object)?;
        while let Some(key) = cursor.next_funded(host, budget, &mut self.batch).await? {
            if !self.selection.includes(key, true) {
                continue;
            }
            let descriptor = if self.selection.keys_only() {
                // Namespace keys exist even before their bindings initialize.
                Descriptor::data(Value::Undefined)
            } else {
                match self.batch.read_own(host, budget, object, key)? {
                    PropertyRead::Present(desc) => desc,
                    PropertyRead::Uninitialized => {
                        return Ok(BuiltinStep::Error(ErrorKind::Reference));
                    }
                    PropertyRead::Absent => return Err(Fault::InvalidState),
                }
            };
            if !self.selection.includes(key, descriptor.enumerable) {
                continue;
            }
            self.push(host, budget, key, descriptor)?;
        }
        self.finish(host, budget)
    }

    fn staged(
        mut self,
        host: &H,
        budget: &mut Budget,
        mut keys: Keys,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        keys.rewind();
        while let Some(key) = keys.next(host, budget, &self.batch)? {
            if let Some(update) = keys.staged(&self.batch)? {
                self.push(host, budget, key, update.complete())?;
            }
        }
        self.finish(host, budget)
    }

    fn push(
        &mut self,
        host: &H,
        budget: &mut Budget,
        key: PropertyKey,
        descriptor: Descriptor,
    ) -> Result<(), Fault<H::Error>> {
        let heap = &mut self.batch;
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

    fn finish(self, host: &H, budget: &mut Budget) -> Result<BuiltinStep, Fault<H::Error>> {
        budget.check(host)?;
        self.batch.commit();
        Ok(BuiltinStep::Return(Value::Object(self.id)))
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
            let step = reflect(heap, source, Reflect::OwnKeys, ())?;
            if let Complete(done) = step {
                return Ok(Complete(done));
            }
            let inquiry = KeyInquiry::begin(host, budget, heap)?;
            return Ok(step.map_resume(|()| Resume(Phase::List((inquiry, source, selection)))));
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
    let joined = match state.0 {
        Phase::List((_, source, selection)) => KeyScope::new(state, budget, heap)
            .map(|scope| (scope, Phase::List((source, selection)))),
        Phase::Scan(scan) => match scan.keys.resume(budget, heap) {
            Ok(keys) => KeyScope::start(keys, budget, heap)
                .map(|scope| (scope, Phase::Scan(scan.with(keys, scan.query)))),
            Err(error) => Err(error),
        },
    };
    async move {
        let (mut scope, phase) = joined?;
        let (budget, heap) = scope.parts();
        budget.charge_fuel(host, 1).await?;
        let value = match result {
            Ok(value) => value,
            Err(value) => {
                heap.check_value(value)?;
                return scope.finish(Ok(Complete(BuiltinStep::Throw(value))));
            }
        };
        heap.check_value(value)?;
        match phase {
            Phase::List((source, selection)) => {
                let list = Array::new(heap, value)?;
                let keys = pin!(list.capture(host, budget, heap, &[])).await?;
                pin!(Scan::begin(
                    host, budget, heap, source, keys, selection, true
                ))
                .await
            }
            Phase::Scan(scan) => {
                let query = scan.query;
                let mut scan = scan.with(scan.keys, ());
                let step = pin!(query.advance(&mut scan, host, budget, heap, value)).await;
                scan.finish(scope, step)
            }
        }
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
    let (slots, units) = selection.required(host, budget, heap, target).await?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let object = to_object_in(host, budget, &mut batch, target)?.ok_or(Fault::InvalidState)?;
    let result = Output::new(host, budget, batch, selection)?;
    result.direct(host, budget, object).await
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
