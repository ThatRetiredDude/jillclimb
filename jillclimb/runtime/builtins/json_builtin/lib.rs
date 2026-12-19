//! ECMAScript JSON built-ins. Finish parsing before constructing an
//! unpublished batch of guest values and ordinary own data properties.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, Request};
use jillclimb_coerce::Text as Source;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Render, Strings};
use jillclimb_intrinsic::{Intrinsic, JsonMethod};
use jillclimb_json::{Kind, Member, ParseError, Text};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_primitive::Hint;
use jillclimb_property::Descriptor;
use jillclimb_value::{PropertyKey, StringId, Value};

pub use jillclimb_json_work::{Context, Edit, JsonHost, JsonRecord, Work, WorkScope};

/// Only the topmost active JSON call can resume using these records.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    callback: jillclimb_json_work::Callback,
    next: Next,
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Input(JsonMethod, Value, jillclimb_primitive::Resume),
    Revive(jillclimb_json_revive::Resume),
    Stringify(jillclimb_json_stringify::Resume),
}

impl Next {
    fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: JsonHost,
    {
        match self {
            Self::Stringify(state) => state.abandon(budget, heap),
            Self::Revive(state) => state.abandon(budget, heap),
            Self::Input(..) => Ok(()),
        }
    }
}

/// Until the first poll this owns both the JSON records and any pending
/// descriptor list. The resumed enumeration then guards its own list.
struct Pending<'a, H: JsonHost> {
    guard: Option<jillclimb_json_work::Guard<'a, H>>,
    resume: Resume,
}

impl<H: JsonHost> Drop for Pending<'_, H> {
    fn drop(&mut self) {
        if let Some(guard) = &mut self.guard {
            let (budget, heap, _) = guard.split();
            if self.resume.next.abandon(budget, heap).is_err() {
                budget.invalidate();
            }
        }
    }
}

/// Reserve the upper bound before beginning the batch. Interned strings and
/// duplicate property names may share already existing slots.
#[derive(Default)]
struct Layout {
    slots: usize,
    units: usize,
    longest_token: usize,
}

impl Layout {
    fn add<E>(&mut self, slots: usize, units: usize) -> Result<(), Fault<E>> {
        self.slots = self.slots.checked_add(slots).ok_or(Fault::Overflow)?;
        self.units = self.units.checked_add(units).ok_or(Fault::Overflow)?;
        Ok(())
    }

    async fn measure<H>(
        host: &H,
        budget: &mut Budget,
        records: &[JsonRecord],
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut layout = Self::default();
        for slot in records {
            let record = slot.parsed().ok_or(Fault::InvalidState)?;
            budget.charge_fuel(host, 1).await?;
            if !matches!(record.kind(), Kind::Array(_) | Kind::Object) {
                layout.longest_token = layout.longest_token.max(record.span().len());
            }
            match record.kind() {
                Kind::Array(_) | Kind::Object => layout.add(1, 0)?,
                Kind::String(text) => layout.add(1, text.units())?,
                Kind::Boolean(_) | Kind::Null | Kind::Number => {}
            }
            // One property and its key. A decimal u32 has at most ten digits.
            match record.member() {
                Member::Root => {}
                Member::Property { key, .. } => layout.add(2, key.units())?,
                Member::Element { .. } => layout.add(2, 10)?,
            }
        }
        Ok(layout)
    }
}

struct Utf8<'a>(&'a [u8]);

impl<'a> Utf8<'a> {
    const BLOCK: usize = 256;

    // A scalar crossing the boundary belongs to the next block. Never
    // accept an incomplete scalar at the actual end of the input.
    fn take(&mut self) -> Option<&'a str> {
        let block = self.0.get(..self.0.len().min(Self::BLOCK))?;
        let part = match str::from_utf8(block) {
            Ok(part) => part,
            Err(e) if e.error_len().is_none() && block.len() < self.0.len() => {
                str::from_utf8(block.get(..e.valid_up_to())?).ok()?
            }
            Err(_) => return None,
        };
        if part.is_empty() {
            return None;
        }
        self.0 = self.0.get(part.len()..)?;
        Some(part)
    }
}

