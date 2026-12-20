//! Dispatch through the native identity stored in a realm's function object.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{
    ArrayMethod, AsyncIteratorMethod, Builtin, ErrorMethod, FunctionMethod, IteratorMethod, Key,
    MathMethod, ModuleSourceMethod, Role, WellKnownSymbol,
};
use jillclimb_key_scope::{KeyOwner, Pending, Retained};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_clock::{Clock, ClockHost, NoClock};
pub use jillclimb_entropy::{Entropy, EntropyHost, NoEntropy};
pub use jillclimb_json_builtin::{JsonHost, JsonRecord};
pub use jillclimb_regexp_builtin::{MatchAccess, MatchFrame, MatchHost, RegExpAccess};

// Mutually exclusive operations use the storage of the active future.
// A nested poll returns only unit, avoiding a separate CallStep temporary
// for every arm on the native stack even in unoptimized builds.
macro_rules! invoke {
    ($slot:ident, $args:expr, $family:ident, $handler:expr) => {
        pin!(jillclimb_call::wrap(
            pin!($handler),
            |next| Resume(Next::$family(next), $args),
            &mut $slot
        ))
        .await
    };
    ($args:expr, $family:ident, $handler:expr) => {{
        let mut output = Err(Fault::InvalidState);
        invoke!(output, $args, $family, $handler);
        output
    }};
}

/// Storage services used by built-ins, always supplied by the executing realm.
pub trait BuiltinHost: JsonHost + RegExpAccess<MatchError = Self::Error> {}

impl<H> BuiltinHost for H where
    H: JsonHost + RegExpAccess<MatchError = <H as jillclimb_policy::Host>::Error>
{
}

/// Direct dispatch keeps borrowing the original arguments, even when
/// another call of the same arity runs before the reply.
#[derive(Clone, Copy, Debug)]
pub struct Resume<'a>(Next, &'a [Value]);

impl Resume<'_> {
    /// The VM can move its register stack while running guest code.
    pub fn park(self, slots: jillclimb_frame_slots::ArgumentSlots<'_>) -> Option<Parked> {
        slots.park(self.1, self.0).map(Parked)
    }

    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: BuiltinHost,
    {
        self.0.retained().abandon(budget, heap)
    }
}

/// A stack continuation can borrow arguments only from live frame slots.
#[derive(Clone, Copy, Debug)]
pub struct Parked(jillclimb_frame_slots::Saved<Next>);

impl Parked {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        matches!(self.0.state(), Next::Iterator(next) if next.preserves_throw(heap))
            || matches!(self.0.state(), Next::Object(next) if next.preserves_throw(heap))
    }

    pub fn in_frame(self, slots: jillclimb_frame_slots::ArgumentSlots<'_>) -> Option<Resume<'_>> {
        let (next, args) = self.0.enter(slots)?;
        Some(Resume(next, args))
    }

    /// Function.prototype.call, apply and Reflect.apply require tail calls.
    pub const fn forwards(&self) -> bool {
        matches!(self.0.state(), Next::Forward(_))
            || matches!(self.0.state(), Next::Reflect(phase) if phase.forwards())
    }

    /// Release a pending property list when its caller cannot run a guest step.
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: BuiltinHost,
    {
        self.0.state().retained().abandon(budget, heap)
    }
}

