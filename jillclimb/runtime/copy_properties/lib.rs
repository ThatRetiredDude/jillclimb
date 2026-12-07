//! `CopyDataProperties` and the single-source step of `Object.assign`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_access_vm::Action;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, KeyBuilder, Keys, ObjectKind, PropertyRead, snapshot_keys};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_key_list::Array;
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_proxy_trap::reflect;
use jillclimb_to_object::to_object;
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// Continuation owned by a guest frame during an accessor or trap call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    cursor: Cursor,
    pending: Pending,
}

impl Resume {
    /// Release the active list when a caller cannot schedule a guest frame.
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.cursor.keys.release(budget, heap)
    }
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    keys: Keys,
    intercept: bool,
    source: ObjectId,
    target: ObjectId,
    write: Write,
}

impl Cursor {
    /// The initial list includes non-enumerable keys. Guest code can delete
    /// or redefine each property before we reach it.
    fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(key) = self.keys.next(host, budget, heap)? {
            if self.intercept {
                return Ok(Next::Describe(key));
            }
            match heap.read_own(host, budget, self.source, key)? {
                PropertyRead::Present(desc) if desc.enumerable => return Ok(Next::Read(key)),
                PropertyRead::Uninitialized => {
                    return Ok(Next::Done(BuiltinStep::Error(ErrorKind::Reference)));
                }
                PropertyRead::Absent | PropertyRead::Present(_) => {}
            }
        }
        Ok(Next::Done(BuiltinStep::Return(Value::Object(self.target))))
    }

    /// Extend the protected frame after its exclusion prefix. The guest
    /// cannot reach the fresh own-key list returned by the original method.
    async fn capture<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut builder: KeyBuilder,
        count: usize,
        value: Value,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut list = Array::new(heap, value)?;
        for _ in 0..count {
            self.keys
                .next(host, budget, heap)?
                .ok_or(Fault::InvalidState)?;
        }
        'keys: while let Some(key) = list.next(host, budget, heap)? {
            let mut excluded = builder.keys();
            for _ in 0..count {
                let other = excluded
                    .next(host, budget, heap)?
                    .ok_or(Fault::InvalidState)?;
                if key == other {
                    continue 'keys;
                }
            }
            pin!(builder.push(host, budget, heap, key)).await?;
        }
        Ok(())
    }

    async fn advance<H>(
        self,
        host: &H,
        scope: Result<KeyScope<'_, H>, Fault<H::Error>>,
        resumed: Option<(Pending, Result<Value, Value>)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut scope = scope?;
        let (budget, heap) = scope.parts();
        let step = pin!(self.step(host, budget, heap, resumed)).await;
        scope.finish(step)
    }

    async fn step<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        resumed: Option<(Pending, Result<Value, Value>)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = Value::Object(self.target);
        let mut pending = None;
        let mut enumerable = None;
        if let Some((operation, result)) = resumed {
            budget.charge(host, Resource::Fuel, 1)?;
            let value = match result {
                Ok(value) => value,
                Err(reason) => {
                    heap.check_value(reason)?;
                    return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
                }
            };
            match operation {
                Pending::List(builder, count) => {
                    pin!(self.capture(host, budget, heap, builder, count, value)).await?;
                }
                Pending::Descriptor(key) => {
                    if let Some(desc) = jillclimb_proxy_trap::descriptor(host, budget, heap, value)?
                        && desc.enumerable
                    {
                        enumerable = Some(key);
                    }
                }
                Pending::Access(phase, access) => {
                    let step = pin!(jillclimb_access_vm::resume_resolved(
                        host,
                        budget,
                        heap,
                        access,
                        Ok(value)
                    ))
                    .await?;
                    pending = Some((phase, step));
                }
            }
        }
        let done = loop {
            let (receiver, key, phase, action) = match pending {
                Some((Phase::Read(key), CallStep::Complete(BuiltinStep::Return(value)))) => {
                    let action = match self.write {
                        Write::Define => Action::Define(value),
                        Write::Set => Action::Set {
                            value,
                            strict: true,
                        },
                    };
                    (target, key, Phase::Write, action)
                }
                None | Some((Phase::Write, CallStep::Complete(BuiltinStep::Return(_)))) => {
                    let next = if let Some(key) = enumerable.take() {
                        Next::Read(key)
                    } else {
                        self.next(host, budget, heap)?
                    };
                    let key = match next {
                        Next::Read(key) => key,
                        Next::Done(outcome) => break outcome,
                        Next::Describe(key) => {
                            return reflect(
                                heap,
                                ReflectMethod::GetOwnPropertyDescriptor,
                                Arguments::Two([Value::Object(self.source), key.value()]),
                                Resume {
                                    cursor: self,
                                    pending: Pending::Descriptor(key),
                                },
                            );
                        }
                    };
                    (
                        Value::Object(self.source),
                        key,
                        Phase::Read(key),
                        Action::Get,
                    )
                }
                Some((_, CallStep::Complete(outcome))) => break outcome,
                Some((phase, step)) => {
                    return Ok(step.map_resume(|access| Resume {
                        cursor: self,
                        pending: Pending::Access(phase, access),
                    }));
                }
            };
            let step = pin!(jillclimb_access_vm::resolved(
                host, budget, heap, receiver, key, action
            ))
            .await?;
            pending = Some((phase, step));
        };
        Ok(CallStep::Complete(done))
    }
}