impl<H: Host> Render<H> for Utf8<'_> {
    async fn render(
        mut self,
        host: &H,
        budget: &mut Budget,
        _: Strings<'_>,
        mut output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let mut written = 0usize;
        while !self.0.is_empty() {
            let text = self.take().ok_or(Fault::InvalidState)?;
            for unit in text.encode_utf16() {
                budget.charge_fuel(host, 1).await?;
                if let Some(dest) = output.as_deref_mut() {
                    *dest.get_mut(written).ok_or(Fault::Capacity)? = unit;
                }
                written = written.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        Ok(written)
    }
}

struct Fuel<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<H: Host> jillclimb_json::Work for Fuel<'_, H> {
    type Error = Fault<H::Error>;
    async fn unit(&mut self) -> Result<(), Self::Error> {
        self.budget.charge_fuel(self.host, 1).await
    }
}

// Keep the destination private until the entire escape sequence and
// the subsequent string-table lookup have finished.
struct Decoded<'a> {
    source: &'a Source,
    text: Text,
}

impl<H: Host> Render<H> for Decoded<'_> {
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        if let Some(units) = output {
            let source = self.source.units(strings)?;
            if let Err(error) =
                pin!(self.text.decode_with(source, units, Fuel { host, budget })).await
            {
                parse_error(error)?;
                // Syntax was already checked using the same immutable string.
                return Err(Fault::InvalidState);
            }
        }
        Ok(self.text.units())
    }
}

/// Strict UTF-8 input to `Realm::parse_json`. Check the encoding before
/// reserving the string; a malformed tail must not publish its prefix.
pub async fn input<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    bytes: &[u8],
) -> Result<Option<StringId>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut rest = Utf8(bytes);
    let mut units = 0usize;
    while !rest.0.is_empty() {
        let bound = rest.0.len().min(Utf8::BLOCK);
        budget
            .admit_fuel(host, bound)
            .await
            .map_err(jillclimb_policy::Stop::fault)?;
        let Some(part) = rest.take() else {
            budget.charge(host, Resource::Fuel, bound)?;
            return Ok(None);
        };
        budget.charge(host, Resource::Fuel, part.len())?;
        for scalar in part.chars() {
            units = units
                .checked_add(scalar.len_utf16())
                .ok_or(Fault::Overflow)?;
        }
    }
    pin!(heap.reserve(host, budget, 1, units)).await?;
    Ok(Some(
        pin!(heap.create_string_async(host, budget, units, Utf8(bytes))).await?,
    ))
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: JsonMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: JsonHost,
{
    let mut scope = WorkScope::direct(budget);
    let (budget, work) = scope.split();
    let step = pin!(begin(host, budget, heap, work, method, call)).await?;
    if let CallStep::Complete(outcome) = step {
        Ok(outcome)
    } else {
        // The direct embedder path has no guest frame to service a callback.
        Err(Fault::Unsupported)
    }
}

/// Enter a JSON method from a guest frame.
pub async fn begin<'a, H, C>(
    context: C,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    method: JsonMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost + 'a,
    C: Into<Context<'a, H>>,
{
    let context = context.into();
    let host = context.host();
    let mut guard = work.begin(budget, heap, &context)?;
    let (budget, heap, work) = guard.split();
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let value = call.arg(0);
    let step = match method {
        JsonMethod::IsRawJson => {
            let raw = if let Value::Object(object) = value {
                matches!(heap.kind(object)?, ObjectKind::RawJson)
            } else {
                false
            };
            CallStep::Complete(BuiltinStep::Return(Value::Boolean(raw)))
        }
        JsonMethod::Stringify => pin!(jillclimb_json_stringify::stringify(
            &context,
            &mut guard,
            Request::Begin(call)
        ))
        .await?
        .map_resume(Next::Stringify),
        JsonMethod::Parse | JsonMethod::RawJson => {
            if !work.callbacks() && matches!(value, Value::Object(_)) {
                return Err(Fault::Unsupported);
            }
            let input = pin!(jillclimb_primitive::begin(
                host,
                budget,
                heap,
                value,
                Hint::String
            ))
            .await?;
            pin!(converted(&context, &mut guard, method, call.arg(1), input)).await?
        }
    };
    finish(host, guard, step)
}

