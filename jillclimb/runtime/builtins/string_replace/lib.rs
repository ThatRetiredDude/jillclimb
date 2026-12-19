//! `String.prototype.replace` and `replaceAll` on primitive inputs.

#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, PendingGetter, Render, Strings};
use jillclimb_intrinsic::StringMethod;
use jillclimb_policy::{Budget, Fault, Host, Stop};
use jillclimb_strings::Search;
use jillclimb_substitution::{Piece, Template};
use jillclimb_value::{ObjectId, StringId, Value};

const TYPE_ERROR: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Replace,
    ReplaceAll,
}

impl Method {
    pub const fn select(method: StringMethod) -> Option<Self> {
        if matches!(method, StringMethod::Replace) {
            Some(Self::Replace)
        } else if matches!(method, StringMethod::ReplaceAll) {
            Some(Self::ReplaceAll)
        } else {
            None
        }
    }

    pub const fn intrinsic(self) -> StringMethod {
        match self {
            Self::Replace => StringMethod::Replace,
            Self::ReplaceAll => StringMethod::ReplaceAll,
        }
    }
}

/// Heap-local operands remain sealed through preparation, calls and conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    callback: PendingGetter<Callback>,
    after: After,
}

#[derive(Clone, Copy, Debug)]
enum After {
    Prepared,
    Called,
    Convert(jillclimb_text_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Callback {
    subject: StringId,
    needle: StringId,
    callee: ObjectId,
    first: usize,
    pos: usize,
    count: usize,
    used: usize,
}

impl Callback {
    fn invoke<E>(self) -> Result<WorkStep<After>, Fault<E>> {
        let offset = u32::try_from(self.pos).map_err(|_| Fault::Overflow)?;
        Ok(WorkStep::Run(CallStep::Call {
            callee: self.callee,
            receiver: Value::Undefined,
            args: Arguments::Three([
                Value::String(self.needle),
                Value::Number(f64::from(offset)),
                Value::String(self.subject),
            ]),
            resume: After::Called,
        }))
    }

    async fn replace<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        value: Value,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Validate conversion before the next callback. Defer storing text
        // until all callbacks have succeeded. A throw discards only frame
        // registers and cannot leave any partial result in the guest heap.
        let Some(text) = Text::new(value)? else {
            return Ok(TYPE_ERROR);
        };
        text.units(heap.strings()?)?;
        let values = if self.count == 1 {
            core::slice::from_ref(&value)
        } else {
            let values = registers.get_mut(..self.count).ok_or(Fault::Capacity)?;
            *values.get_mut(self.used).ok_or(Fault::InvalidState)? = value;
            self.used = self.used.checked_add(1).ok_or(Fault::Overflow)?;
            if self.used < self.count {
                self.pos = pin!(find(
                    host,
                    budget,
                    heap.string(self.subject)?,
                    heap.string(self.needle)?,
                    Some(self.pos),
                ))
                .await?
                .ok_or(Fault::InvalidState)?;
                let step = self.invoke()?;
                let callback = heap.suspend_getter(self)?;
                return Ok(step.map_resume(|after| Resume { callback, after }));
            }
            values
        };
        let replace = Replace {
            input: Text::new(Value::String(self.subject))?.ok_or(Fault::InvalidState)?,
            needle: Text::new(Value::String(self.needle))?.ok_or(Fault::InvalidState)?,
            material: Material::Literals(values),
            first: self.first,
            all: self.count > 1,
        };
        pin!(replace.finish(host, budget, heap)).await
    }
}

enum Material<'a> {
    Template(Text),
    Literals(&'a [Value]),
}

struct Replace<'a> {
    input: Text,
    needle: Text,
    material: Material<'a>,
    first: usize,
    all: bool,
}

