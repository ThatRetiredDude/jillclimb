//! `CopyDataProperties` and the single-source step of `Object.assign`.
#![no_std]

use core::pin::pin;

use jillclimb_access_vm::Action;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{
    Heap, HeapHost, KeyBuilder, KeyReply, Keys, ObjectKind, PropertyRead, snapshot_keys,
};
use jillclimb_key_list::Array;
use jillclimb_key_scope::{KeyOwner, KeyScope, Retained};
use jillclimb_policy::{Budget, Fault};
use jillclimb_proxy_trap::{Reflect, reflect};
use jillclimb_to_object::to_object;
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// Continuation owned by a guest frame during an accessor or trap call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    cursor: Cursor<KeyReply>,
    pending: Pending,
}

impl Resume {
    /// Release the active list when a caller cannot schedule a guest frame.
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.retained().abandon(budget, heap)
    }
}

impl KeyOwner for Resume {
    fn retained(&self) -> Retained {
        Retained::reply(self.cursor.keys)
    }
}

#[derive(Clone, Copy, Debug)]
struct Cursor<K = Keys> {
    keys: K,
    intercept: bool,
    source: ObjectId,
    target: ObjectId,
    write: Write,
}

impl<K> Cursor<K> {
    fn with<L>(self, keys: L) -> Cursor<L> {
        Cursor {
            keys,
            intercept: self.intercept,
            source: self.source,
            target: self.target,
            write: self.write,
        }
    }
}

impl Cursor {
    /// The initial list includes non-enumerable keys. Guest code can delete
    /// or redefine each property before we reach it.
    async fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(key) = self.keys.next_funded(host, budget, heap).await? {
            if self.intercept {
                return Ok(Next::Inspect(key));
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
                .next_funded(host, budget, heap)
                .await?
                .ok_or(Fault::InvalidState)?;
        }
        'keys: while let Some(key) = list.next(host, budget, heap)? {
            let mut excluded = builder.keys();
            for _ in 0..count {
                let other = excluded
                    .next_funded(host, budget, heap)
                    .await?
                    .ok_or(Fault::InvalidState)?;
                if key == other {
                    continue 'keys;
                }
            }
            pin!(builder.push(host, budget, heap, key)).await?;
        }
        Ok(())
    }

    /// Handle replies and new accesses in separate futures to limit stack use.
    /// One key scope covers both phases, including suspended host requests.
    async fn advance<H>(
        host: &H,
        joined: Result<Active<'_, H>, Fault<H::Error>>,
        operation: Pending,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (mut cursor, mut scope) = joined?;
        let (budget, heap) = scope.parts();
        let input = pin!(cursor.accept(host, budget, heap, operation, result)).await;
        let step = match input {
            Ok(input) => pin!(cursor.step(host, budget, heap, input)).await,
            Err(error) => Err(error),
        };
        cursor.finish(scope, step)
    }

    fn finish<H>(
        self,
        scope: KeyScope<'_, H, Resume>,
        step: Result<CallStep<Pending>, Fault<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match step {
            Ok(CallStep::Complete(done)) => scope.finish(Ok(CallStep::Complete(done))),
            Ok(step) => {
                let cursor = self.with(scope.suspend(self.keys)?);
                Ok(step.map_resume(|pending| Resume { cursor, pending }))
            }
            Err(error) => scope.finish(Err(error)),
        }
    }

    /// Consume a guest reply while the current key list is protected.
    /// An enumerable property requires one read. An access resumes only its phase.
    async fn accept<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        operation: Pending,
        result: Result<Value, Value>,
    ) -> Result<Input, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge_fuel(host, 1).await?;
        let value = match result {
            Ok(value) => value,
            Err(reason) => {
                heap.check_value(reason)?;
                return Ok(Input::Throw(reason));
            }
        };
        let (phase, access) = match operation {
            Pending::List(builder, count) => {
                pin!(self.capture(host, budget, heap, builder, count, value)).await?;
                return Ok(Input::Next);
            }
            Pending::Attributes(key) => {
                if let Some(attributes) =
                    jillclimb_proxy_trap::attributes(host, budget, heap, value)?
                    && attributes.enumerable
                {
                    return Ok(Input::Enumerable(key));
                }
                return Ok(Input::Next);
            }
            Pending::Read(key, getter) => (Phase::Read(key), getter.resume()),
            Pending::Write(access) => (Phase::Write, access.resume()),
        };
        let step = pin!(jillclimb_access_vm::resume_resolved(
            host,
            budget,
            heap,
            access,
            Ok(value)
        ))
        .await?;
        Input::access(phase, step)
    }

    async fn step<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut input: Input,
    ) -> Result<CallStep<Pending>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = Value::Object(self.target);
        let mut writes = WritePath::new(self.write, heap, self.target)?;
        let done = loop {
            let (receiver, key, phase, action) = match input {
                Input::Throw(reason) => break BuiltinStep::Throw(reason),
                Input::Read(key, CallStep::Complete(BuiltinStep::Return(value))) => {
                    let action = pin!(writes.action(host, budget, heap, key, value)).await?;
                    (target, key, Phase::Write, action)
                }
                Input::Next | Input::Write(CallStep::Complete(BuiltinStep::Return(_))) => {
                    match self.next(host, budget, heap).await? {
                        Next::Read(key) => {
                            input = Input::Enumerable(key);
                            continue;
                        }
                        Next::Done(outcome) => break outcome,
                        Next::Inspect(key) => {
                            return jillclimb_proxy_trap::own_attributes(
                                heap,
                                self.source,
                                key,
                                Pending::Attributes(key),
                            );
                        }
                    }
                }
                Input::Enumerable(key) => (
                    Value::Object(self.source),
                    key,
                    Phase::Read(key),
                    Action::Get,
                ),
                Input::Read(_, CallStep::Complete(outcome))
                | Input::Write(CallStep::Complete(outcome)) => break outcome,
                Input::Read(key, step) => {
                    return Ok(step.map_resume(|getter| Pending::Read(key, getter)));
                }
                Input::Write(step) => {
                    return Ok(step.map_resume(Pending::Write));
                }
            };
            let step = pin!(jillclimb_access_vm::resolved(
                host, budget, heap, receiver, key, action
            ))
            .await;
            input = match step.and_then(|step| Input::access(phase, step)) {
                Ok(input) => input,
                Err(fault) => return Err(fault),
            };
        };
        Ok(CallStep::Complete(done))
    }
}

