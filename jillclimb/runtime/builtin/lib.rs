//! Dispatch through the native identity stored in a realm's function object.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{
    ArrayMethod, AsyncIteratorMethod, Builtin, ErrorMethod, FunctionMethod, IteratorMethod, Key,
    MathMethod, ModuleSourceMethod, Role, WellKnownSymbol,
};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_clock::{Clock, ClockHost, NoClock};
pub use jillclimb_entropy::{Entropy, EntropyHost, NoEntropy};
pub use jillclimb_json_builtin::{JsonHost, JsonQuoting, JsonRecord};
pub use jillclimb_regexp_builtin::{MatchAccess, MatchFrame, MatchHost, RegExpAccess};

// Mutually exclusive operations use the storage of the active future.
// A nested poll returns only unit, avoiding a separate CallStep temporary
// for every arm on the native stack even in unoptimized builds.
macro_rules! invoke {
    ($slot:ident, $family:ident, $handler:expr) => {
        pin!(jillclimb_call::wrap(
            pin!($handler),
            |next| Resume(Next::$family(next)),
            &mut $slot
        ))
        .await
    };
    ($family:ident, $handler:expr) => {{
        let mut output = Err(Fault::InvalidState);
        invoke!(output, $family, $handler);
        output
    }};
}

/// Storage services used by built-ins, always supplied by the executing realm.
pub trait BuiltinHost: JsonHost + RegExpAccess<MatchError = Self::Error> {}

impl<H> BuiltinHost for H where
    H: JsonHost + RegExpAccess<MatchError = <H as jillclimb_policy::Host>::Error>
{
}

/// An instruction for the VM to retain in the initiating native frame.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    /// Function.prototype.call, apply and Reflect.apply require tail calls.
    pub const fn forwards(&self) -> bool {
        matches!(self.0, Next::Forward)
            || matches!(&self.0, Next::Reflect(phase) if phase.forwards())
    }

    /// Release a pending property list when its caller cannot run a guest step.
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: BuiltinHost,
    {
        if let Next::Object(next) = self.0 {
            next.abandon(budget, heap)?;
        } else if let Next::Reflect(next) = self.0 {
            next.abandon(budget, heap)?;
        }
        Ok(())
    }
}

/// Own the continuation until validation transfers it to the native handler.
struct Pending<'a, H: BuiltinHost> {
    realm: Option<(&'a mut Budget, &'a mut Heap<H>)>,
    resume: Resume,
}

impl<H> Pending<'_, H>
where
    H: BuiltinHost,
{
    /// Keep ownership during every check that can fail before dispatch.
    fn validate(
        &mut self,
        host: &H,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<(), Fault<H::Error>> {
        let (budget, heap) = self.realm.as_mut().ok_or(Fault::InvalidState)?;
        check_call(host, budget, heap, call)?;
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)
    }
}