impl Replace<'_> {
    async fn finish<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let len = pin!(self.render(host, budget, heap.strings()?, None)).await?;
        if u32::try_from(len).is_err() {
            return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
                ErrorKind::Range,
            ))));
        }
        pin!(heap.reserve(host, budget, 1, len)).await?;
        let mut batch = heap.batch();
        let result = pin!(batch.create_string_async(host, budget, len, self)).await?;
        budget.check(host)?;
        batch.commit();
        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::String(result),
        ))))
    }
}

// Both passes can suspend inside a single replacement. Replay only the
// immutable search and substitution, never a callback or conversion.
impl<H: Host> Render<H> for &Replace<'_> {
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        mut dest: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let input = self.input.units(strings)?;
        let needle = self.needle.units(strings)?;
        let mut written = 0usize;
        let mut append = async |text: &[u16], budget: &mut Budget| {
            let end = written.checked_add(text.len()).ok_or(Fault::Overflow)?;
            if let Some(dest) = dest.as_deref_mut() {
                let tail = dest.get_mut(written..end).ok_or(Fault::Capacity)?;
                jillclimb_heap::copy_funded(host, budget, text, tail).await?;
            }
            written = end;
            Ok::<_, Fault<H::Error>>(())
        };
        let mut last = 0;
        let mut literal = 0usize;
        let mut next = Some(self.first);
        while let Some(pos) = next {
            budget.charge_fuel(host, 1).await?;
            append(input.get(last..pos).ok_or(Fault::InvalidState)?, budget).await?;
            last = pos.checked_add(needle.len()).ok_or(Fault::Overflow)?;
            match &self.material {
                Material::Template(text) => {
                    let template = text.units(strings)?;
                    let mut scan = Template::plain();
                    while let Some(piece) = scan.next_funded(host, budget, template).await? {
                        let text = match piece {
                            Piece::Text(range) => template.get(range),
                            Piece::Prefix => input.get(..pos),
                            Piece::Match => Some(needle),
                            Piece::Suffix => input.get(last..),
                            Piece::Capture(never) => match never {},
                        };
                        append(text.ok_or(Fault::InvalidState)?, budget).await?;
                    }
                }
                Material::Literals(values) => {
                    let value = *values.get(literal).ok_or(Fault::Capacity)?;
                    let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                    append(text.units(strings)?, budget).await?;
                    literal = literal.checked_add(1).ok_or(Fault::Overflow)?;
                }
            }
            next = if self.all {
                pin!(find(host, budget, input, needle, Some(pos))).await?
            } else {
                None
            };
        }
        if let Material::Literals(values) = self.material
            && literal != values.len()
        {
            return Err(Fault::InvalidState);
        }
        append(input.get(last..).ok_or(Fault::InvalidState)?, budget).await?;
        Ok(written)
    }
}

async fn find<H>(
    host: &H,
    budget: &mut Budget,
    input: &[u16],
    needle: &[u16],
    previous: Option<usize>,
) -> Result<Option<usize>, Fault<H::Error>>
where
    H: Host,
{
    let Some(from) = position(input, needle, previous)? else {
        return Ok(None);
    };
    pin!(jillclimb_strings::Text::new(input).find(Search::IndexOf, needle, from, host, budget))
        .await
        .map_err(Stop::fault)
}

fn position<E>(
    input: &[u16],
    needle: &[u16],
    previous: Option<usize>,
) -> Result<Option<i64>, Fault<E>> {
    let from = if let Some(index) = previous {
        if index == input.len() {
            return Ok(None);
        }
        index
            .checked_add(needle.len().max(1))
            .ok_or(Fault::Overflow)?
    } else {
        0
    };
    Ok(Some(i64::try_from(from).map_err(|_| Fault::Overflow)?))
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() || matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(TYPE_ERROR);
    }
    // The caller must complete symbol dispatch and object coercions first.
    if matches!(call.arg(0), Value::Object(_)) {
        return Err(Fault::Unsupported);
    }
    let Some(input) = Text::new(call.receiver)? else {
        return Ok(TYPE_ERROR);
    };
    pin!(replace(
        host,
        budget,
        heap,
        method,
        input,
        call.arg(0),
        call.arg(1)
    ))
    .await
}