type Active<'a, H> = (Cursor, KeyScope<'a, H, Resume>);

/// A native copy step can only mutate the receiving object. Its empty
/// ordinary ancestors stay empty until the next guest effect. Rebuild
/// the path on each entry and always check the receiver for shadowing.
enum WritePath {
    Define,
    Set,
    Inspect { receiver: ObjectId, first: ObjectId },
    Inherited { receiver: ObjectId, base: ObjectId },
}

impl WritePath {
    fn new<H>(write: Write, heap: &Heap<H>, receiver: ObjectId) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match write {
            Write::Define => Ok(Self::Define),
            Write::Set => {
                if matches!(heap.kind(receiver)?, ObjectKind::Ordinary)
                    && let Some(first) = heap.prototype(receiver)?
                    && heap.empty_parent(first)?.is_some()
                {
                    Ok(Self::Inspect { receiver, first })
                } else {
                    Ok(Self::Set)
                }
            }
        }
    }

    async fn action<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        key: PropertyKey,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let set = Action::Set {
            value,
            strict: true,
        };
        let base = match *self {
            Self::Define => return Ok(Action::Define(value)),
            Self::Set => return Ok(set),
            Self::Inspect { receiver, .. } | Self::Inherited { receiver, .. }
                if heap.own(host, budget, receiver, key)?.is_some() =>
            {
                return Ok(set);
            }
            Self::Inspect { receiver, first } => {
                let mut base = first;
                let mut remaining = heap.slot_count()?;
                while let Some(parent) = heap.empty_parent(base)? {
                    budget.charge_fuel(host, 1).await?;
                    remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
                    base = parent;
                }
                *self = Self::Inherited { receiver, base };
                base
            }
            Self::Inherited { base, .. } => base,
        };
        Ok(Action::SetFrom {
            base,
            value,
            strict: true,
        })
    }
}

