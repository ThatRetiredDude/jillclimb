//! Built-ins that retain variably sized scratch space in their native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use buffers::{BufferHost, Buffers};
use builtin::BuiltinHost;
use call::{Call, CallStep, WorkStep};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{
    ArrayMethod, Builtin, DurationMethod, IteratorMethod, MathMethod, RegExpMethod, StringMethod, TypedArrayMethod,
};
use policy::{Budget, Fault};
use programs::{ProgramHost, Programs};
use value::{ObjectId, Value};
use view_access::Views;

// Poll every asynchronous handler into the same slot. Returning unit
// avoids a separate WorkStep temporary per arm in unoptimized builds.
macro_rules! invoke {
    ($output:ident, $family:expr, $handler:expr) => {
        pin!(wrap(
            pin!($handler),
            |step| step.map_resume($family),
            &mut $output
        ))
        .await
    };
}

/// Borrow the running realm's stores for a single native step.
/// Guest continuations retain only handles, never these references.
pub struct Context<'a, H>
where
    H: BigIntHost + BufferHost + ProgramHost,
{
    pub host: &'a H,
    pub integers: &'a mut BigInts<H>,
    pub buffers: &'a mut Buffers<H>,
    pub programs: &'a Programs<H>,
}

impl<'a, H> Context<'a, H>
where
    H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
{
    /// Borrow live backing blocks and exact integers until this native step returns.
    pub const fn views(self, budget: &'a mut Budget, heap: &'a mut Heap<H>) -> Views<'a, H> {
        Views {
            host: self.host,
            budget,
            heap,
            integers: self.integers,
            buffers: self.buffers,
        }
    }

    // Use the same closure type for initial and resumed species construction.
    fn constructor_check(
        &self,
    ) -> impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>> {
        move |budget, heap, id| self.is_constructor(budget, heap, id)
    }

    pub fn is_constructor(
        &self,
        budget: &mut Budget,
        heap: &Heap<H>,
        object: ObjectId,
    ) -> Result<bool, Fault<H::Error>> {
        vm_forward::is_constructor(self.host, budget, heap, self.programs, object)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Aggregate,
    ToArray,
    Joint(IteratorMethod),
    JointStep(IteratorMethod),
    Join(ArrayMethod),
    TypedJoin(TypedArrayMethod),
    Sum,
    RegExp(RegExpMethod),
    CompareDurations,
    From(ArrayMethod),
    Flat,
    Sort(ArrayMethod),
    TypedSort(TypedArrayMethod),
    String(StringMethod),
    Replace(StringMethod),
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Aggregate(aggregate_builtin::Resume),
    ToArray(iterator_list::Resume),
    Joint(iterator_joint::Resume),
    JointStep(iterator_joint_step::Resume),
    Join(array_join::Resume),
    Sum(math_sum::Resume),
    RegExpMatch(regexp_match_call::Resume),
    RegExpProtocol(regexp_protocol::Resume),
    RegExpReplace(regexp_replace_call::Resume),
    RegExpSplit(regexp_split_call::Resume),
    CompareDurations(temporal_compare::Resume),
    From(array_from::Resume),
    Flat(array_flat::Resume),
    Sort(array_sort::Resume),
    TypedSort(typed_sort::Resume),
    String(string_arguments::Resume),
    Replace(string_call::Resume),
}

/// All iterator helpers share the same next and return methods. A joint
/// iterator additionally stages the entire row in its native frame.
pub fn resolve_for<H>(
    builtin: Builtin,
    heap: &Heap<H>,
    receiver: Value,
) -> Result<Option<Method>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Builtin::Iterator(method @ (IteratorMethod::HelperNext | IteratorMethod::HelperReturn)) =
        builtin
        && let Value::Object(object) = receiver
        && matches!(heap.kind(object)?, ObjectKind::JointIterator(_))
    {
        return Ok(Some(Method::JointStep(method)));
    }
    Ok(resolve(builtin))
}

