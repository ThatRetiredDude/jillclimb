//! `CopyDataProperties` and the single-source step of `Object.assign`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access_vm::Action;
use call::{BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost, Keys, snapshot_keys};
use key_scope::KeyScope;
use policy::{Budget, Fault};
use to_object::to_object;
use value::{ObjectId, PropertyKey, Value};

/// Continuation owned by a guest frame while a getter or setter runs.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    cursor: Cursor,
    phase: Phase,
    access: access_vm::Resume,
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
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(key) = self.keys.next(host, budget, heap)? {
            if let Some(desc) = heap.own(host, budget, self.source, key)?
                && desc.enumerable
            {
                return Ok(Some(key));
            }
        }
        Ok(None)
    }

    async fn advance<H>(
        mut self,
        host: &H,
        scope: Result<KeyScope<'_, H>, Fault<H::Error>>,
        resumed: Option<(Phase, access_vm::Resume, Result<Value, Value>)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut scope = scope?;
        let (budget, heap) = scope.parts();
        let target = Value::Object(self.target);
        let mut pending = if let Some((phase, access, result)) = resumed {
            let step = pin!(access_vm::resume_resolved(
                host, budget, heap, access, result
            ))
            .await?;
            Some((phase, step))
        } else {
            None
        };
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
                    let Some(key) = self.next(host, budget, heap)? else {
                        break BuiltinStep::Return(target);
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
                    return scope.finish(Ok(step.map_resume(|access| Resume {
                        cursor: self,
                        phase,
                        access,
                    })));
                }
            };
            let step = pin!(access_vm::resolved(
                host, budget, heap, receiver, key, action
            ))
            .await?;
            pending = Some((phase, step));
        };
        scope.finish(Ok(CallStep::Complete(done)))
    }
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
    let keys = pin!(snapshot_keys(host, budget, heap, source, excluded)).await?;
    let cursor = Cursor {
        keys,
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
        .advance(host, scope, Some((resume.phase, resume.access, result)))
}