/// Apply a replacement after symbol dispatch and observable conversions.
/// A callable replacement receives interned strings on a guest frame.
pub async fn replace<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    input: Text,
    search: Value,
    replacement: Value,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    pin!(budget.charge_fuel(host, 1)).await?;
    let Some(needle) = Text::new(search)? else {
        return Ok(TYPE_ERROR);
    };
    pin!(budget.charge_fuel(host, 1)).await?;
    let template = if let Value::Object(id) = replacement
        && heap.kind(id)?.is_callable()
    {
        None
    } else {
        let Some(text) = Text::new(replacement)? else {
            return Ok(TYPE_ERROR);
        };
        Some(text)
    };
    let strings = heap.strings()?;
    let first = pin!(find(
        host,
        budget,
        input.units(strings)?,
        needle.units(strings)?,
        None,
    ))
    .await?;
    let Some(first) = first else {
        if let Some(inline) = input.inline() {
            pin!(heap.reserve(host, budget, 1, inline.len())).await?;
        }
        let mut batch = heap.batch();
        let string = input.intern(host, budget, &mut batch)?;
        budget.check(host)?;
        batch.commit();
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::String(string),
        ))));
    };
    let all = matches!(method, Method::ReplaceAll);
    let Some(template) = template else {
        let Value::Object(callee) = replacement else {
            return Err(Fault::InvalidState);
        };
        let mut count = 1usize;
        if all {
            let mut pos = first;
            let subject = input.units(strings)?;
            let search = needle.units(strings)?;
            loop {
                let next = pin!(find(host, budget, subject, search, Some(pos))).await?;
                let Some(next) = next else { break };
                pin!(budget.charge_fuel(host, 1)).await?;
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
                pos = next;
            }
        }
        let mut slots = 0usize;
        let mut units = 0usize;
        for text in [&input, &needle] {
            if let Some(inline) = text.inline() {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                units = units.checked_add(inline.len()).ok_or(Fault::Overflow)?;
            }
        }
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let subject = input.intern(host, budget, &mut batch)?;
        let needle = needle.intern(host, budget, &mut batch)?;
        let callback = Callback {
            callee,
            needle,
            subject,
            first,
            pos: first,
            count,
            used: 0,
        };
        let step = if count == 1 {
            callback.invoke()?
        } else {
            WorkStep::Prepare {
                slots: count,
                resume: After::Prepared,
            }
        };
        let callback = batch.publish_getter(host, budget, callback)?;
        return Ok(step.map_resume(|after| Resume { callback, after }));
    };
    let replace = Replace {
        input,
        needle,
        material: Material::Template(template),
        first,
        all,
    };
    pin!(replace.finish(host, budget, heap)).await
}

/// Resume either the replacer or the conversion of its result.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let callback = resume.callback.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(
                thrown,
            ))));
        }
    };
    if callback.count > 1 && registers.len() != callback.count {
        return Err(Fault::Capacity);
    }
    let step = match resume.after {
        After::Prepared => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            return Ok(callback
                .invoke()?
                .map_resume(|after| Resume { after, ..resume }));
        }
        After::Called => pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?,
        After::Convert(pending) => {
            pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?
        }
    };
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(callback.replace(host, budget, heap, registers, value)).await
    } else {
        Ok(WorkStep::Run(step.map_resume(|pending| Resume {
            after: After::Convert(pending),
            ..resume
        })))
    }
}

/// Direct dispatch is limited to calls that complete without a guest frame.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if let WorkStep::Run(CallStep::Complete(step)) =
        pin!(begin(host, budget, heap, method, call)).await?
    {
        Ok(step)
    } else {
        Err(Fault::Unsupported)
    }
}