const fn resolve(builtin: Builtin) -> Option<Method> {
    if let Builtin::Duration(DurationMethod::Compare) = builtin {
        return Some(Method::CompareDurations);
    }
    if let Builtin::Error(intrinsic::ErrorMethod::AggregateError) = builtin {
        return Some(Method::Aggregate);
    }
    if let Builtin::Iterator(
        method @ (IteratorMethod::Concat | IteratorMethod::Zip | IteratorMethod::ZipKeyed),
    ) = builtin
    {
        return Some(Method::Joint(method));
    }
    if let Builtin::Iterator(IteratorMethod::ToArray) = builtin {
        return Some(Method::ToArray);
    }
    if let Builtin::Array(method) = builtin
        && array_join::handles(method)
    {
        return Some(Method::Join(method));
    }
    if let Builtin::Math(MathMethod::SumPrecise) = builtin {
        return Some(Method::Sum);
    }
    if let Builtin::RegExp(method) = builtin
        && matches!(
            method,
            RegExpMethod::Match
                | RegExpMethod::MatchAll
                | RegExpMethod::Next
                | RegExpMethod::Replace
                | RegExpMethod::Search
                | RegExpMethod::Split
        )
    {
        return Some(Method::RegExp(method));
    }
    if let Builtin::Array(method @ (ArrayMethod::From | ArrayMethod::Of)) = builtin {
        return Some(Method::From(method));
    }
    if let Builtin::Array(ArrayMethod::Flat) = builtin {
        return Some(Method::Flat);
    }
    if let Builtin::Array(method) = builtin
        && array_sort::handles(method)
    {
        return Some(Method::Sort(method));
    }
    if let Builtin::String(method) = builtin {
        if matches!(method, StringMethod::Replace | StringMethod::ReplaceAll) {
            return Some(Method::Replace(method));
        }
        if matches!(
            method,
            StringMethod::Concat
                | StringMethod::Raw
                | StringMethod::FromCodePoint
                | StringMethod::FromCharCode
        ) {
            return Some(Method::String(method));
        }
    }
    if let Builtin::TypedArray(method) = builtin {
        if typed_sort::handles(method) {
            return Some(Method::TypedSort(method));
        }
        if array_join::handles_typed(method) {
            return Some(Method::TypedJoin(method));
        }
    }
    None
}