pub fn resume<'a, 'b, H, C>(
    context: C,
    budget: &'b mut Budget,
    heap: &'b mut Heap<H>,
    work: &'b mut Work<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: JsonHost + 'a,
    C: Into<Context<'a, H>>,
{
    let context = context.into();
    let pending = work
        .resume(budget, heap, resume.callback, &context)
        .map(|guard| Pending {
            guard: Some(guard),
            resume,
        });
    async move {
        let mut pending = pending?;
        let host = context.host();
        let mut guard = pending.guard.take().ok_or(Fault::InvalidState)?;
        let (budget, heap, _) = guard.split();
        let step = match pending.resume.next {
            Next::Input(method, reviver, next) => {
                let input = pin!(jillclimb_primitive::resume(
                    host, budget, heap, next, result
                ))
                .await?;
                pin!(converted(&context, &mut guard, method, reviver, input)).await?
            }
            Next::Stringify(next) => pin!(jillclimb_json_stringify::stringify(
                &context,
                &mut guard,
                Request::Resume(next, result)
            ))
            .await?
            .map_resume(Next::Stringify),
            Next::Revive(next) => pin!(jillclimb_json_revive::resume(
                host, &mut guard, next, result
            ))
            .await?
            .map_resume(Next::Revive),
        };
        finish(host, guard, step)
    }
}

fn finish<H>(
    host: &H,
    mut guard: jillclimb_json_work::Guard<'_, H>,
    step: CallStep<Next>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let next = match step {
        CallStep::Complete(outcome) => {
            guard.complete(host)?;
            return Ok(CallStep::Complete(outcome));
        }
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
    };
    let (budget, heap, _) = guard.split();
    if let Err(reason) = budget.check(host) {
        next.abandon(budget, heap)?;
        return Err(reason);
    }
    let callback = match guard.suspend() {
        Ok(callback) => callback,
        Err((mut guard, reason)) => {
            let (budget, heap, _) = guard.split();
            next.abandon(budget, heap)?;
            return Err(reason);
        }
    };
    Ok(step.map_resume(|next| Resume { callback, next }))
}

async fn converted<H>(
    context: &Context<'_, H>,
    guard: &mut jillclimb_json_work::Guard<'_, H>,
    method: JsonMethod,
    reviver: Value,
    step: CallStep<jillclimb_primitive::Resume>,
) -> Result<CallStep<Next>, Fault<H::Error>>
where
    H: JsonHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|input| Next::Input(method, reviver, input)));
    };
    let host = context.host();
    let (budget, mut borrowed, work) = guard.split_parse();
    budget.charge_fuel(host, 1).await?;
    let mut batch = None;
    let (mut heap, value) = if let Some(integer) = context.integer(budget, value)? {
        // A decimal integer parses as a single number. Reserve its text
        // and the possible raw object or first reviver context together.
        let capacity =
            jillclimb_bigint_format::capacity(integer, jillclimb_bigint_format::Radix::DECIMAL)?;
        let mut layout = Layout::default();
        if method == JsonMethod::RawJson {
            (layout.slots, layout.units) = jillclimb_heap::RawWrapper::<H>::CAPACITY;
        } else if let Value::Object(id) = reviver
            && borrowed.kind(id)?.is_callable()
        {
            let (slots, units) =
                jillclimb_json_revive::capacity(capacity).ok_or(Fault::Overflow)?;
            layout.add(slots, units)?;
        }
        layout.add(1, capacity)?;
        pin!(borrowed.reserve(host, budget, layout.slots, layout.units)).await?;
        let heap = batch.insert(borrowed.batch());
        let text = pin!(jillclimb_bigint_format::format_in(
            host,
            budget,
            heap,
            integer,
            jillclimb_bigint_format::Radix::DECIMAL
        ))
        .await?;
        (heap.reborrow(), Value::String(text))
    } else {
        (borrowed.reborrow(), value)
    };
    let Some(source) = Source::new(value)? else {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    };
    let step = if method == JsonMethod::Parse {
        pin!(parse(host, budget, &mut heap, work, &source, reviver)).await?
    } else {
        CallStep::Complete(pin!(raw(host, budget, &mut heap, &source)).await?)
    };
    budget.check(host)?;
    // Numeric completion can discard the temporary spelling. A reviver
    // or a raw object retains the exact digits.
    if let Some(batch) = batch
        && matches!(
            step,
            CallStep::Call { .. }
                | CallStep::Forward { .. }
                | CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
        )
    {
        batch.commit();
    }
    Ok(step)
}