impl KeyOwner for Next {
    fn retained(&self) -> Retained {
        match self {
            Self::Object(next) => next.retained(),
            Self::Reflect(next) => next.retained(),
            Self::Forward(owner) => Retained::pending(*owner),
            Self::Iterator(next) => Retained::pending(next.owner()),
            Self::Math(next) => Retained::pending(next.owner()),
            Self::Array(_)
            | Self::Bind(_)
            | Self::Boolean(_)
            | Self::Date(_)
            | Self::Disposable(_)
            | Self::Error(_)
            | Self::ErrorStack(_)
            | Self::HasInstance(_)
            | Self::Intl(_)
            | Self::RegExp(_)
            | Self::String(_)
            | Self::Symbol(_)
            | Self::Uri(_) => Retained::new(None),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Forward(jillclimb_heap::PendingGetter<()>),
    Array(ArrayResume),
    Bind(jillclimb_function_builtin::Bind),
    Boolean(jillclimb_boolean_builtin::Resume),
    Date(jillclimb_date_builtin::Resume),
    Disposable(jillclimb_disposable_builtin::Resume),
    Error(jillclimb_error_builtin::Resume),
    ErrorStack(jillclimb_error_stack::Resume),
    HasInstance(jillclimb_instanceof::Resume),
    Intl(jillclimb_intl_dispatch::Resume),
    Iterator(jillclimb_iterator_builtin::Resume),
    Math(jillclimb_math_builtin::Resume),
    Object(jillclimb_object_builtin::Resume),
    Reflect(jillclimb_reflect_builtin::Resume),
    RegExp(jillclimb_regexp_builtin::Resume),
    String(jillclimb_string_call::Resume),
    Symbol(jillclimb_symbol_builtin::Resume),
    Uri(jillclimb_uri_builtin::Resume),
}

/// Group array operations so the outer dispatcher polls a single array
/// future and spends no native stack on inactive array continuations.
#[derive(Clone, Copy, Debug)]
enum ArrayResume {
    Method(jillclimb_array_builtin::Resume),
    Callback(jillclimb_array_callback::Resume),
    Iterator(jillclimb_array_iterator::Resume),
}

impl ArrayResume {
    async fn begin<'f, H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        method: ArrayMethod,
        call: Call<'f>,
        output: &mut Result<CallStep<Resume<'f>>, Fault<H::Error>>,
    ) where
        H: BuiltinHost,
    {
        // Reuse one output across handlers. Copies of every possible
        // continuation crowd deep writes off the module-job poll stack.
        let args = call.args;
        if jillclimb_array_callback::handles(method) {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_array_callback::call(
                    host, budget, heap, method, call
                )),
                |next| Resume(Next::Array(Self::Callback(next)), args),
                output,
            ))
            .await;
        } else if matches!(
            method,
            ArrayMethod::Keys | ArrayMethod::Values | ArrayMethod::Entries | ArrayMethod::Next
        ) {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_array_iterator::begin(
                    host, budget, heap, method, call
                )),
                |next| Resume(Next::Array(Self::Iterator(next)), args),
                output,
            ))
            .await;
        } else {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_array_builtin::begin(
                    host, budget, heap, method, call
                )),
                |next| Resume(Next::Array(Self::Method(next)), args),
                output,
            ))
            .await;
        }
    }

    async fn resume<'f, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &'f [Value],
        result: Result<Value, Value>,
        output: &mut Result<CallStep<Resume<'f>>, Fault<H::Error>>,
    ) where
        H: BuiltinHost,
    {
        match self {
            Self::Method(next) => {
                pin!(jillclimb_call::wrap(
                    pin!(jillclimb_array_builtin::resume(
                        host, budget, heap, next, args, result
                    )),
                    |next| Resume(Next::Array(Self::Method(next)), args),
                    output,
                ))
                .await
            }
            Self::Callback(next) => {
                pin!(jillclimb_call::wrap(
                    pin!(jillclimb_array_callback::resume(
                        host, budget, heap, next, result
                    )),
                    |next| Resume(Next::Array(Self::Callback(next)), args),
                    output,
                ))
                .await
            }
            Self::Iterator(next) => {
                pin!(jillclimb_call::wrap(
                    pin!(jillclimb_array_iterator::resume(
                        host, budget, heap, next, result
                    )),
                    |next| Resume(Next::Array(Self::Iterator(next)), args),
                    output,
                ))
                .await
            }
        }
    }
}

// Perform the synchronous checks together. Propagating each failure in
// the dispatch future separately reserves stack for multiple host errors.
enum Start {
    Complete(BuiltinStep),
    Random,
    Dispatch(Builtin),
}

impl Start {
    fn select<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        builtin: Builtin,
        call: Call<'_>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        check_call(host, budget, heap, call)?;
        if let Some(step) = immediate(builtin, call) {
            return Ok(Self::Complete(step));
        }
        if builtin == Builtin::Math(MathMethod::Random) && call.new_target.is_none() {
            return Ok(Self::Random);
        }
        Ok(Self::Dispatch(builtin))
    }
}

/// Single-step adapter for callers without a guest callback stack.
pub async fn dispatch<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: BuiltinHost + ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
{
    let step = pin!(begin(host, budget, heap, builtin, call)).await?;
    match step {
        CallStep::Complete(outcome) => Ok(outcome),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => {
            resume.abandon(budget, heap)?;
            Err(Fault::Unsupported)
        }
    }
}

