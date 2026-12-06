//! Dispatch through the native identity stored in a realm's function object.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, ObjectKind};
use intrinsic::{
    ArrayMethod, AsyncIteratorMethod, Builtin, FunctionMethod, IteratorMethod, Key,
    ModuleSourceMethod, Role, WellKnownSymbol,
};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

pub use json_builtin::{JsonHost, JsonRecord};
pub use regexp_builtin::{MatchFrame, MatchHost};

// Mutually exclusive operations use the storage of the active future.
// A nested poll returns only unit, avoiding a separate CallStep temporary
// for every arm on the native stack even in unoptimized builds.
macro_rules! invoke {
    ($slot:ident, $family:ident, $handler:expr) => {
        pin!(call::wrap(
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
pub trait BuiltinHost: JsonHost + MatchHost {}

impl<H> BuiltinHost for H where H: JsonHost + MatchHost {}

/// An instruction for the VM to retain in the initiating native frame.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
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
    Bind(function_builtin::Bind),
    Boolean(boolean_builtin::Resume),
    Collator(collator_builtin::Resume),
    Date(date_builtin::Resume),
    DateTimeFormat(date_format_call::Resume),
    Disposable(disposable_builtin::Resume),
    Error(error_builtin::Resume),
    HasInstance(instanceof::Resume),
    Intl(intl_builtin::Resume),
    Iterator(iterator_builtin::Resume),
    Locale(locale_builtin::Resume),
    Math(math_builtin::Resume),
    Object(object_builtin::Resume),
    Reflect(reflect_builtin::Resume),
    RegExp(regexp_builtin::Resume),
    String(string_call::Resume),
    Symbol(symbol_builtin::Resume),
    Uri(uri_builtin::Resume),
}

/// Group array operations so the outer dispatcher polls a single array
/// future and spends no native stack on inactive array continuations.
#[derive(Clone, Copy, Debug)]
enum ArrayResume {
    Method(array_builtin::Resume),
    Callback(array_callback::Resume),
    Iterator(array_iterator::Resume),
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
        if array_callback::handles(method) {
            let step = pin!(array_callback::call(host, budget, heap, method, call)).await?;
            return Ok(step.map_resume(Self::Callback));
        }
        if matches!(
            method,
            ArrayMethod::Keys | ArrayMethod::Values | ArrayMethod::Entries | ArrayMethod::Next
        ) {
            let step = pin!(array_iterator::begin(host, budget, heap, method, call)).await?;
            return Ok(step.map_resume(Self::Iterator));
        }
        let step = pin!(array_builtin::begin(host, budget, heap, method, call)).await?;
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
                let step = pin!(array_builtin::resume(
                    host, budget, heap, next, call, result
                ))
                .await?;
                Ok(step.map_resume(Self::Method))
            }
            Self::Callback(next) => {
                let step = pin!(array_callback::resume(host, budget, heap, next, result)).await?;
                Ok(step.map_resume(Self::Callback))
            }
            Self::Iterator(next) => {
                let step = pin!(array_iterator::resume(host, budget, heap, next, result)).await?;
                Ok(step.map_resume(Self::Iterator))
            }
        }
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
    H: BuiltinHost,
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
    H: BuiltinHost,
{
    check_call(host, budget, heap, call)?;
    if call.new_target.is_some() && !builtin.is_constructor() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    if builtin == Builtin::Function(FunctionMethod::Prototype) {
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
    }
    if builtin == Builtin::Function(FunctionMethod::ThrowTypeError) {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    if let Builtin::ModuleSource(method) = builtin {
        let result = match method {
            ModuleSourceMethod::Constructor => BuiltinStep::Error(ErrorKind::Type),
            // TODO(anp) Consult the host record's source kind once hosts can
            // provide module sources. No current object has this brand.
            ModuleSourceMethod::ToStringTag => BuiltinStep::Return(Value::Undefined),
        };
        return Ok(CallStep::Complete(result));
    }
    let def = builtin.definition();
    if builtin == Builtin::Iterator(IteratorMethod::Iterator)
        || builtin == Builtin::AsyncIterator(AsyncIteratorMethod::AsyncIterator)
        || (def.role == Role::Getter && def.key == Key::Symbol(WellKnownSymbol::Species))
    {
        return Ok(CallStep::Complete(BuiltinStep::Return(call.receiver)));
    }
    if let Builtin::Function(method @ (FunctionMethod::Call | FunctionMethod::Apply)) = builtin {
        let step = forward::begin(host, budget, heap, method, call)?;
        return Ok(step.map_resume(|()| Resume(Next::Forward)));
    }
    if builtin == Builtin::Function(FunctionMethod::Bind) {
        return invoke!(Bind, function_builtin::bind(host, budget, heap, call));
    }
    if builtin == Builtin::Function(FunctionMethod::HasInstance) {
        let step = instanceof::ordinary(host, budget, heap, call.receiver, call.arg(0))?;
        return Ok(step.map_resume(|next| Resume(Next::HasInstance(next))));
    }
    if let Builtin::Array(method) = builtin {
        return invoke!(Array, ArrayResume::begin(host, budget, heap, method, call));
    }
    if let Builtin::Iterator(method) = builtin {
        return invoke!(
            Iterator,
            iterator_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Symbol(method) = builtin {
        return invoke!(
            Symbol,
            symbol_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Disposable(method) = builtin {
        return invoke!(
            Disposable,
            disposable_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Uri(method) = builtin {
        return invoke!(Uri, uri_builtin::begin(host, budget, heap, method, call));
    }
    if matches!(
        builtin,
        Builtin::Collator(_) | Builtin::String(intrinsic::StringMethod::LocaleCompare)
    ) {
        return invoke!(
            Collator,
            collator_builtin::begin(host, budget, heap, builtin, call)
        );
    }
    if let Builtin::Date(method) = builtin {
        return invoke!(Date, date_builtin::begin(host, budget, heap, method, call));
    }
    if let Builtin::DateTimeFormat(method) = builtin {
        return invoke!(
            DateTimeFormat,
            date_format_call::begin(host, budget, heap, method, call)
        );
    }
    if let Some(class) = date_format_call::TemporalClass::date_locale(builtin) {
        return invoke!(
            DateTimeFormat,
            date_format_call::locale(host, budget, heap, class, call)
        );
    }
    if let Builtin::Error(method) = builtin {
        return invoke!(
            Error,
            error_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::RegExp(method) = builtin {
        return invoke!(
            RegExp,
            regexp_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::String(method) = builtin {
        return invoke!(String, string_call::begin(host, budget, heap, method, call));
    }
    if let Builtin::Intl(method) = builtin {
        return invoke!(Intl, intl_builtin::begin(host, budget, heap, method, call));
    }
    if let Builtin::Locale(method) = builtin {
        return invoke!(
            Locale,
            locale_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Boolean(method) = builtin {
        return invoke!(
            Boolean,
            boolean_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Math(method) = builtin {
        return invoke!(Math, math_builtin::begin(host, budget, heap, method, call));
    }
    if let Builtin::Object(method) = builtin {
        return invoke!(
            Object,
            object_builtin::begin(host, budget, heap, method, call)
        );
    }
    if let Builtin::Reflect(method) = builtin {
        return invoke!(
            Reflect,
            reflect_builtin::call(host, budget, heap, method, call)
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
            symbol_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Disposable(next) => invoke!(
            output,
            Disposable,
            disposable_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Uri(next) => invoke!(
            output,
            Uri,
            uri_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Array(next) => invoke!(output, Array, next.resume(host, budget, heap, call, result)),
        Next::Bind(next) => invoke!(
            output,
            Bind,
            function_builtin::resume_bind(host, budget, heap, call, next, result)
        ),
        Next::Iterator(next) => invoke!(
            output,
            Iterator,
            iterator_builtin::resume(host, budget, heap, next, result)
        ),
        Next::HasInstance(next) => {
            let step = instanceof::resume(host, budget, heap, next, result)?;
            return Ok(step.map_resume(|next| Resume(Next::HasInstance(next))));
        }
        Next::Date(next) => invoke!(
            output,
            Date,
            date_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::DateTimeFormat(next) => invoke!(
            output,
            DateTimeFormat,
            date_format_call::resume(host, budget, heap, next, call, result)
        ),
        Next::Collator(next) => invoke!(
            output,
            Collator,
            collator_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::Error(next) => invoke!(
            output,
            Error,
            error_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::RegExp(next) => invoke!(
            output,
            RegExp,
            regexp_builtin::resume(host, budget, heap, next, result)
        ),
        Next::String(next) => invoke!(
            output,
            String,
            string_call::resume(host, budget, heap, next, call, result)
        ),
        Next::Boolean(next) => invoke!(
            output,
            Boolean,
            boolean_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Intl(next) => invoke!(
            output,
            Intl,
            intl_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::Locale(next) => invoke!(
            output,
            Locale,
            locale_builtin::resume(host, budget, heap, next, result)
        ),
        Next::Math(next) => invoke!(
            output,
            Math,
            math_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::Object(next) => invoke!(
            output,
            Object,
            object_builtin::resume(host, budget, heap, next, call, result)
        ),
        Next::Reflect(next) => invoke!(
            output,
            Reflect,
            reflect_builtin::resume(host, budget, heap, next, result)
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
    H: BuiltinHost,
{
    check_call(host, budget, heap, call)?;
    let kind = heap.kind(formatter)?;
    if matches!(kind, ObjectKind::Collator { .. }) {
        return invoke!(
            Collator,
            collator_builtin::invoke(host, budget, heap, formatter, call)
        );
    }
    if matches!(kind, ObjectKind::DateTimeFormat { .. }) {
        return invoke!(
            DateTimeFormat,
            date_format_call::invoke(host, budget, heap, formatter, call)
        );
    }
    Err(Fault::InvalidState)
}

/// Validate all incoming handles before a built-in can grow the heap.
pub fn check_call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    call: Call<'_>,
) -> Result<(), Fault<H::Error>>
where
    H: BuiltinHost,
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
        return pin!(json_builtin::call(host, budget, heap, method, call)).await;
    }
    if let Builtin::Number(method) = builtin {
        return pin!(number_builtin::call(host, budget, heap, method, call)).await;
    }
    // TODO(anp) route additional families as their call handlers become available.
    Err(Fault::Unsupported)
}