async fn parse<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut jillclimb_json_work::ParseHeap<&mut Heap<H>>,
    work: &mut Work<H>,
    source: &Source,
    reviver: Value,
) -> Result<CallStep<Next>, Fault<H::Error>>
where
    H: JsonHost,
{
    let callbacks = work.callbacks();
    let measured = pin!(jillclimb_json_work::Measured::admit(
        host,
        source.units(heap.strings()?)?,
        Fuel { host, budget }
    ))
    .await;
    let input = match measured {
        Ok(Some(input)) => input,
        Ok(None) => return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range))),
        Err(ParseError::Syntax(at)) if callbacks => {
            return pin!(syntax_error(host, budget, heap, source, at)).await;
        }
        Err(error) => return Ok(CallStep::Complete(parse_error(error)?)),
    };
    let prepared = pin!(work.prepare(host, budget, input)).await?;
    let parsed = pin!(prepared.parse(Fuel { host, budget })).await;
    let document = match parsed {
        Ok(document) => document,
        Err(ParseError::Syntax(at)) if callbacks => {
            return pin!(syntax_error(host, budget, heap, source, at)).await;
        }
        Err(error) => return Ok(CallStep::Complete(parse_error(error)?)),
    };
    let mut layout = pin!(Layout::measure(host, budget, document.records())).await?;
    let callback = if let Value::Object(object) = reviver
        && heap.kind(object)?.is_callable()
    {
        if !callbacks {
            return Err(Fault::Unsupported);
        }
        let (slots, units) =
            jillclimb_json_revive::capacity(layout.longest_token).ok_or(Fault::Overflow)?;
        layout.add(slots, units)?;
        if let Some(units) = source.inline() {
            layout.add(1, units.len())?;
        }
        Some(object)
    } else {
        None
    };
    pin!(heap.reserve(host, budget, layout.slots, layout.units)).await?;
    let mut batch = heap.batch();
    let (value, original) = pin!(materialize(host, budget, &mut batch, source, document)).await?;
    let step = if let Some(reviver) = callback {
        let text = source.intern(host, budget, &mut batch)?;
        pin!(jillclimb_json_revive::begin(
            host, budget, &mut batch, work, original, text, reviver
        ))
        .await?
        .map_resume(Next::Revive)
    } else {
        work.truncate(budget, original.start())?;
        CallStep::Complete(BuiltinStep::Return(value))
    };
    budget.check(host)?;
    batch.commit();
    Ok(step)
}