/// Start a native operation. The VM validates references to its integer store,
/// checks constructor eligibility of the new target and schedules guest calls.
pub async fn begin<'f, H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    builtin: Builtin,
    call: Call<'f>,
) -> Result<CallStep<Resume<'f>>, Fault<H::Error>>
where
    H: BuiltinHost + ClockHost<<H as Host>::Error> + EntropyHost<<H as Host>::Error>,
{
    let builtin = match Start::select(host, budget, heap, builtin, call)? {
        Start::Complete(result) => return Ok(CallStep::Complete(result)),
        Start::Random => {
            let value = pin!(jillclimb_entropy::random(host, budget)).await?;
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(
                value,
            ))));
        }
        Start::Dispatch(builtin) => builtin,
    };
    if let Builtin::Function(FunctionMethod::HasInstance) = builtin {
        return invoke!(
            call.args,
            HasInstance,
            jillclimb_instanceof::ordinary(host, budget, heap, call.receiver, call.arg(0))
        );
    }
    if builtin == Builtin::Function(FunctionMethod::Call) {
        return function_step(host, budget, heap, jillclimb_forward::Method::Call, call);
    }
    if builtin == Builtin::Function(FunctionMethod::Apply) {
        return function_step(host, budget, heap, jillclimb_forward::Method::Apply, call);
    }
    if builtin == Builtin::Function(FunctionMethod::Bind) {
        return invoke!(
            call.args,
            Bind,
            jillclimb_function_builtin::bind(host, budget, heap, call)
        );
    }
    if let Builtin::Array(method) = builtin {
        let mut output = Err(Fault::InvalidState);
        pin!(ArrayResume::begin(
            host,
            budget,
            heap,
            method,
            call,
            &mut output
        ))
        .await;
        return output;
    }
    if let Builtin::Iterator(method) = builtin {
        return invoke!(
            call.args,
            Iterator,
            jillclimb_iterator_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Symbol(method) = builtin {
        return invoke!(
            call.args,
            Symbol,
            jillclimb_symbol_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Disposable(method) = builtin {
        return invoke!(
            call.args,
            Disposable,
            jillclimb_disposable_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Uri(method) = builtin {
        return invoke!(
            call.args,
            Uri,
            jillclimb_uri_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Some(method) = jillclimb_intl_dispatch::Method::select(builtin) {
        return invoke!(call.args, Intl, method.begin(host, budget, heap, call));
    }
    if let Builtin::Date(method) = builtin {
        return invoke!(
            call.args,
            Date,
            jillclimb_date_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Error(method) = builtin {
        let accessor = match method {
            ErrorMethod::GetStack => jillclimb_error_stack::Accessor::Get,
            ErrorMethod::SetStack => jillclimb_error_stack::Accessor::Set,
            ErrorMethod::Constructor
            | ErrorMethod::TypeError
            | ErrorMethod::EvalError
            | ErrorMethod::RangeError
            | ErrorMethod::ReferenceError
            | ErrorMethod::SyntaxError
            | ErrorMethod::UriError
            | ErrorMethod::AggregateError
            | ErrorMethod::SuppressedError
            | ErrorMethod::IsError
            | ErrorMethod::ToString => {
                return invoke!(
                    call.args,
                    Error,
                    jillclimb_error_builtin::begin(host, budget, heap, method, call)
                );
            }
        };
        return invoke!(
            call.args,
            ErrorStack,
            jillclimb_error_stack::begin(host, budget, heap, accessor, call)
        );
    }
    if let Builtin::RegExpLegacy(method) = builtin {
        return invoke!(
            call.args,
            RegExp,
            jillclimb_regexp_builtin::legacy(host, budget, heap, method, call)
        );
    }
    if let Builtin::RegExp(method) = builtin {
        return invoke!(
            call.args,
            RegExp,
            jillclimb_regexp_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::String(method) = builtin {
        // Replacements may need a register window after a guest hook. Do
        // not start the hook through an adapter unable to finish the call.
        let Some(method) = jillclimb_string_call::Ordinary::select(method) else {
            return Err(Fault::Unsupported);
        };
        return invoke!(
            call.args,
            String,
            jillclimb_string_call::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Boolean(method) = builtin {
        return invoke!(
            call.args,
            Boolean,
            jillclimb_boolean_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Math(method) = builtin {
        return invoke!(
            call.args,
            Math,
            jillclimb_math_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Object(method) = builtin {
        return invoke!(
            call.args,
            Object,
            jillclimb_object_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Reflect(method) = builtin {
        return invoke!(
            call.args,
            Reflect,
            jillclimb_reflect_builtin::call(host, budget, heap, method, call)
        );
    }
    let outcome = pin!(direct(host, budget, heap, builtin, call)).await?;
    Ok(CallStep::Complete(outcome))
}

/// Pass only guest returns and throws here. A terminal fault unwinds the VM
/// without resuming any native frame. Only variadic methods read the
/// original argument slots. Receivers and construction targets cannot change.
pub fn resume<'a, 'f, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    resume: Resume<'f>,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume<'f>>, Fault<H::Error>>>
where
    H: BuiltinHost,
{
    // Even an unpolled future must own the scratch retained by its guest call.
    let Resume(saved, args) = resume;
    let pending = Pending::new(saved, budget, heap);
    resume_pending(host, pending, args, result)
}

async fn resume_pending<'f, H>(
    host: &H,
    pending: Pending<'_, H, Next>,
    args: &'f [Value],
    result: Result<Value, Value>,
) -> Result<CallStep<Resume<'f>>, Fault<H::Error>>
where
    H: BuiltinHost,
{
    let (resume, budget, heap) = pending.enter(|_, budget, heap| {
        budget.check(host)?;
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        budget.charge(host, Resource::Fuel, 1)?;
        check_arguments(host, budget, heap, args)
    })?;
    let mut output = Err(Fault::InvalidState);
    match resume {
        Next::Forward(_) => {
            return Ok(CallStep::Complete(match result {
                Ok(value) => BuiltinStep::Return(value),
                Err(thrown) => BuiltinStep::Throw(thrown),
            }));
        }
        Next::Symbol(next) => invoke!(
            output,
            args,
            Symbol,
            jillclimb_symbol_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Disposable(next) => invoke!(
            output,
            args,
            Disposable,
            jillclimb_disposable_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Uri(next) => invoke!(
            output,
            args,
            Uri,
            jillclimb_uri_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Array(next) => {
            pin!(next.resume(host, budget, heap, args, result, &mut output)).await;
        }
        Next::Bind(next) => invoke!(
            output,
            args,
            Bind,
            jillclimb_function_builtin::resume_bind(
                host,
                budget,
                heap,
                args.get(1..).unwrap_or_default(),
                next,
                result
            )
        ),
        Next::Iterator(next) => invoke!(
            output,
            args,
            Iterator,
            jillclimb_iterator_builtin::resume(host, budget, heap, next, result)
        ),
        Next::HasInstance(next) => invoke!(
            output,
            args,
            HasInstance,
            jillclimb_instanceof::resume(host, budget, heap, next, result)
        ),
        Next::Date(next) => invoke!(
            output,
            args,
            Date,
            jillclimb_date_builtin::resume(host, budget, heap, next, result)
        ),
        Next::ErrorStack(next) => {
            invoke!(
                output,
                args,
                ErrorStack,
                next.resume(host, budget, heap, result)
            )
        }
        Next::Error(next) => invoke!(
            output,
            args,
            Error,
            jillclimb_error_builtin::resume(host, budget, heap, next, result)
        ),
        Next::RegExp(next) => invoke!(
            output,
            args,
            RegExp,
            jillclimb_regexp_builtin::resume(host, budget, heap, next, result)
        ),
        Next::String(next) => invoke!(
            output,
            args,
            String,
            jillclimb_string_call::resume(host, budget, heap, next, args, result)
        ),
        Next::Boolean(next) => invoke!(
            output,
            args,
            Boolean,
            jillclimb_boolean_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Intl(next) => invoke!(output, args, Intl, next.resume(host, budget, heap, result)),
        Next::Math(next) => {
            use jillclimb_math_builtin::{Reply, Resume};
            let reply = match next {
                Resume::Fixed(next) => Reply::Fixed(next),
                Resume::Many(next) => Reply::Many(next, args),
            };
            invoke!(
                output,
                args,
                Math,
                jillclimb_math_builtin::resume(host, budget, heap, reply, result)
            )
        }
        Next::Object(next) => invoke!(
            output,
            args,
            Object,
            jillclimb_object_builtin::resume(host, budget, heap, next, args, result)
        ),
        Next::Reflect(next) => invoke!(
            output,
            args,
            Reflect,
            jillclimb_reflect_builtin::resume(host, budget, heap, next, result)
        ),
    }
    output
}

/// Route cached date and comparison functions through their original objects.
pub async fn format<'f, H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatter: ObjectId,
    call: Call<'f>,
) -> Result<CallStep<Resume<'f>>, Fault<H::Error>>
where
    H: BuiltinHost + ClockHost<<H as Host>::Error>,
{
    check_call(host, budget, heap, call)?;
    let method = jillclimb_intl_dispatch::Method::bound(heap, formatter)?;
    invoke!(call.args, Intl, method.begin(host, budget, heap, call))
}

/// Validate all incoming handles before a built-in can grow the heap.
pub fn check_call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    call: Call<'_>,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge(host, Resource::Fuel, 1)?;
    // Check all incoming handles before any heap growth can make a stale
    // out-of-range ID appear valid.
    heap.check_value(call.receiver)?;
    if let Some(target) = call.new_target {
        heap.kind(target)?;
    }
    check_arguments(host, budget, heap, call.args)
}

fn check_arguments<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    args: &[Value],
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    for &arg in args {
        budget.charge(host, Resource::Fuel, 1)?;
        heap.check_value(arg)?;
    }
    Ok(())
}

// These operations need only the original identity and receiver. Finish
// with a small result before polling handlers that retain a continuation.
fn immediate(builtin: Builtin, call: Call<'_>) -> Option<BuiltinStep> {
    if call.new_target.is_some() && !builtin.is_constructor() {
        return Some(BuiltinStep::Error(ErrorKind::Type));
    }
    if builtin == Builtin::Function(FunctionMethod::Prototype) {
        return Some(BuiltinStep::Return(Value::Undefined));
    }
    if builtin == Builtin::Function(FunctionMethod::ThrowTypeError) {
        return Some(BuiltinStep::Error(ErrorKind::Type));
    }
    if let Builtin::ModuleSource(method) = builtin {
        let result = match method {
            ModuleSourceMethod::Constructor => BuiltinStep::Error(ErrorKind::Type),
            // TODO(anp) Consult the host record's source kind once hosts can
            // provide module sources. No current object has this brand.
            ModuleSourceMethod::ToStringTag => BuiltinStep::Return(Value::Undefined),
        };
        return Some(result);
    }
    let def = builtin.definition();
    if builtin == Builtin::Iterator(IteratorMethod::Iterator)
        || builtin == Builtin::AsyncIterator(AsyncIteratorMethod::AsyncIterator)
        || (def.role == Role::Getter && def.key == Key::Symbol(WellKnownSymbol::Species))
    {
        return Some(BuiltinStep::Return(call.receiver));
    }
    None
}

// These methods can forward to a guest function without awaiting storage.
// Widen their continuations outside the poll frame used by async handlers.
fn function_step<'f, H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: jillclimb_forward::Method,
    call: Call<'f>,
) -> Result<CallStep<Resume<'f>>, Fault<H::Error>>
where
    H: BuiltinHost,
{
    let step = jillclimb_forward::begin(host, budget, heap, method, call)?;
    step.try_map_resume(|()| {
        let owner = heap.suspend_getter(())?;
        Ok(Resume(Next::Forward(owner), call.args))
    })
}

async fn direct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: BuiltinHost,
{
    // Pin mutually exclusive handler futures in place. In unoptimized builds
    // IntoFuture temporaries would otherwise reserve stack space for every arm.
    if let Builtin::Json(method) = builtin {
        return pin!(jillclimb_json_builtin::call(
            host, budget, heap, method, call
        ))
        .await;
    }
    if let Builtin::Number(method) = builtin {
        return pin!(jillclimb_number_builtin::call(
            host, budget, heap, method, call
        ))
        .await;
    }
    // TODO(anp) route additional families as their call handlers become available.
    Err(Fault::Unsupported)
}