/// The VM checks all incoming handles before dispatching a built-in.
pub async fn begin<H>(
    context: Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
{
    let host = context.host;
    let mut output = Err(Fault::InvalidState);
    match method {
        Method::CompareDurations => {
            return Ok(temporal_compare::begin(call).map_resume(Resume::CompareDurations));
        }
        Method::Aggregate => invoke!(
            output,
            Resume::Aggregate,
            aggregate_builtin::begin(host, budget, heap, call)
        ),
        Method::Joint(method) => invoke!(
            output,
            Resume::Joint,
            iterator_joint::begin(host, budget, heap, method, call)
        ),
        Method::JointStep(method) => invoke!(
            output,
            Resume::JointStep,
            iterator_joint_step::begin(host, budget, heap, method, call)
        ),
        Method::ToArray => {
            let step = iterator_list::to_array(host, budget, heap, call)?;
            return Ok(step.map_resume(Resume::ToArray));
        }
        Method::Join(method) => invoke!(
            output,
            Resume::Join,
            array_join::begin(host, budget, heap, method, call)
        ),
        Method::TypedJoin(method) => invoke!(
            output,
            Resume::Join,
            array_join::begin_typed(&mut context.views(budget, heap), method, call)
        ),
        Method::Sum => invoke!(
            output,
            Resume::Sum,
            math_sum::begin(host, budget, heap, call)
        ),
        Method::RegExp(RegExpMethod::Match) => invoke!(
            output,
            Resume::RegExpMatch,
            regexp_match_call::begin(host, budget, heap, call)
        ),
        Method::RegExp(RegExpMethod::Replace) => invoke!(
            output,
            Resume::RegExpReplace,
            regexp_replace_call::begin(host, budget, heap, call)
        ),
        Method::RegExp(RegExpMethod::Split) => invoke!(
            output,
            Resume::RegExpSplit,
            regexp_split_call::begin(host, budget, heap, call, context.constructor_check())
        ),
        Method::RegExp(method) => {
            pin!(wrap(
                pin!(regexp_protocol::begin(
                    host,
                    budget,
                    heap,
                    method,
                    call,
                    context.constructor_check()
                )),
                protocol,
                &mut output
            ))
            .await
        }
        Method::From(method) => {
            let mut factory =
                array_from::Factory::new(host, budget, heap, call, context.constructor_check());
            pin!(wrap(
                pin!(factory.begin(method)),
                factory_result,
                &mut output
            ))
            .await
        }
        Method::Flat => invoke!(
            output,
            Resume::Flat,
            array_flat::begin(host, budget, heap, call)
        ),
        Method::Sort(method) => invoke!(
            output,
            Resume::Sort,
            array_sort::begin(host, budget, heap, method, call)
        ),
        Method::TypedSort(method) => {
            let step = typed_sort::begin(&mut context.views(budget, heap), method, call)?;
            return Ok(step.map_resume(Resume::TypedSort));
        }
        Method::String(method) => invoke!(
            output,
            Resume::String,
            string_arguments::begin(host, budget, heap, method, call)
        ),
        Method::Replace(method) => invoke!(
            output,
            Resume::Replace,
            string_call::begin_work(host, budget, heap, method, call)
        ),
    }
    output
}

pub async fn resume<H>(
    context: Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    registers: &mut [Value],
    next: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
{
    let host = context.host;
    let mut output = Err(Fault::InvalidState);
    match next {
        Resume::CompareDurations(next) => {
            let mut cx = temporal_compare::Context {
                host,
                budget,
                heap,
                integers: context.integers,
            };
            pin!(wrap(
                pin!(temporal_compare::resume(
                    &mut cx, call, registers, next, result
                )),
                compare_result,
                &mut output,
            ))
            .await
        }
        Resume::Aggregate(next) => invoke!(
            output,
            Resume::Aggregate,
            aggregate_builtin::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Joint(next) => invoke!(
            output,
            Resume::Joint,
            next.resume(host, budget, heap, call, registers, result)
        ),
        Resume::JointStep(next) => invoke!(
            output,
            Resume::JointStep,
            next.resume(host, budget, heap, registers, result)
        ),
        Resume::ToArray(next) => invoke!(
            output,
            Resume::ToArray,
            next.resume_array(host, budget, heap, registers, result)
        ),
        Resume::Join(next) => invoke!(
            output,
            Resume::Join,
            array_join::resume(
                &mut context.views(budget, heap),
                call,
                registers,
                next,
                result
            )
        ),
        Resume::Sum(next) => {
            let step = math_sum::resume(host, budget, heap, registers, next, result)?;
            return Ok(step.map_resume(Resume::Sum));
        }
        Resume::RegExpMatch(next) => invoke!(
            output,
            Resume::RegExpMatch,
            regexp_match_call::resume(host, budget, heap, registers, next, result)
        ),
        Resume::RegExpReplace(next) => invoke!(
            output,
            Resume::RegExpReplace,
            regexp_replace_call::resume(host, budget, heap, registers, next, result)
        ),
        Resume::RegExpSplit(next) => invoke!(
            output,
            Resume::RegExpSplit,
            regexp_split_call::resume(
                host,
                budget,
                heap,
                registers,
                next,
                result,
                context.constructor_check()
            )
        ),
        Resume::RegExpProtocol(next) => {
            pin!(wrap(
                pin!(regexp_protocol::resume(
                    host,
                    budget,
                    heap,
                    next,
                    result,
                    context.constructor_check()
                )),
                protocol,
                &mut output
            ))
            .await
        }
        Resume::From(next) => {
            let mut factory =
                array_from::Factory::new(host, budget, heap, call, context.constructor_check());
            pin!(wrap(
                pin!(factory.resume(next, result)),
                factory_result,
                &mut output
            ))
            .await
        }
        Resume::Flat(next) => invoke!(
            output,
            Resume::Flat,
            array_flat::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Sort(next) => invoke!(
            output,
            Resume::Sort,
            array_sort::resume(
                host,
                budget,
                heap,
                context.integers,
                registers,
                next,
                result
            )
        ),
        Resume::TypedSort(next) => invoke!(
            output,
            Resume::TypedSort,
            typed_sort::resume(&mut context.views(budget, heap), registers, next, result)
        ),
        Resume::String(next) => invoke!(
            output,
            Resume::String,
            string_arguments::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Replace(next) => invoke!(
            output,
            Resume::Replace,
            string_call::resume_work(host, budget, heap, call, registers, next, result)
        ),
    }
    output
}

fn factory_result(step: CallStep<array_from::Resume>) -> WorkStep<Resume> {
    WorkStep::Run(step.map_resume(Resume::From))
}

fn protocol(step: CallStep<regexp_protocol::Resume>) -> WorkStep<Resume> {
    WorkStep::Run(step.map_resume(Resume::RegExpProtocol))
}

async fn wrap<S, E>(
    handler: impl Future<Output = Result<S, E>>,
    map: impl FnOnce(S) -> WorkStep<Resume>,
    output: &mut Result<WorkStep<Resume>, E>,
) {
    *output = match handler.await {
        Ok(step) => Ok(map(step)),
        Err(error) => Err(error),
    };
}

fn compare_result(step: CallStep<temporal_compare::Resume>) -> WorkStep<Resume> {
    WorkStep::Run(step.map_resume(Resume::CompareDurations))
}
