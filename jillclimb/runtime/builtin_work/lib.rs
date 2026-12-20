//! Built-ins that retain variably sized scratch space in their native frame.
#![no_std]

use core::pin::pin;

use jillclimb_array_join::{Method as Stringify, Render};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::{Call, CallStep, WorkStep};
use jillclimb_constructors::Constructors;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{
    ArrayMethod, Builtin, DurationMethod, IteratorMethod, MathMethod, RegExpMethod, SortMethod,
    TypedArrayMethod,
};
use jillclimb_iterator_buffered::Method as BufferedMethod;
use jillclimb_iterator_joint::Method as JointMethod;
use jillclimb_iterator_state::{Command, State};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_regexp_exec::RegExpAccess;
use jillclimb_value::Value;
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
    H: HeapHost + BigIntHost + BufferHost + ProgramHost,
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

    const fn constructors(&self) -> Constructors<'a, H, H> {
        Constructors::new(self.host, self.programs)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Aggregate,
    ToArray,
    IteratorJoin,
    Joint(JointMethod),
    JointStep(Command),
    Buffered(BufferedMethod),
    Join(Stringify),
    TypedJoin(Render),
    Locales(jillclimb_locale_array::Service),
    ListFormat(jillclimb_list_format_call::Method),
    TypedTransform(jillclimb_typed_transform::Method),
    Sum,
    RegExp(RegExp),
    CompareDurations,
    From(jillclimb_array_from::Method),
    Dense(jillclimb_array_dense::Method),
    Flat(jillclimb_array_flat::Method),
    Sort(SortMethod),
    TypedSort(SortMethod),
    TypedFactory(jillclimb_typed_factory::Method),
    String(jillclimb_string_arguments::Method),
    Replace(jillclimb_string_call::Replacement),
}

#[derive(Clone, Copy, Debug)]
pub enum RegExp {
    Match,
    Protocol(jillclimb_regexp_protocol::Method),
    Replace,
    Split,
}

impl RegExp {
    const fn select(method: RegExpMethod) -> Option<Self> {
        if matches!(method, RegExpMethod::Match) {
            Some(Self::Match)
        } else if matches!(method, RegExpMethod::Replace) {
            Some(Self::Replace)
        } else if matches!(method, RegExpMethod::Split) {
            Some(Self::Split)
        } else if let Some(protocol) = jillclimb_regexp_protocol::Method::select(method) {
            Some(Self::Protocol(protocol))
        } else {
            None
        }
    }
}

/// A guest reply and a register allocation advance different operations.
/// Keeping the saved step private prevents substituting a throw for a
/// successful allocation or skipping a guest callback.
#[derive(Clone, Copy, Debug)]
pub enum Step<'a> {
    Run(CallStep<Resume<'a>>),
    Prepare(Preparation<Resume<'a>>),
}

impl<'a> Step<'a> {
    fn from_work(step: &WorkStep<Next>, slots: usize, args: &'a [Value]) -> Self {
        match *step {
            WorkStep::Run(step) => Self::Run(step.map_resume(|next| Resume {
                state: WorkState { next, slots },
                args,
            })),
            WorkStep::Prepare { slots, resume } => Self::Prepare(Preparation(Resume {
                state: WorkState {
                    next: resume,
                    slots,
                },
                args,
            })),
        }
    }
}

/// Direct calls keep the original argument slice, even across scratch growth.
#[derive(Clone, Copy, Debug)]
pub struct Resume<'a> {
    state: WorkState,
    args: &'a [Value],
}

impl Resume<'_> {
    pub fn park(self, slots: jillclimb_frame_slots::ArgumentSlots<'_>) -> Option<Parked> {
        slots.park(self.args, self.state).map(Parked)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Parked(jillclimb_frame_slots::Saved<WorkState>);

impl Parked {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        let next = &self.0.state().next;
        matches!(next, Next::From(n) if n.preserves_throw(heap))
            || matches!(next, Next::Sum(n) if n.preserves_throw())
            || matches!(next, Next::Iterator(n) if n.preserves_throw(heap))
    }
}