impl<H: BuiltinHost> Drop for Pending<'_, H> {
    fn drop(&mut self) {
        if let Some((budget, heap)) = self.realm.take()
            && self.resume.abandon(budget, heap).is_err()
        {
            budget.invalidate();
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Forward,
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
    async fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        method: ArrayMethod,
        call: Call<'_>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: BuiltinHost,
    {
        if jillclimb_array_callback::handles(method) {
            let step = pin!(jillclimb_array_callback::call(
                host, budget, heap, method, call
            ))
            .await?;
            return Ok(step.map_resume(Self::Callback));
        }
        if matches!(
            method,
            ArrayMethod::Keys | ArrayMethod::Values | ArrayMethod::Entries | ArrayMethod::Next
        ) {
            let step = pin!(jillclimb_array_iterator::begin(
                host, budget, heap, method, call
            ))
            .await?;
            return Ok(step.map_resume(Self::Iterator));
        }
        let step = pin!(jillclimb_array_builtin::begin(
            host, budget, heap, method, call
        ))
        .await?;
        Ok(step.map_resume(Self::Method))
    }

    async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: BuiltinHost,
    {
        match self {
            Self::Method(next) => {
                let step = pin!(jillclimb_array_builtin::resume(
                    host, budget, heap, next, call, result
                ))
                .await?;
                Ok(step.map_resume(Self::Method))
            }
            Self::Callback(next) => {
                let step = pin!(jillclimb_array_callback::resume(
                    host, budget, heap, next, result
                ))
                .await?;
                Ok(step.map_resume(Self::Callback))
            }
            Self::Iterator(next) => {
                let step = pin!(jillclimb_array_iterator::resume(
                    host, budget, heap, next, result
                ))
                .await?;
                Ok(step.map_resume(Self::Iterator))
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
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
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
    if let Builtin::Function(
        method @ (FunctionMethod::Call | FunctionMethod::Apply | FunctionMethod::HasInstance),
    ) = builtin
    {
        return function_step(host, budget, heap, method, call);
    }
    if builtin == Builtin::Function(FunctionMethod::Bind) {
        return invoke!(
            Bind,
            jillclimb_function_builtin::bind(host, budget, heap, call)
        );
    }
    if let Builtin::Array(method) = builtin {
        return invoke!(Array, ArrayResume::begin(host, budget, heap, method, call));
    }
    if let Builtin::Iterator(method) = builtin {
        return invoke!(
            Iterator,
            jillclimb_iterator_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Symbol(method) = builtin {
        return invoke!(
            Symbol,
            jillclimb_symbol_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Disposable(method) = builtin {
        return invoke!(
            Disposable,
            jillclimb_disposable_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Uri(method) = builtin {
        return invoke!(
            Uri,
            jillclimb_uri_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Some(method) = jillclimb_intl_dispatch::Method::select(builtin) {
        return invoke!(Intl, method.begin(host, budget, heap, call));
    }
    if let Builtin::Date(method) = builtin {
        return invoke!(
            Date,
            jillclimb_date_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Error(method) = builtin {
        if matches!(method, ErrorMethod::GetStack | ErrorMethod::SetStack) {
            return invoke!(
                ErrorStack,
                jillclimb_error_stack::begin(host, budget, heap, method, call)
            );
        }
        return invoke!(
            Error,
            jillclimb_error_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::RegExpLegacy(method) = builtin {
        return invoke!(
            RegExp,
            jillclimb_regexp_builtin::legacy(host, budget, heap, method, call)
        );
    }
    if let Builtin::RegExp(method) = builtin {
        return invoke!(
            RegExp,
            jillclimb_regexp_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::String(method) = builtin {
        return invoke!(
            String,
            jillclimb_string_call::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Boolean(method) = builtin {
        return invoke!(
            Boolean,
            jillclimb_boolean_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Math(method) = builtin {
        return invoke!(
            Math,
            jillclimb_math_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Object(method) = builtin {
        return invoke!(
            Object,
            jillclimb_object_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Reflect(method) = builtin {
        return invoke!(
            Reflect,
            jillclimb_reflect_builtin::call(host, budget, heap, method, call)
        );
    }
    let outcome = pin!(direct(host, budget, heap, builtin, call)).await?;
    Ok(CallStep::Complete(outcome))
}

/// Pass only guest returns and throws here. A terminal fault unwinds the VM
/// without resuming any native frame. `call` belongs to the original frame.
pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: BuiltinHost,
{
    // Even an unpolled future must own the scratch retained by its guest call.
    let pending = Pending {
        realm: Some((budget, heap)),
        resume,
    };
    resume_pending(host, pending, call, result)
}

async fn resume_pending<H>(
    host: &H,
    mut pending: Pending<'_, H>,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: BuiltinHost,
{
    pending.validate(host, call, result)?;
    let mut output = Err(Fault::InvalidState);
    let (budget, heap) = pending.realm.take().ok_or(Fault::InvalidState)?;
    match pending.resume.0 {
        Next::Forward => {
            return Ok(CallStep::Complete(match result {
                Ok(value) => BuiltinStep::Return(value),
                Err(thrown) => BuiltinStep::Throw(thrown),
            }));
        }
        Next::Symbol(next) => invoke!(
            output,
            Symbol,
            jillclimb_symbol_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Disposable(next) => invoke!(
            output,
            Disposable,
            jillclimb_disposable_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Uri(next) => invoke!(
            output,
            Uri,
            jillclimb_uri_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Array(next) => invoke!(output, Array, next.resume(host, budget, heap, call, result)),
        Next::Bind(next) => invoke!(
            output,
            Bind,
            jillclimb_function_builtin::resume_bind(host, budget, heap, call, next, result)
        ),
        Next::Iterator(next) => invoke!(
            output,
            Iterator,
            jillclimb_iterator_builtin::resume(host, budget, heap, next, result)
        ),
        Next::HasInstance(next) => {
            return has_instance(jillclimb_instanceof::resume(
                host, budget, heap, next, result,
            ));
        }
        Next::Date(next) => invoke!(
            output,
            Date,
            jillclimb_date_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::ErrorStack(next) => {
            invoke!(output, ErrorStack, next.resume(host, budget, heap, result))
        }
        Next::Error(next) => invoke!(
            output,
            Error,
            jillclimb_error_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::RegExp(next) => invoke!(
            output,
            RegExp,
            jillclimb_regexp_builtin::resume(host, budget, heap, next, result)
        ),
        Next::String(next) => invoke!(
            output,
            String,
            jillclimb_string_call::resume(host, budget, heap, next, call, result)
        ),
        Next::Boolean(next) => invoke!(
            output,
            Boolean,
            jillclimb_boolean_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Intl(next) => invoke!(output, Intl, next.resume(host, budget, heap, call, result)),
        Next::Math(next) => invoke!(
            output,
            Math,
            jillclimb_math_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::Object(next) => invoke!(
            output,
            Object,
            jillclimb_object_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::Reflect(next) => invoke!(
            output,
            Reflect,
            jillclimb_reflect_builtin::resume(host, budget, heap, next, result)
        ),
    }
    output
}

/// Route cached date and comparison functions through their original objects.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatter: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: BuiltinHost + ClockHost<<H as Host>::Error>,
{
    check_call(host, budget, heap, call)?;
    let method = jillclimb_intl_dispatch::Method::bound(heap, formatter)?;
    invoke!(Intl, method.begin(host, budget, heap, call))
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
    budget.charge(host, Resource::Fuel, 1)?;
    // Check all incoming handles before any heap growth can make a stale
    // out-of-range ID appear valid.
    heap.check_value(call.receiver)?;
    if let Some(target) = call.new_target {
        heap.kind(target)?;
    }
    for &arg in call.args {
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
fn function_step<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    method: FunctionMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: BuiltinHost,
{
    if method == FunctionMethod::HasInstance {
        return has_instance(jillclimb_instanceof::ordinary(
            host,
            budget,
            heap,
            call.receiver,
            call.arg(0),
        ));
    }
    let step = jillclimb_forward::begin(host, budget, heap, method, call)?;
    Ok(step.map_resume(|()| Resume(Next::Forward)))
}

fn has_instance<E>(
    step: Result<CallStep<jillclimb_instanceof::Resume>, Fault<E>>,
) -> Result<CallStep<Resume>, Fault<E>> {
    let step = step?;
    Ok(step.map_resume(|next| Resume(Next::HasInstance(next))))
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
