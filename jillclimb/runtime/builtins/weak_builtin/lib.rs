//! ECMA-262 §26 weak references and finalization registries. The collector
//! conservatively traces targets while their weak containers are live.
//! TODO(anp) Clear unreachable targets, keep dereferenced targets until
//! the end of a job and enqueue cleanup jobs.
#![no_std]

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
        heap.check_payer(budget)?;
        let constructor = match self {
            Self::Reference => {
                let Some(target) = heap.weak_target(call.arg(0))? else {
                    return Ok(TYPE_ERROR);
                };
                Initial::Reference(target)
            }
            Self::Registry => {
                let Value::Object(cleanup) = call.arg(0) else {
                    return Ok(TYPE_ERROR);
                };
                if !heap.kind(cleanup)?.is_callable() {
                    return Ok(TYPE_ERROR);
                }
                Initial::Registry(cleanup)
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
                let Some(registry) = heap.registry(budget, id)? else {
                    return Ok(TYPE_ERROR);
                };
                if matches!(self, Self::Unregister) {
                    return Ok(match registry.unregister(host, call.arg(0))? {
                        Some(removed) => returned(Value::Boolean(removed)),
                        None => TYPE_ERROR,
                    });
                }
                let result =
                    pin!(registry.register(host, call.arg(0), call.arg(1), call.arg(2))).await?;
                return Ok(match result {
                    Some(()) => returned(Value::Undefined),
                    None => TYPE_ERROR,
                });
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
            Step::Invoke(step) => Ok(step.map_resume(|lookup| Constructor {
                initial: constructor,
                lookup,
            })),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Constructor {
    initial: Initial,
    lookup: jillclimb_constructor_prototype::Lookup,
}

impl Constructor {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let value = match result {
            Ok(proto) => proto,
            Err(error) => {
                self.lookup.check_heap(heap)?;
                heap.check_payer(budget)?;
                heap.check_value(error)?;
                return Ok(CallStep::Complete(BuiltinStep::Throw(error)));
            }
        };
        let Some(proto) = self.lookup.finish(host, budget, heap, value)? else {
            return Ok(TYPE_ERROR);
        };
        pin!(self.initial.create(host, budget, heap, proto)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Initial {
    Reference(Target),
    Registry(ObjectId),
}

impl Initial {
    const fn default_prototype(self) -> Intrinsic {
        match self {
            Self::Reference(_) => Intrinsic::WeakRefPrototype,
            Self::Registry(_) => Intrinsic::FinalizationRegistryPrototype,
        }
    }

    async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        prototype: ObjectId,
    ) -> Result<CallStep<Constructor>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let kind = match self {
            Self::Reference(target) => ObjectKind::WeakRef(target),
            Self::Registry(cleanup) => ObjectKind::FinalizationRegistry { cleanup },
        };
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        let object = heap.create_object(host, budget, kind, Some(prototype))?;
        Ok(returned(Value::Object(object)))
    }
}

const fn returned(value: Value) -> CallStep<Constructor> {
    CallStep::Complete(BuiltinStep::Return(value))
}
