//! ECMA-262 §26 weak references and finalization registries. The realm
//! retains its heap until destruction, so every target remains available.
//! TODO(anp) Clear unreachable targets, keep dereferenced targets until
//! the end of a job and enqueue cleanup jobs when tracing is available.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};
use jillclimb_weak_cell::Target;

const TYPE_ERROR: CallStep<Constructor> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy)]
pub enum Method {
    Reference,
    Registry,
    Deref,
    Register,
    Unregister,
}

impl Method {
    /// The weak target or callback must be valid before any prototype read.
    pub async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
    ) -> Result<CallStep<Constructor>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let constructor = match self {
            Self::Reference => {
                let Some(target) = heap.weak_target(call.arg(0))? else {
                    return Ok(TYPE_ERROR);
                };
                Constructor::Reference(target)
            }
            Self::Registry => {
                let Value::Object(cleanup) = call.arg(0) else {
                    return Ok(TYPE_ERROR);
                };
                if !heap.kind(cleanup)?.is_callable() {
                    return Ok(TYPE_ERROR);
                }
                Constructor::Registry(cleanup)
            }
            Self::Deref => {
                if let Value::Object(id) = call.receiver
                    && let ObjectKind::WeakRef(target) = heap.kind(id)?
                {
                    return Ok(returned(target.value()));
                }
                return Ok(TYPE_ERROR);
            }
            Self::Register | Self::Unregister => {
                let Value::Object(id) = call.receiver else {
                    return Ok(TYPE_ERROR);
                };
                if !matches!(heap.kind(id)?, ObjectKind::FinalizationRegistry { .. }) {
                    return Ok(TYPE_ERROR);
                }
                let Some(target) = heap.weak_target(call.arg(0))? else {
                    return Ok(TYPE_ERROR);
                };
                if matches!(self, Self::Unregister) {
                    let removed = heap.unregister_cells(host, budget, id, target)?;
                    return Ok(returned(Value::Boolean(removed)));
                }
                let held = call.arg(1);
                if target.value().same_value(held) {
                    return Ok(TYPE_ERROR);
                }
                let token = heap.weak_target(call.arg(2))?;
                if token.is_none() && !matches!(call.arg(2), Value::Undefined) {
                    return Ok(TYPE_ERROR);
                }
                heap.check_value(held)?;
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                heap.register_cell(host, budget, id, target, held, token)?;
                return Ok(returned(Value::Undefined));
            }
        };
        let Some(new_target) = call.new_target else {
            return Ok(TYPE_ERROR);
        };
        let default = constructor.default_prototype();
        let step = pin!(jillclimb_constructor_prototype::begin(
            host, budget, heap, new_target, default
        ))
        .await?;
        match step {
            Step::Ready(proto) => pin!(constructor.create(host, budget, heap, proto)).await,
            Step::Invoke(step) => Ok(step.map_resume(|()| constructor)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Constructor {
    Reference(Target),
    Registry(ObjectId),
}

impl Constructor {
    const fn default_prototype(self) -> Intrinsic {
        match self {
            Self::Reference(_) => Intrinsic::WeakRefPrototype,
            Self::Registry(_) => Intrinsic::FinalizationRegistryPrototype,
        }
    }

    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let value = match result {
            Ok(proto) => proto,
            Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
        };
        let target = call.new_target.ok_or(Fault::InvalidState)?;
        let Some(proto) = jillclimb_constructor_prototype::finish(
            host,
            budget,
            heap,
            target,
            value,
            self.default_prototype(),
        )?
        else {
            return Ok(TYPE_ERROR);
        };
        pin!(self.create(host, budget, heap, proto)).await
    }

    async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        prototype: ObjectId,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let kind = match self {
            Self::Reference(target) => ObjectKind::WeakRef(target),
            Self::Registry(cleanup) => ObjectKind::FinalizationRegistry {
                cleanup,
                last: None,
            },
        };
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        let object = heap.create_object(host, budget, kind, Some(prototype))?;
        Ok(returned(Value::Object(object)))
    }
}

const fn returned(value: Value) -> CallStep<Constructor> {
    CallStep::Complete(BuiltinStep::Return(value))
}