#[derive(Clone, Copy, Debug)]
struct WorkState {
    next: Next,
    slots: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct Preparation<R>(R);

impl Preparation<Resume<'_>> {
    pub const fn slots(self) -> usize {
        self.0.state.slots
    }

    pub fn park(
        self,
        slots: jillclimb_frame_slots::ArgumentSlots<'_>,
    ) -> Option<Preparation<Parked>> {
        self.0.park(slots).map(Preparation)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Reply<R> {
    Guest(R, Result<Value, Value>),
    Prepared(Preparation<R>),
}

impl Reply<Parked> {
    /// After a guest call or stack growth the VM must borrow the live slots again.
    pub fn in_frame(
        self,
        slots: jillclimb_frame_slots::ArgumentSlots<'_>,
    ) -> Option<Reply<Resume<'_>>> {
        let bind = |parked: Parked| {
            let (state, args) = parked.0.enter(slots)?;
            Some(Resume { state, args })
        };
        Some(match self {
            Self::Guest(next, result) => Reply::Guest(bind(next)?, result),
            Self::Prepared(Preparation(next)) => Reply::Prepared(Preparation(bind(next)?)),
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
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
    Replace(jillclimb_string_call::WorkResume),
}

/// A suspended iterator operation retains its own progress and uses the
/// register window from the same guest frame after each callback.
#[derive(Clone, Copy, Debug)]
enum IteratorResume {
    ToArray(jillclimb_iterator_list::ToArray),
    Join(jillclimb_iterator_join::Resume),
    Joint(jillclimb_iterator_joint::Resume),
    JointStep(jillclimb_iterator_joint_step::Resume),
    Buffered(jillclimb_iterator_buffered::Resume),
}

impl IteratorResume {
    fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        match self {
            Self::ToArray(n) => n.preserves_throw(),
            Self::Join(n) => n.preserves_throw(),
            Self::Buffered(n) => n.preserves_throw(),
            Self::Joint(n) => n.preserves_throw(heap),
            Self::JointStep(n) => n.preserves_throw(heap),
        }
    }

    async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut output = Err(Fault::InvalidState);
        match self {
            Self::Buffered(next) => invoke!(
                output,
                Self::Buffered,
                next.resume(host, budget, heap, registers, result)
            ),
            Self::Joint(next) => invoke!(
                output,
                Self::Joint,
                next.resume(host, budget, heap, args, registers, result)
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
enum TypedResume {
    Transform(jillclimb_typed_transform::Resume),
    Sort(jillclimb_typed_sort::Resume),
    Factory(jillclimb_typed_factory::Resume),
}

impl TypedResume {
    async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        args: &[Value],
        registers: &mut [Value],
        result: Result<Value, Value>,
        output: &mut Result<WorkStep<Next>, Fault<H::Error>>,
    ) where
        H: HeapHost + BigIntHost + BufferHost,
    {
        match self {
            Self::Transform(next) => invoke!(
                *output,
                |next| Next::Typed(Self::Transform(next)),
                next.resume(views, registers, result)
            ),
            Self::Sort(next) => invoke!(
                *output,
                |next| Next::Typed(Self::Sort(next)),
                jillclimb_typed_sort::resume(views, registers, next, result)
            ),
            Self::Factory(next) => invoke!(
                *output,
                |next| Next::Typed(Self::Factory(next)),
                next.resume(views, args, registers, result)
            ),
        }
    }
}

/// The regular expression protocols share the caller's result slot across
/// initial dispatch and all returns from guest callbacks.
#[derive(Clone, Copy, Debug)]
enum RegExpResume {
    Match(jillclimb_regexp_match_call::Resume),
    Protocol(jillclimb_regexp_protocol::Resume),
    Replace(jillclimb_regexp_replace_call::Resume),
    Split(jillclimb_regexp_split_call::Resume),
}

impl RegExpResume {
    async fn begin<H>(
        constructors: Constructors<'_, H, H>,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        method: RegExp,
        call: Call<'_>,
        output: &mut Result<WorkStep<Next>, Fault<H::Error>>,
    ) where
        H: HeapHost + ProgramHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let host = constructors.host();
        match method {
            RegExp::Match => invoke!(
                *output,
                |next| Next::RegExp(Self::Match(next)),
                jillclimb_regexp_match_call::begin(host, budget, heap, call)
            ),
            RegExp::Replace => invoke!(
                *output,
                |next| Next::RegExp(Self::Replace(next)),
                jillclimb_regexp_replace_call::begin(host, budget, heap, call)
            ),
            RegExp::Split => invoke!(
                *output,
                |next| Next::RegExp(Self::Split(next)),
                jillclimb_regexp_split_call::begin(host, budget, heap, call, constructors.check())
            ),
            RegExp::Protocol(method) => {
                pin!(jillclimb_call::map_into(
                    pin!(jillclimb_regexp_protocol::begin(
                        host,
                        budget,
                        heap,
                        method,
                        call,
                        constructors.check()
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
        constructors: Constructors<'_, H, H>,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
        output: &mut Result<WorkStep<Next>, Fault<H::Error>>,
    ) where
        H: HeapHost + ProgramHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let host = constructors.host();
        match self {
            Self::Match(next) => invoke!(
                *output,
                |next| Next::RegExp(Self::Match(next)),
                jillclimb_regexp_match_call::resume(host, budget, heap, registers, next, result)
            ),
            Self::Replace(next) => invoke!(
                *output,
                |next| Next::RegExp(Self::Replace(next)),
                jillclimb_regexp_replace_call::resume(host, budget, heap, registers, next, result)
            ),
            Self::Split(next) => invoke!(
                *output,
                |next| Next::RegExp(Self::Split(next)),
                jillclimb_regexp_split_call::resume(
                    host,
                    budget,
                    heap,
                    registers,
                    next,
                    result,
                    constructors.check()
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
                        constructors.check()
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
    let command = if let Builtin::Iterator(IteratorMethod::HelperNext) = builtin {
        Command::Next
    } else if let Builtin::Iterator(IteratorMethod::HelperReturn) = builtin {
        Command::Return
    } else {
        return Ok(resolve(builtin));
    };
    if let Value::Object(object) = receiver {
        let kind = heap.kind(object)?;
        if matches!(kind, ObjectKind::JointIterator(_)) {
            return Ok(Some(Method::JointStep(command)));
        }
        if matches!(kind, ObjectKind::IteratorHelper(State::Buffered(_))) {
            return Ok(Some(Method::Buffered(BufferedMethod::Helper(command))));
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
    if let Builtin::Iterator(IteratorMethod::Chunks) = builtin {
        return Some(Method::Buffered(BufferedMethod::Chunks));
    }
    if let Builtin::Iterator(IteratorMethod::Windows) = builtin {
        return Some(Method::Buffered(BufferedMethod::Windows));
    }
    if let Builtin::Iterator(IteratorMethod::Concat) = builtin {
        return Some(Method::Joint(JointMethod::Concat));
    }
    if let Builtin::Iterator(IteratorMethod::Zip) = builtin {
        return Some(Method::Joint(JointMethod::Zip));
    }
    if let Builtin::Iterator(IteratorMethod::ZipKeyed) = builtin {
        return Some(Method::Joint(JointMethod::ZipKeyed));
    }
    if let Builtin::Iterator(IteratorMethod::ToArray) = builtin {
        return Some(Method::ToArray);
    }
    if let Builtin::Iterator(IteratorMethod::Join) = builtin {
        return Some(Method::IteratorJoin);
    }
    if let Builtin::Array(ArrayMethod::Join) = builtin {
        return Some(Method::Join(Stringify::Render(Render::Join)));
    }
    if let Builtin::Array(ArrayMethod::ToLocaleString) = builtin {
        return Some(Method::Join(Stringify::Render(Render::ToLocaleString)));
    }
    if let Builtin::Array(ArrayMethod::ToString) = builtin {
        return Some(Method::Join(Stringify::ToString));
    }
    if let Some(service) = jillclimb_locale_array::Service::resolve(builtin) {
        return Some(Method::Locales(service));
    }
    if let Builtin::ListFormat(method) = builtin
        && let Some(method) = jillclimb_list_format_call::Method::select(method)
    {
        return Some(Method::ListFormat(method));
    }
    if let Builtin::Math(MathMethod::SumPrecise) = builtin {
        return Some(Method::Sum);
    }
    if let Builtin::RegExp(method) = builtin
        && let Some(method) = RegExp::select(method)
    {
        return Some(Method::RegExp(method));
    }
    if let Builtin::Array(ArrayMethod::From) = builtin {
        return Some(Method::From(jillclimb_array_from::Method::From));
    }
    if let Builtin::Array(ArrayMethod::Of) = builtin {
        return Some(Method::From(jillclimb_array_from::Method::Of));
    }
    if let Builtin::Array(ArrayMethod::With) = builtin {
        return Some(Method::Dense(jillclimb_array_dense::Method::With));
    }
    if let Builtin::Array(ArrayMethod::ToReversed) = builtin {
        return Some(Method::Dense(jillclimb_array_dense::Method::ToReversed));
    }
    if let Builtin::Array(ArrayMethod::Flat) = builtin {
        return Some(Method::Flat(jillclimb_array_flat::Method::Flat));
    }
    if let Builtin::Array(ArrayMethod::FlatMap) = builtin {
        return Some(Method::Flat(jillclimb_array_flat::Method::FlatMap));
    }
    if let Builtin::Array(ArrayMethod::Sort) = builtin {
        return Some(Method::Sort(SortMethod::Sort));
    }
    if let Builtin::Array(ArrayMethod::ToSorted) = builtin {
        return Some(Method::Sort(SortMethod::ToSorted));
    }
    if let Builtin::String(method) = builtin {
        if let Some(method) = jillclimb_string_call::Replacement::select(method) {
            return Some(Method::Replace(method));
        }
        if let Some(method) = jillclimb_string_arguments::Method::select(method) {
            return Some(Method::String(method));
        }
    }
    if let Builtin::TypedArray(method) = builtin {
        if let Some(transform) = jillclimb_typed_transform::Method::select(method) {
            return Some(Method::TypedTransform(transform));
        }
        if matches!(method, TypedArrayMethod::Sort) {
            return Some(Method::TypedSort(SortMethod::Sort));
        }
        if matches!(method, TypedArrayMethod::ToSorted) {
            return Some(Method::TypedSort(SortMethod::ToSorted));
        }
        if let Some(factory) = jillclimb_typed_factory::Method::select(method) {
            return Some(Method::TypedFactory(factory));
        }
        if matches!(method, TypedArrayMethod::Join) {
            return Some(Method::TypedJoin(Render::Join));
        }
        if matches!(method, TypedArrayMethod::ToLocaleString) {
            return Some(Method::TypedJoin(Render::ToLocaleString));
        }
    }
    None
}

/// The VM checks all incoming handles before dispatching a built-in.
pub async fn begin<'f, H>(
    context: Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'f>,
) -> Result<Step<'f>, Fault<H::Error>>
where
    H: HeapHost
        + BigIntHost
        + BufferHost
        + ProgramHost
        + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let host = context.host;
    let mut output = Err(Fault::InvalidState);
    match method {
        Method::CompareDurations => {
            output = jillclimb_temporal_compare::begin(heap, call)
                .map(|step| step.map_resume(Next::CompareDurations));
        }
        Method::Aggregate => invoke!(
            output,
            Next::Aggregate,
            jillclimb_aggregate_builtin::begin(host, budget, heap, call)
        ),
        Method::Buffered(method) => invoke!(
            output,
            |next| Next::Iterator(IteratorResume::Buffered(next)),
            jillclimb_iterator_buffered::begin(host, budget, heap, method, call)
        ),
        Method::Joint(method) => invoke!(
            output,
            |next| Next::Iterator(IteratorResume::Joint(next)),
            jillclimb_iterator_joint::begin(host, budget, heap, method, call)
        ),
        Method::JointStep(method) => invoke!(
            output,
            |next| Next::Iterator(IteratorResume::JointStep(next)),
            jillclimb_iterator_joint_step::begin(host, budget, heap, method, call)
        ),
        Method::ToArray => {
            output = jillclimb_iterator_list::to_array(host, budget, heap, call)
                .map(|step| step.map_resume(|next| Next::Iterator(IteratorResume::ToArray(next))));
        }
        Method::IteratorJoin => invoke!(
            output,
            |next| Next::Iterator(IteratorResume::Join(next)),
            jillclimb_iterator_join::begin(host, budget, heap, call)
        ),
        Method::Join(method) => invoke!(
            output,
            Next::Join,
            jillclimb_array_join::begin(host, budget, heap, method, call)
        ),
        Method::TypedJoin(method) => invoke!(
            output,
            Next::Join,
            jillclimb_array_join::begin_typed(&mut context.views(budget, heap), method, call)
        ),
        Method::Locales(service) => invoke!(
            output,
            Next::Locales,
            service.begin(host, budget, heap, call)
        ),
        Method::ListFormat(method) => invoke!(
            output,
            Next::ListFormat,
            jillclimb_list_format_call::begin(host, budget, heap, method, call)
        ),
        Method::TypedTransform(method) => invoke!(
            output,
            |next| Next::Typed(TypedResume::Transform(next)),
            method.begin(&mut context.views(budget, heap), call)
        ),
        Method::Sum => invoke!(
            output,
            Next::Sum,
            jillclimb_math_sum::begin(host, budget, heap, call)
        ),
        Method::RegExp(method) => {
            pin!(RegExpResume::begin(
                context.constructors(),
                budget,
                heap,
                method,
                call,
                &mut output
            ))
            .await;
        }
        Method::From(method) => {
            let constructors = context.constructors();
            let mut factory =
                jillclimb_array_from::Factory::new(host, budget, heap, constructors.check());
            pin!(jillclimb_call::map_into(
                pin!(factory.begin(method, call)),
                factory_result,
                &mut output
            ))
            .await
        }
        Method::Dense(method) => invoke!(
            output,
            Next::Dense,
            jillclimb_array_dense::begin(host, budget, heap, method, call)
        ),
        Method::Flat(method) => invoke!(
            output,
            Next::Flat,
            jillclimb_array_flat::begin(host, budget, heap, method, call)
        ),
        Method::Sort(method) => invoke!(
            output,
            Next::Sort,
            jillclimb_array_sort::begin(host, budget, heap, method, call)
        ),
        Method::TypedSort(method) => {
            output = jillclimb_typed_sort::begin(&mut context.views(budget, heap), method, call)
                .map(|step| step.map_resume(|next| Next::Typed(TypedResume::Sort(next))));
        }
        Method::TypedFactory(method) => {
            let constructors = context.constructors();
            invoke!(
                output,
                |next| Next::Typed(TypedResume::Factory(next)),
                method.begin(&mut context.views(budget, heap), call, constructors.check())
            )
        }
        Method::String(method) => invoke!(
            output,
            Next::String,
            jillclimb_string_arguments::begin(host, budget, heap, method, call)
        ),
        Method::Replace(method) => invoke!(
            output,
            Next::Replace,
            jillclimb_string_call::begin_work(host, budget, heap, method, call)
        ),
    }
    output.map(|step| Step::from_work(&step, 0, call.args))
}

pub async fn resume<'f, H>(
    context: Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    reply: Reply<Resume<'f>>,
) -> Result<Step<'f>, Fault<H::Error>>
where
    H: HeapHost
        + BigIntHost
        + BufferHost
        + ProgramHost
        + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let host = context.host;
    let mut output = Err(Fault::InvalidState);
    let (
        Resume {
            state: WorkState { next, slots },
            args,
        },
        result,
    ) = match reply {
        Reply::Guest(next, result) => {
            let (Ok(value) | Err(value)) = result;
            heap.check_value(value)?;
            (next, result)
        }
        Reply::Prepared(Preparation(next)) => (next, Ok(Value::Undefined)),
    };
    if slots != registers.len() {
        return Err(Fault::InvalidState);
    }
    match next {
        Next::CompareDurations(next) => {
            let mut cx = jillclimb_temporal_compare::Context {
                host,
                budget,
                heap,
                integers: context.integers,
            };
            pin!(jillclimb_call::map_into(
                pin!(jillclimb_temporal_compare::resume(
                    &mut cx, registers, next, result
                )),
                compare_result,
                &mut output,
            ))
            .await
        }
        Next::Aggregate(next) => invoke!(
            output,
            Next::Aggregate,
            jillclimb_aggregate_builtin::resume(host, budget, heap, registers, next, result)
        ),
        Next::Iterator(next) => invoke!(
            output,
            Next::Iterator,
            next.resume(host, budget, heap, args, registers, result)
        ),
        Next::Join(next) => invoke!(
            output,
            Next::Join,
            jillclimb_array_join::resume(&mut context.views(budget, heap), registers, next, result)
        ),
        Next::Locales(next) => invoke!(
            output,
            Next::Locales,
            next.resume(host, budget, heap, registers, result)
        ),
        Next::ListFormat(next) => invoke!(
            output,
            Next::ListFormat,
            jillclimb_list_format_call::resume(host, budget, heap, registers, next, result)
        ),
        Next::Sum(next) => {
            let step = jillclimb_math_sum::resume(host, budget, heap, registers, next, result)?;
            output = Ok(step.map_resume(Next::Sum));
        }
        Next::RegExp(next) => {
            pin!(next.resume(
                context.constructors(),
                budget,
                heap,
                registers,
                result,
                &mut output
            ))
            .await;
        }
        Next::From(next) => {
            let constructors = context.constructors();
            let mut factory =
                jillclimb_array_from::Factory::new(host, budget, heap, constructors.check());
            pin!(jillclimb_call::map_into(
                pin!(factory.resume(next, args, result)),
                factory_result,
                &mut output
            ))
            .await
        }
        Next::Dense(next) => invoke!(
            output,
            Next::Dense,
            jillclimb_array_dense::resume(host, budget, heap, registers, next, result)
        ),
        Next::Flat(next) => invoke!(
            output,
            Next::Flat,
            jillclimb_array_flat::resume(host, budget, heap, registers, next, result)
        ),
        Next::Sort(next) => invoke!(
            output,
            Next::Sort,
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
        Next::Typed(next) => {
            let mut views = context.views(budget, heap);
            pin!(next.resume(&mut views, args, registers, result, &mut output)).await;
        }
        Next::String(next) => invoke!(
            output,
            Next::String,
            jillclimb_string_arguments::resume(host, budget, heap, args, registers, next, result)
        ),
        Next::Replace(next) => invoke!(
            output,
            Next::Replace,
            jillclimb_string_call::resume_work(host, budget, heap, registers, next, result)
        ),
    }
    output.map(|step| Step::from_work(&step, slots, args))
}

fn factory_result(step: CallStep<jillclimb_array_from::Resume>) -> WorkStep<Next> {
    WorkStep::Run(step.map_resume(Next::From))
}

fn protocol(step: CallStep<jillclimb_regexp_protocol::Resume>) -> WorkStep<Next> {
    WorkStep::Run(step.map_resume(|next| Next::RegExp(RegExpResume::Protocol(next))))
}

fn compare_result(step: CallStep<jillclimb_temporal_compare::Resume>) -> WorkStep<Next> {
    WorkStep::Run(step.map_resume(Next::CompareDurations))
}