enum Next {
    Describe(PropertyKey),
    Read(PropertyKey),
    Done(BuiltinStep),
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    List(KeyBuilder, usize),
    Descriptor(PropertyKey),
    Access(Phase, jillclimb_access_vm::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Read(PropertyKey),
    Write,
}

#[derive(Clone, Copy, Debug)]
enum Write {
    Define,
    Set,
}

/// Object rest and spread define fresh own data properties. Excluded keys
/// have already been converted by the caller.
pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Value,
    source: Value,
    excluded: &[Value],
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    start(host, budget, heap, target, source, excluded, Write::Define)
}

/// Copy one source using Set with Throw=true. The caller boxes the target
/// once for the entire `Object.assign` invocation.
pub fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Value,
    source: Value,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    start(host, budget, heap, target, source, &[], Write::Set)
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Value,
    source: Value,
    excluded: &[Value],
    write: Write,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Value::Object(id) = target else {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    };
    heap.check_value(target)?;
    let Some(source) = pin!(to_object(host, budget, heap, source)).await? else {
        return Ok(CallStep::Complete(BuiltinStep::Return(target)));
    };
    if matches!(
        heap.kind(source)?,
        ObjectKind::Proxy { .. } | ObjectKind::TypedArray { .. }
    ) {
        // The borrowed register window cannot outlive this step. Keep the
        // converted exclusions in the same LIFO scratch storage as ordinary
        // key lists. A nested trap can then run another copy safely.
        let mut builder = KeyBuilder::begin(host, budget, heap)?;
        let keys = builder.keys();
        let mut scope = KeyScope::new(keys, budget, heap)?;
        let (budget, heap) = scope.parts();
        for &value in excluded {
            let key = PropertyKey::from_value(value).ok_or(Fault::InvalidState)?;
            pin!(builder.push(host, budget, heap, key)).await?;
        }
        budget.check(host)?;
        let step = reflect(
            heap,
            ReflectMethod::OwnKeys,
            Arguments::One(Value::Object(source)),
            Resume {
                cursor: Cursor {
                    keys,
                    intercept: true,
                    source,
                    target: id,
                    write,
                },
                pending: Pending::List(builder, excluded.len()),
            },
        );
        return scope.finish(step);
    }
    let keys = pin!(snapshot_keys(host, budget, heap, source, excluded)).await?;
    let cursor = Cursor {
        keys,
        intercept: false,
        source,
        target: id,
        write,
    };
    pin!(cursor.advance(host, KeyScope::new(keys, budget, heap), None)).await
}

/// Transfer the key list back from the frame, including on a guest throw.
pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    // Acquire the guard even if the host drops this future before polling.
    let scope = KeyScope::new(resume.cursor.keys, budget, heap);
    resume
        .cursor
        .advance(host, scope, Some((resume.pending, result)))
}