/// An intercepted own-key request outlives the borrowed register window.
/// Protect its exclusion prefix until the guest frame takes the key list.
struct Exclusions<'a, H: HeapHost> {
    source: ObjectId,
    builder: KeyBuilder,
    scope: KeyScope<'a, H, Resume>,
}

impl<'a, H: HeapHost> Exclusions<'a, H> {
    fn begin(
        host: &H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
        source: ObjectId,
    ) -> Result<Option<Self>, Fault<H::Error>> {
        if !matches!(
            heap.kind(source)?,
            ObjectKind::Proxy { .. } | ObjectKind::TypedArray { .. }
        ) {
            return Ok(None);
        }
        let builder = KeyBuilder::begin(host, budget, heap)?;
        let scope = KeyScope::start(builder.keys(), budget, heap)?;
        Ok(Some(Self {
            source,
            builder,
            scope,
        }))
    }

    fn request(
        mut self,
        host: &H,
        target: ObjectId,
        write: Write,
        count: usize,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let (budget, heap) = self.scope.parts();
        budget.check(host)?;
        let cursor = Cursor {
            keys: self.builder.keys(),
            intercept: true,
            source: self.source,
            target,
            write,
        };
        let step = reflect(
            heap,
            self.source,
            Reflect::OwnKeys,
            Pending::List(self.builder, count),
        );
        cursor.finish(self.scope, step)
    }
}

enum Input {
    Next,
    Enumerable(PropertyKey),
    Read(PropertyKey, CallStep<jillclimb_access_vm::Getter>),
    Write(CallStep<jillclimb_access_vm::StrictEffect>),
    Throw(Value),
}

impl Input {
    /// The key survives only the source read. A write owns its continuation.
    fn access<E>(
        phase: Phase,
        step: CallStep<jillclimb_access_vm::Resolved>,
    ) -> Result<Self, Fault<E>> {
        let Phase::Read(key) = phase else {
            let write = match step {
                CallStep::Complete(outcome) => CallStep::Complete(outcome),
                CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => {
                    let effect = resume.strict_effect().ok_or(Fault::InvalidState)?;
                    step.map_resume(|_| effect)
                }
            };
            return Ok(Self::Write(write));
        };
        let read = match step {
            CallStep::Complete(outcome) => CallStep::Complete(outcome),
            CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => {
                let getter = resume.getter().ok_or(Fault::InvalidState)?;
                step.map_resume(|_| getter)
            }
        };
        Ok(Self::Read(key, read))
    }
}

enum Next {
    Inspect(PropertyKey),
    Read(PropertyKey),
    Done(BuiltinStep),
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    List(KeyBuilder, usize),
    Attributes(PropertyKey),
    Read(PropertyKey, jillclimb_access_vm::Getter),
    Write(jillclimb_access_vm::StrictEffect),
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
    if let Some(mut prefix) = Exclusions::begin(host, budget, heap, source)? {
        let (budget, heap) = prefix.scope.parts();
        for &value in excluded {
            let Some(key) = PropertyKey::from_value(value) else {
                return Err(Fault::InvalidState);
            };
            pin!(prefix.builder.push(host, budget, heap, key)).await?;
        }
        return prefix.request(host, id, write, excluded.len());
    }
    let keys = pin!(snapshot_keys(host, budget, heap, source, excluded)).await?;
    let mut cursor = Cursor {
        keys,
        intercept: false,
        source,
        target: id,
        write,
    };
    // A fresh list has no property reply. Enter the cursor directly so
    // an ordinary copy does not retain the native resumption frame.
    let mut scope = KeyScope::start(keys, budget, heap)?;
    let (budget, heap) = scope.parts();
    let step = pin!(cursor.step(host, budget, heap, Input::Next)).await;
    cursor.finish(scope, step)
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
    let joined = match resume.cursor.keys.resume(budget, heap) {
        Ok(keys) => {
            KeyScope::start(keys, budget, heap).map(|scope| (resume.cursor.with(keys), scope))
        }
        Err(error) => Err(error),
    };
    Cursor::advance(host, joined, resume.pending, result)
}
