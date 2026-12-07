//! Built-ins that retain variably sized scratch space in their native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_builtin::BuiltinHost;
use jillclimb_call::{Call, CallStep, WorkStep};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{
    ArrayMethod, Builtin, DurationMethod, IteratorMethod, MathMethod, RegExpMethod, StringMethod,
    TypedArrayMethod,
};
use jillclimb_iterator_state::State;
use jillclimb_policy::{Budget, Fault};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

// Poll every asynchronous handler into the same slot. Returning unit
// avoids a separate WorkStep temporary per arm in unoptimized builds.
macro_rules! invoke {
    ($output:expr, $family:expr, $handler:expr) => {
        pin!(jillclimb_call::map_into(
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
        jillclimb_vm_forward::is_constructor(self.host, budget, heap, self.programs, object)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Aggregate,
    ToArray,
    IteratorJoin,
    Joint(IteratorMethod),
    JointStep(IteratorMethod),
    Buffered(IteratorMethod),
    Join(ArrayMethod),
    TypedJoin(TypedArrayMethod),
    Locales(jillclimb_locale_array::Service),
    ListFormat(jillclimb_intrinsic::ListFormatMethod),
    TypedTransform(jillclimb_typed_transform::Method),
    Sum,
    RegExp(RegExpMethod),
    CompareDurations,
    From(ArrayMethod),
    Dense(ArrayMethod),
    Flat(jillclimb_array_flat::Method),
    Sort(ArrayMethod),
    TypedSort(TypedArrayMethod),
    TypedFactory(jillclimb_typed_factory::Method),
    String(StringMethod),
    Replace(StringMethod),
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Aggregate(jillclimb_aggregate_builtin::Resume),
    Iterator(IteratorResume),
    Join(jillclimb_array_join::Resume),
    Locales(jillclimb_locale_array::Resume),
    ListFormat(jillclimb_list_format_call::Resume),
    Sum(jillclimb_math_sum::Resume),
    RegExp(RegExpResume),
    CompareDurations(jillclimb_temporal_compare::Resume),
    From(jillclimb_array_from::Resume),
    Dense(jillclimb_array_dense::Resume),
    Flat(jillclimb_array_flat::Resume),
    Sort(jillclimb_array_sort::Resume),
    Typed(TypedResume),
    String(jillclimb_string_arguments::Resume),
    Replace(jillclimb_string_call::Resume),
}

/// A suspended iterator operation retains its own progress and uses the
/// register window from the same guest frame after each callback.
#[derive(Clone, Copy, Debug)]
pub enum IteratorResume {
    ToArray(jillclimb_iterator_list::Resume),
    Join(jillclimb_iterator_join::Resume),
    Joint(jillclimb_iterator_joint::Resume),
    JointStep(jillclimb_iterator_joint_step::Resume),
    Buffered(jillclimb_iterator_buffered::Resume),
}

impl IteratorResume {
    async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
    {
        let mut output = Err(Fault::InvalidState);
        match self {
            Self::Buffered(next) => invoke!(
                output,
                Self::Buffered,
                next.resume(host, budget, heap, call, registers, result)
            ),
            Self::Joint(next) => invoke!(
                output,
                Self::Joint,
                next.resume(host, budget, heap, call, registers, result)
            ),
            Self::JointStep(next) => invoke!(
                output,
                Self::JointStep,
                next.resume(host, budget, heap, registers, result)
            ),
            Self::ToArray(next) => invoke!(
                output,
                Self::ToArray,
                next.resume_array(host, budget, heap, registers, result)
            ),
            Self::Join(next) => invoke!(
                output,
                Self::Join,
                next.resume(host, budget, heap, registers, result)
            ),
        }
        output
    }
}

/// Resume against the current buffers, including any guest resize, after
/// borrowing the shared stores once. Inactive calls need no native frames.
#[derive(Clone, Copy, Debug)]
pub enum TypedResume {
    Transform(jillclimb_typed_transform::Resume),
    Sort(jillclimb_typed_sort::Resume),
    Factory(jillclimb_typed_factory::Resume),
}

impl TypedResume {
    async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        registers: &mut [Value],
        result: Result<Value, Value>,
        output: &mut Result<WorkStep<Resume>, Fault<H::Error>>,
    ) where
        H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
    {
        match self {
            Self::Transform(next) => invoke!(
                *output,
                |next| Resume::Typed(Self::Transform(next)),
                next.resume(views, call, registers, result)
            ),
            Self::Sort(next) => invoke!(
                *output,
                |next| Resume::Typed(Self::Sort(next)),
                jillclimb_typed_sort::resume(views, registers, next, result)
            ),
            Self::Factory(next) => invoke!(
                *output,
                |next| Resume::Typed(Self::Factory(next)),
                next.resume(views, call, registers, result)
            ),
        }
    }
}

/// The regular expression protocols share the caller's result slot across
/// initial dispatch and all returns from guest callbacks.
#[derive(Clone, Copy, Debug)]
pub enum RegExpResume {
    Match(jillclimb_regexp_match_call::Resume),
    Protocol(jillclimb_regexp_protocol::Resume),
    Replace(jillclimb_regexp_replace_call::Resume),
    Split(jillclimb_regexp_split_call::Resume),
}

impl RegExpResume {
    async fn begin<H>(
        context: &Context<'_, H>,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        method: RegExpMethod,
        call: Call<'_>,
        output: &mut Result<WorkStep<Resume>, Fault<H::Error>>,
    ) where
        H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
    {
        let host = context.host;
        match method {
            RegExpMethod::Match => invoke!(
                *output,
                |next| Resume::RegExp(Self::Match(next)),
                jillclimb_regexp_match_call::begin(host, budget, heap, call)
            ),
            RegExpMethod::Replace => invoke!(
                *output,
                |next| Resume::RegExp(Self::Replace(next)),
                jillclimb_regexp_replace_call::begin(host, budget, heap, call)
            ),
            RegExpMethod::Split => invoke!(
                *output,
                |next| Resume::RegExp(Self::Split(next)),
                jillclimb_regexp_split_call::begin(
                    host,
                    budget,
                    heap,
                    call,
                    context.constructor_check()
                )
            ),
            RegExpMethod::Constructor
            | RegExpMethod::Escape
            | RegExpMethod::Species
            | RegExpMethod::Source
            | RegExpMethod::Flags
            | RegExpMethod::HasIndices
            | RegExpMethod::Global
            | RegExpMethod::IgnoreCase
            | RegExpMethod::Multiline
            | RegExpMethod::DotAll
            | RegExpMethod::Unicode
            | RegExpMethod::UnicodeSets
            | RegExpMethod::Sticky
            | RegExpMethod::Exec
            | RegExpMethod::Test
            | RegExpMethod::ToString
            | RegExpMethod::Compile => *output = Err(Fault::InvalidState),
            RegExpMethod::MatchAll | RegExpMethod::Search | RegExpMethod::Next => {
                pin!(jillclimb_call::map_into(
                    pin!(jillclimb_regexp_protocol::begin(
                        host,
                        budget,
                        heap,
                        method,
                        call,
                        context.constructor_check()
                    )),
                    protocol,
                    output
                ))
                .await
            }
        }
    }

    async fn resume<H>(
        self,
        context: &Context<'_, H>,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
        output: &mut Result<WorkStep<Resume>, Fault<H::Error>>,
    ) where
        H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
    {
        let host = context.host;
        match self {
            Self::Match(next) => invoke!(
                *output,
                |next| Resume::RegExp(Self::Match(next)),
                jillclimb_regexp_match_call::resume(host, budget, heap, registers, next, result)
            ),
            Self::Replace(next) => invoke!(
                *output,
                |next| Resume::RegExp(Self::Replace(next)),
                jillclimb_regexp_replace_call::resume(host, budget, heap, registers, next, result)
            ),
            Self::Split(next) => invoke!(
                *output,
                |next| Resume::RegExp(Self::Split(next)),
                jillclimb_regexp_split_call::resume(
                    host,
                    budget,
                    heap,
                    registers,
                    next,
                    result,
                    context.constructor_check()
                )
            ),
            Self::Protocol(next) => {
                pin!(jillclimb_call::map_into(
                    pin!(jillclimb_regexp_protocol::resume(
                        host,
                        budget,
                        heap,
                        next,
                        result,
                        context.constructor_check()
                    )),
                    protocol,
                    output
                ))
                .await
            }
        }
    }
}

/// All helpers share next and return. Joint and buffered helpers
/// stage each row in the native frame.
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
    {
        let kind = heap.kind(object)?;
        if matches!(kind, ObjectKind::JointIterator(_)) {
            return Ok(Some(Method::JointStep(method)));
        }
        if matches!(kind, ObjectKind::IteratorHelper(State::Buffered(_))) {
            return Ok(Some(Method::Buffered(method)));
        }
    }
    Ok(resolve(builtin))
}

const fn resolve(builtin: Builtin) -> Option<Method> {
    if let Builtin::Duration(DurationMethod::Compare) = builtin {
        return Some(Method::CompareDurations);
    }
    if let Builtin::Error(jillclimb_intrinsic::ErrorMethod::AggregateError) = builtin {
        return Some(Method::Aggregate);
    }
    if let Builtin::Iterator(method @ (IteratorMethod::Chunks | IteratorMethod::Windows)) = builtin
    {
        return Some(Method::Buffered(method));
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
    if let Builtin::Iterator(IteratorMethod::Join) = builtin {
        return Some(Method::IteratorJoin);
    }
    if let Builtin::Array(method) = builtin
        && jillclimb_array_join::handles(method)
    {
        return Some(Method::Join(method));
    }
    if let Some(service) = jillclimb_locale_array::Service::resolve(builtin) {
        return Some(Method::Locales(service));
    }
    if let Builtin::ListFormat(method) = builtin
        && !matches!(
            method,
            jillclimb_intrinsic::ListFormatMethod::SupportedLocalesOf
        )
    {
        return Some(Method::ListFormat(method));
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
    if let Builtin::Array(method @ (ArrayMethod::With | ArrayMethod::ToReversed)) = builtin {
        return Some(Method::Dense(method));
    }
    if let Builtin::Array(ArrayMethod::Flat) = builtin {
        return Some(Method::Flat(jillclimb_array_flat::Method::Flat));
    }
    if let Builtin::Array(ArrayMethod::FlatMap) = builtin {
        return Some(Method::Flat(jillclimb_array_flat::Method::FlatMap));
    }
    if let Builtin::Array(method) = builtin
        && jillclimb_array_sort::handles(method)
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
        if let Some(transform) = jillclimb_typed_transform::Method::select(method) {
            return Some(Method::TypedTransform(transform));
        }
        if jillclimb_typed_sort::handles(method) {
            return Some(Method::TypedSort(method));
        }
        if let Some(factory) = jillclimb_typed_factory::Method::select(method) {
            return Some(Method::TypedFactory(factory));
        }
        if jillclimb_array_join::handles_typed(method) {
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
            return Ok(jillclimb_temporal_compare::begin(call).map_resume(Resume::CompareDurations));
        }
        Method::Aggregate => invoke!(
            output,
            Resume::Aggregate,
            jillclimb_aggregate_builtin::begin(host, budget, heap, call)
        ),
        Method::Buffered(method) => invoke!(
            output,
            |next| Resume::Iterator(IteratorResume::Buffered(next)),
            jillclimb_iterator_buffered::begin(host, budget, heap, method, call)
        ),
        Method::Joint(method) => invoke!(
            output,
            |next| Resume::Iterator(IteratorResume::Joint(next)),
            jillclimb_iterator_joint::begin(host, budget, heap, method, call)
        ),
        Method::JointStep(method) => invoke!(
            output,
            |next| Resume::Iterator(IteratorResume::JointStep(next)),
            jillclimb_iterator_joint_step::begin(host, budget, heap, method, call)
        ),
        Method::ToArray => {
            let step = jillclimb_iterator_list::to_array(host, budget, heap, call)?;
            return Ok(step.map_resume(|next| Resume::Iterator(IteratorResume::ToArray(next))));
        }
        Method::IteratorJoin => invoke!(
            output,
            |next| Resume::Iterator(IteratorResume::Join(next)),
            jillclimb_iterator_join::begin(host, budget, heap, call)
        ),
        Method::Join(method) => invoke!(
            output,
            Resume::Join,
            jillclimb_array_join::begin(host, budget, heap, method, call)
        ),
        Method::TypedJoin(method) => invoke!(
            output,
            Resume::Join,
            jillclimb_array_join::begin_typed(&mut context.views(budget, heap), method, call)
        ),
        Method::Locales(service) => invoke!(
            output,
            Resume::Locales,
            service.begin(host, budget, heap, call)
        ),
        Method::ListFormat(method) => invoke!(
            output,
            Resume::ListFormat,
            jillclimb_list_format_call::begin(host, budget, heap, method, call)
        ),
        Method::TypedTransform(method) => invoke!(
            output,
            |next| Resume::Typed(TypedResume::Transform(next)),
            method.begin(&mut context.views(budget, heap), call)
        ),
        Method::Sum => invoke!(
            output,
            Resume::Sum,
            jillclimb_math_sum::begin(host, budget, heap, call)
        ),
        Method::RegExp(method) => {
            pin!(RegExpResume::begin(
                &context,
                budget,
                heap,
                method,
                call,
                &mut output
            ))
            .await;
        }
        Method::From(method) => {
            let mut factory = jillclimb_array_from::Factory::new(
                host,
                budget,
                heap,
                call,
                context.constructor_check(),
            );
            pin!(jillclimb_call::map_into(
                pin!(factory.begin(method)),
                factory_result,
                &mut output
            ))
            .await
        }
        Method::Dense(method) => invoke!(
            output,
            Resume::Dense,
            jillclimb_array_dense::begin(host, budget, heap, method, call)
        ),
        Method::Flat(method) => invoke!(
            output,
            Resume::Flat,
            jillclimb_array_flat::begin(host, budget, heap, method, call)
        ),
        Method::Sort(method) => invoke!(
            output,
            Resume::Sort,
            jillclimb_array_sort::begin(host, budget, heap, method, call)
        ),
        Method::TypedSort(method) => {
            let step = jillclimb_typed_sort::begin(&mut context.views(budget, heap), method, call)?;
            return Ok(step.map_resume(|next| Resume::Typed(TypedResume::Sort(next))));
        }
        Method::TypedFactory(method) => {
            let target = method.target(call, |id| context.is_constructor(budget, heap, id))?;
            invoke!(
                output,
                |next| Resume::Typed(TypedResume::Factory(next)),
                method.begin(&mut context.views(budget, heap), call, target)
            )
        }
        Method::String(method) => invoke!(
            output,
            Resume::String,
            jillclimb_string_arguments::begin(host, budget, heap, method, call)
        ),
        Method::Replace(method) => invoke!(
            output,
            Resume::Replace,
            jillclimb_string_call::begin_work(host, budget, heap, method, call)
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
            let mut cx = jillclimb_temporal_compare::Context {
                host,
                budget,
                heap,
                integers: context.integers,
            };
            pin!(jillclimb_call::map_into(
                pin!(jillclimb_temporal_compare::resume(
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
            jillclimb_aggregate_builtin::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Iterator(next) => invoke!(
            output,
            Resume::Iterator,
            next.resume(host, budget, heap, call, registers, result)
        ),
        Resume::Join(next) => invoke!(
            output,
            Resume::Join,
            jillclimb_array_join::resume(
                &mut context.views(budget, heap),
                call,
                registers,
                next,
                result
            )
        ),
        Resume::Locales(next) => invoke!(
            output,
            Resume::Locales,
            next.resume(host, budget, heap, call, registers, result)
        ),
        Resume::ListFormat(next) => invoke!(
            output,
            Resume::ListFormat,
            jillclimb_list_format_call::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Sum(next) => {
            let step = jillclimb_math_sum::resume(host, budget, heap, registers, next, result)?;
            return Ok(step.map_resume(Resume::Sum));
        }
        Resume::RegExp(next) => {
            pin!(next.resume(&context, budget, heap, registers, result, &mut output)).await;
        }
        Resume::From(next) => {
            let mut factory = jillclimb_array_from::Factory::new(
                host,
                budget,
                heap,
                call,
                context.constructor_check(),
            );
            pin!(jillclimb_call::map_into(
                pin!(factory.resume(next, result)),
                factory_result,
                &mut output
            ))
            .await
        }
        Resume::Dense(next) => invoke!(
            output,
            Resume::Dense,
            jillclimb_array_dense::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Flat(next) => invoke!(
            output,
            Resume::Flat,
            jillclimb_array_flat::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Sort(next) => invoke!(
            output,
            Resume::Sort,
            jillclimb_array_sort::resume(
                host,
                budget,
                heap,
                context.integers,
                registers,
                next,
                result
            )
        ),
        Resume::Typed(next) => {
            let mut views = context.views(budget, heap);
            pin!(next.resume(&mut views, call, registers, result, &mut output)).await;
        }
        Resume::String(next) => invoke!(
            output,
            Resume::String,
            jillclimb_string_arguments::resume(host, budget, heap, call, registers, next, result)
        ),
        Resume::Replace(next) => invoke!(
            output,
            Resume::Replace,
            jillclimb_string_call::resume_work(host, budget, heap, call, registers, next, result)
        ),
    }
    output
}

fn factory_result(step: CallStep<jillclimb_array_from::Resume>) -> WorkStep<Resume> {
    WorkStep::Run(step.map_resume(Resume::From))
}

fn protocol(step: CallStep<jillclimb_regexp_protocol::Resume>) -> WorkStep<Resume> {
    WorkStep::Run(step.map_resume(|next| Resume::RegExp(RegExpResume::Protocol(next))))
}

fn compare_result(step: CallStep<jillclimb_temporal_compare::Resume>) -> WorkStep<Resume> {
    WorkStep::Run(step.map_resume(Resume::CompareDurations))
}
