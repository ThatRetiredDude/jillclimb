//! Proxy `[[OwnPropertyKeys]]` with explicit calls for nested internal methods.
#![no_std]

use core::pin::pin;

use jillclimb_array_length::Step;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_error_object::{Diagnostic, TypeMessage};
use jillclimb_heap::{Heap, HeapHost, KeyBuilder, KeyInquiry, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_key_list::{Array, List, Reported};
use jillclimb_key_scope::{KeyOwner, KeyScope, Retained};
use jillclimb_policy::{Budget, Fault};
use jillclimb_proxy_trap::{Method, Reflect, reflect};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase<(KeyInquiry, Inquiry), Reported>);

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.retained().abandon(budget, heap)
    }
}

impl KeyOwner for Resume {
    fn retained(&self) -> Retained {
        match &self.0 {
            Phase::Inquiry((owner, _)) => Retained::inquiry(*owner),
            Phase::Element(read) => Retained::building(read.builder),
            Phase::Report(_, list, _) => list.retained(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase<I = Inquiry, L = List> {
    Inquiry(I),
    Element(Read),
    Report(ObjectId, L, Question),
}

impl Phase {
    async fn advance<H>(
        self,
        host: &H,
        mut scope: KeyScope<'_, H, Resume>,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (budget, heap) = scope.parts();
        match self {
            Self::Inquiry(Inquiry::Lookup(slots)) => {
                let step = invoke(heap, slots, value)?;
                inquire(host, budget, heap, step)
            }
            Self::Inquiry(Inquiry::Forward) => {
                Array::new(heap, value)?;
                Ok(Complete(Return(value)))
            }
            Self::Inquiry(Inquiry::Result(target)) => {
                let Value::Object(array) = value else {
                    return Ok(TYPE_ERROR);
                };
                let key = pin!(jillclimb_array_like::length_key(host, budget, heap)).await?;
                let getter = jillclimb_array_length::Resume::getter(heap)?;
                let step = reflect(
                    heap,
                    array,
                    Reflect::Get {
                        key: PropertyKey::String(key).into(),
                        receiver: None,
                    },
                    Inquiry::Length(Input { target, array }, getter),
                )?;
                inquire(host, budget, heap, step)
            }
            Self::Inquiry(Inquiry::Length(input, next)) => {
                pin!(input.length(host, budget, heap, next, value)).await
            }
            Self::Element(read) => pin!(read.next(host, scope, Some(value))).await,
            Self::Report(target, list, question) => {
                let report = Report { target, list };
                let step = pin!(question.advance(report, host, budget, heap, value)).await;
                report.finish(scope, step)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Question {
    Extensible,
    Target(bool),
    Attributes(Check, PropertyKey),
}

impl Question {
    async fn advance<H>(
        self,
        report: Report,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Extensible => {
                let Value::Boolean(extensible) = value else {
                    return Err(Fault::InvalidState);
                };
                reflect(
                    heap,
                    report.target,
                    Reflect::OwnKeys,
                    Self::Target(extensible),
                )
            }
            Self::Target(extensible) => {
                let keys = Array::new(heap, value)?;
                let check = Check {
                    keys,
                    extensible,
                    missing: None,
                };
                pin!(check.next(report, host, budget, heap)).await
            }
            Self::Attributes(mut check, key) => {
                let attributes = jillclimb_proxy_trap::attributes(host, budget, heap, value)?;
                let fixed = attributes.is_some_and(|a| !a.configurable);
                if (fixed || !check.extensible)
                    && !report.list.match_key(host, budget, heap, key)?
                {
                    // §10.5.11 checks all non-configurable keys first,
                    // preserving the original order within both groups.
                    if fixed && !matches!(check.missing, Some(Missing::Fixed(_))) {
                        check.missing = Some(Missing::Fixed(key.into()));
                    } else if check.missing.is_none() {
                        check.missing = Some(Missing::Configurable(key.into()));
                    }
                }
                pin!(check.next(report, host, budget, heap)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Inquiry {
    Lookup(ProxySlots),
    Forward,
    Result(ObjectId),
    Length(Input, jillclimb_array_length::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Input {
    target: ObjectId,
    array: ObjectId,
}

impl Input {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        next: jillclimb_array_length::Resume,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = pin!(jillclimb_array_length::resume(
            host,
            budget,
            heap,
            next,
            Ok(value)
        ))
        .await?;
        let length = match step {
            Step::Length(length) => length.get(),
            Step::Invoke(step) => {
                let step = step.map_resume(|next| Inquiry::Length(self, next));
                return inquire(host, budget, heap, step);
            }
        };
        let builder = KeyBuilder::begin(host, budget, heap)?;
        let read = Read {
            input: self,
            builder,
            index: 0,
            length,
        };
        let scope = KeyScope::start(builder.keys(), budget, heap)?;
        pin!(read.next(host, scope, None)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Read {
    input: Input,
    builder: KeyBuilder,
    index: usize,
    length: usize,
}

impl Read {
    async fn next<H>(
        mut self,
        host: &H,
        mut scope: KeyScope<'_, H, Resume>,
        returned: Option<Value>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (budget, heap) = scope.parts();
        if let Some(value) = returned {
            // CreateListFromArrayLike rejects the first non-key immediately.
            let Some(key) = PropertyKey::from_value(value) else {
                let message =
                    Diagnostic::Type("Proxy ownKeys: each key must be a string or symbol");
                let id = pin!(message.create(host, budget, heap)).await?;
                return scope.finish(Ok(Complete(Throw(Value::Object(id)))));
            };
            pin!(self.builder.push(host, budget, heap, key)).await?;
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if self.index < self.length {
            let name = pin!(jillclimb_array_like::index_key(
                host, budget, heap, self.index
            ))
            .await?;
            let step = reflect(
                heap,
                self.input.array,
                Reflect::Get {
                    key: PropertyKey::String(name).into(),
                    receiver: None,
                },
                Resume(Phase::Element(self)),
            );
            return scope.finish(step);
        }
        let Some(list) = List::distinct(host, budget, heap, self.builder.keys()).await? else {
            return scope.finish(Ok(TYPE_ERROR));
        };
        if list.length() != self.length {
            return Err(Fault::InvalidState);
        }
        let target = self.input.target;
        let step = reflect(heap, target, Reflect::IsExtensible, Question::Extensible);
        Report { target, list }.finish(scope, step)
    }
}

#[derive(Clone, Copy, Debug)]
struct Report {
    target: ObjectId,
    list: List,
}

impl Report {
    fn finish<H>(
        self,
        scope: KeyScope<'_, H, Resume>,
        step: Result<CallStep<Question>, Fault<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match step {
            Ok(Complete(done)) => scope.finish(Ok(Complete(done))),
            Ok(step) => {
                let list = Reported::suspend(self.list, scope)?;
                Ok(step.map_resume(|question| Resume(Phase::Report(self.target, list, question))))
            }
            Err(error) => scope.finish(Err(error)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Check {
    keys: Array,
    extensible: bool,
    missing: Option<Missing>,
}

#[derive(Clone, Copy, Debug)]
enum Missing {
    Fixed(ReportedKey),
    Configurable(ReportedKey),
}

impl Check {
    async fn next<H>(
        mut self,
        report: Report,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Question>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Read every descriptor even after discovering a mismatch. A nested
        // proxy's later descriptor trap may run guest code or throw.
        if let Some(key) = self.keys.next(host, budget, heap)? {
            return jillclimb_proxy_trap::own_attributes(
                heap,
                report.target,
                key,
                Question::Attributes(self, key),
            );
        }
        if let Some(violation) = self.violation(report, host, budget, heap).await? {
            let id = pin!(violation.error(host, budget, heap)).await?;
            return Ok(Complete(Throw(Value::Object(id))));
        }
        let array = pin!(report.list.publish(host, budget, heap)).await?;
        Ok(Complete(Return(Value::Object(array))))
    }

    async fn violation<H>(
        &self,
        report: Report,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<Violation>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(missing) = self.missing {
            return Ok(Some(Violation::Missing(missing)));
        }
        let count = usize::try_from(self.keys.length()).map_err(|_| Fault::Overflow)?;
        if self.extensible || count == report.list.length() {
            return Ok(None);
        }
        // On the error path only, find the first extra key in trap order.
        if let Some(key) = report
            .list
            .keys()
            .first_unmatched(host, budget, heap)
            .await?
        {
            return Ok(Some(Violation::Unexpected(key.into())));
        }
        Err(Fault::InvalidState)
    }
}

/// Discard symbol identity when recording a mismatch. Neither a pending
/// diagnostic nor its formatter can inspect a private symbol description.
#[derive(Clone, Copy, Debug)]
enum ReportedKey {
    String(StringId),
    Symbol,
}

impl From<PropertyKey> for ReportedKey {
    fn from(key: PropertyKey) -> Self {
        match key {
            PropertyKey::String(id) => Self::String(id),
            PropertyKey::Symbol(_) => Self::Symbol,
        }
    }
}

enum Violation {
    Missing(Missing),
    Unexpected(ReportedKey),
}

impl Violation {
    async fn error<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let closed = "' for a non-extensible target";
        let (before, key, after) = match self {
            Self::Missing(Missing::Fixed(key)) => (
                "Proxy ownKeys: omitted non-configurable property '",
                key,
                "'",
            ),
            Self::Missing(Missing::Configurable(key)) => {
                ("Proxy ownKeys: missing key '", key, closed)
            }
            Self::Unexpected(key) => ("Proxy ownKeys: unexpected key '", key, closed),
        };
        match key {
            ReportedKey::Symbol => {
                let detail = Diagnostic::Type("Proxy ownKeys: symbol keys do not match the target");
                pin!(detail.create(host, budget, heap)).await
            }
            ReportedKey::String(id) => {
                let detail = TypeMessage {
                    before,
                    value: Value::String(id),
                    after,
                };
                pin!(detail.create(host, budget, heap)).await
            }
        }
    }
}

type Admitted<'a, H> = (KeyScope<'a, H, Resume>, Phase);

/// Own the scratch list before polling, without storing a second complete
/// proxy polling frame in every suspended Reflect operation.
pub struct Reply<'h, 'a, H: HeapHost> {
    host: &'h H,
    result: Result<Value, Value>,
    joined: Result<Admitted<'a, H>, Fault<H::Error>>,
}

impl<H: HeapHost> Reply<'_, '_, H> {
    pub async fn run(self) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let host = self.host;
        let (mut scope, phase) = self.joined?;
        let (budget, heap) = scope.parts();
        budget.charge_fuel(host, 1).await?;
        let value = match self.result {
            Ok(value) => value,
            Err(error) => {
                heap.check_value(error)?;
                return scope.finish(Ok(Complete(Throw(error))));
            }
        };
        heap.check_value(value)?;
        pin!(phase.advance(host, scope, value)).await
    }
}

/// The caller checks revocation before copying the target and handler.
/// Revocation during trap lookup cannot invalidate these local references.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: ProxySlots,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    // Reject lookup in a rollback batch before charging or running the trap.
    heap.suspend_getter(())?;
    budget.charge_fuel(host, 1).await?;
    let step = pin!(jillclimb_proxy_trap::lookup(
        host,
        budget,
        heap,
        slots,
        ReflectMethod::OwnKeys
    ))
    .await?;
    let step = if let Complete(Return(value)) = step {
        invoke(heap, slots, value)?
    } else {
        step.map_resume(|()| Inquiry::Lookup(slots))
    };
    inquire(host, budget, heap, step)
}

/// The trap and each length conversion suspend before any keys are
/// stored. Never allow a consumed reply to open another list.
fn inquire<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    step: CallStep<Inquiry>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Complete(done) = step {
        return Ok(Complete(done));
    }
    let owner = KeyInquiry::begin(host, budget, heap)?;
    Ok(step.map_resume(|request| Resume(Phase::Inquiry((owner, request)))))
}

/// Release the list on throw, cancellation, or even an unpolled drop.
pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    prepare(host, budget, heap, next, result).run()
}

/// Admit a reply as soon as a caller takes responsibility for its cleanup.
pub fn prepare<'h, 'a, H>(
    host: &'h H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Reply<'h, 'a, H>
where
    H: HeapHost,
{
    let joined = match next.0 {
        Phase::Inquiry((_, request)) => {
            KeyScope::new(next, budget, heap).map(|scope| (scope, Phase::Inquiry(request)))
        }
        Phase::Element(read) => {
            KeyScope::new(next, budget, heap).map(|scope| (scope, Phase::Element(read)))
        }
        Phase::Report(target, list, question) => match list.resume(budget, heap) {
            Ok(list) => KeyScope::start(list.keys(), budget, heap)
                .map(|scope| (scope, Phase::Report(target, list, question))),
            Err(error) => Err(error),
        },
    };
    Reply {
        host,
        result,
        joined,
    }
}

fn invoke<H>(
    heap: &Heap<H>,
    slots: ProxySlots,
    value: Value,
) -> Result<CallStep<Inquiry>, Fault<H::Error>>
where
    H: HeapHost,
{
    let args = Arguments::One(Value::Object(slots.target));
    match jillclimb_proxy_trap::method(heap, value)? {
        Method::Absent => reflect(heap, slots.target, Reflect::OwnKeys, Inquiry::Forward),
        Method::Invalid => Ok(Complete(Error(ErrorKind::Type))),
        Method::Trap(callee) => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(slots.handler),
            args,
            resume: Inquiry::Result(slots.target),
        }),
    }
}