async fn materialize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: &Source,
    mut document: jillclimb_json_work::Materialize<'_>,
) -> Result<(Value, jillclimb_json_work::Document), Fault<H::Error>>
where
    H: HeapHost,
{
    while let Some(pending) = document.pending()? {
        budget.charge_fuel(host, 1).await?;
        let record = pending.record()?;
        let value = match record.kind() {
            Kind::Null => Value::Null,
            Kind::Boolean(boolean) => Value::Boolean(boolean),
            Kind::Number => {
                let input = source
                    .units(heap.strings()?)?
                    .get(record.span())
                    .ok_or(Fault::InvalidState)?;
                let mut number = jillclimb_number_parse::DecimalToken::start();
                for &unit in input {
                    budget.charge_fuel(host, 1).await?;
                    number.push(unit).ok_or(Fault::InvalidState)?;
                }
                Value::Number(number.finish().ok_or(Fault::InvalidState)?)
            }
            Kind::String(text) => Value::String(
                pin!(heap.create_string_async(
                    host,
                    budget,
                    text.units(),
                    Decoded { source, text }
                ))
                .await?,
            ),
            Kind::Array(length) => {
                let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
                let kind = ObjectKind::Array {
                    length,
                    writable: true,
                };
                Value::Object(heap.create_object(host, budget, kind, Some(prototype))?)
            }
            Kind::Object => {
                let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
                Value::Object(heap.create_object(
                    host,
                    budget,
                    ObjectKind::Ordinary,
                    Some(prototype),
                )?)
            }
        };
        let key = match record.member() {
            Member::Root => {
                pending.root(value)?;
                continue;
            }
            Member::Property { key, .. } => {
                pin!(heap.create_string_async(
                    host,
                    budget,
                    key.units(),
                    Decoded { source, text: key }
                ))
                .await?
            }
            Member::Element { index, .. } => heap.intern_index(host, budget, index)?,
        };
        let object = pending.attach(key, value)?;
        // Even "__proto__" denotes an own data property. Redefinition keeps
        // the first insertion position and replaces the value of a duplicate.
        if !heap.define(
            host,
            budget,
            object,
            PropertyKey::String(key),
            Descriptor::data(value).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    document.finish()
}

async fn raw<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: &Source,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let spelling = if let Some(units) = source.inline() {
        match pin!(jillclimb_json::raw_with(units, Fuel { host, budget })).await {
            Ok(raw) => jillclimb_heap::RawWrapper::inline(heap, raw),
            Err(error) => return parse_error(error),
        }
    } else {
        // A stored spelling already has a handle and needs no allocation.
        let id = source.intern(host, budget, heap)?;
        match pin!(heap.parse_raw_json(id, Fuel { host, budget })).await {
            Ok(raw) => raw,
            Err(error) => return parse_error(error),
        }
    };
    let object = pin!(spelling.publish(host, budget)).await?;
    Ok(BuiltinStep::Return(Value::Object(object)))
}

/// The reader reports consumed UTF-16 units. Guest diagnostics count
/// encoded bytes, including three bytes for an isolated surrogate.
async fn syntax_error<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: &Source,
    at: usize,
) -> Result<CallStep<Next>, Fault<H::Error>>
where
    H: HeapHost,
{
    let units = source
        .units(heap.strings()?)?
        .get(..at)
        .ok_or(Fault::InvalidState)?;
    let mut bytes = 0_usize;
    for scalar in char::decode_utf16(units.iter().copied()) {
        budget
            .charge_fuel(host, scalar.as_ref().map_or(1, |c| c.len_utf16()))
            .await?;
        bytes = bytes
            .checked_add(scalar.map_or(3, char::len_utf8))
            .ok_or(Fault::Overflow)?;
    }
    // At most 20 decimal digits are needed for a 64-bit byte count.
    let mut buffer = [0; 41];
    let message = offset_message(&mut buffer, bytes).ok_or(Fault::Capacity)?;
    let id = pin!(jillclimb_error_object::Diagnostic::Syntax(message).create(host, budget, heap))
        .await?;
    Ok(CallStep::Complete(BuiltinStep::Throw(Value::Object(id))))
}

fn offset_message(buffer: &mut [u8], mut bytes: usize) -> Option<&str> {
    let prefix = b"invalid JSON at byte ";
    let mut end = buffer.len();
    loop {
        end = end.checked_sub(1)?;
        *buffer.get_mut(end)? = b'0'.checked_add(u8::try_from(bytes.checked_rem(10)?).ok()?)?;
        bytes = bytes.checked_div(10)?;
        if bytes == 0 {
            break;
        }
    }
    let start = end.checked_sub(prefix.len())?;
    buffer.get_mut(start..end)?.copy_from_slice(prefix);
    core::str::from_utf8(buffer.get(start..)?).ok()
}

fn parse_error<E>(error: ParseError<Fault<E>>) -> Result<BuiltinStep, Fault<E>> {
    match error {
        ParseError::Syntax(_) => Ok(BuiltinStep::Error(ErrorKind::Syntax)),
        ParseError::Overflow => Err(Fault::Overflow),
        ParseError::Capacity => Err(Fault::Capacity),
        ParseError::Interrupted(fault) => Err(fault),
    }
}
