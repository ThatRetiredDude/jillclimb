//! `String.prototype.replace` and `replaceAll` on primitive inputs.

#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_intrinsic::StringMethod;
use jillclimb_policy::{Budget, Fault, Host, Resource, Stop};
use jillclimb_strings::Search;
use jillclimb_substitution::{Piece, Template};
use jillclimb_value::{ObjectId, StringId, Value};

const TYPE_ERROR: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

/// Carries only immutable string handles and pending conversion state.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    callback: Callback,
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
    fn invoke<E>(self) -> Result<WorkStep<Resume>, Fault<E>> {
        let offset = u32::try_from(self.pos).map_err(|_| Fault::Overflow)?;
        Ok(WorkStep::Run(CallStep::Call {
            callee: self.callee,
            receiver: Value::Undefined,
            args: Arguments::Three([
                Value::String(self.needle),
                Value::Number(f64::from(offset)),
                Value::String(self.subject),
            ]),
            resume: Resume {
                callback: self,
                after: After::Called,
            },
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
                return self.invoke();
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
        let strings = heap.strings()?;
        let input = self.input.units(strings)?;
        let needle = self.needle.units(strings)?;
        let mut plan = Render::default();
        let mut next = Some(self.first);
        let mut comparisons = 0usize;
        while let Some(pos) = next {
            budget.charge_fuel(host, 1).await?;
            self.render(host, budget, strings, &mut plan, None, Some(pos))?;
            next = if self.all {
                let before = budget.used(Resource::Fuel);
                let found = pin!(find(host, budget, input, needle, Some(pos))).await?;
                let work = budget
                    .used(Resource::Fuel)
                    .checked_sub(before)
                    .ok_or(Fault::InvalidState)?;
                comparisons = comparisons.checked_add(work).ok_or(Fault::Overflow)?;
                found
            } else {
                None
            };
        }
        self.render(host, budget, strings, &mut plan, None, None)?;
        if u32::try_from(plan.written).is_err() {
            return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
                ErrorKind::Range,
            ))));
        }
        pin!(heap.reserve(host, budget, 1, plan.written)).await?;
        // A string writer cannot suspend. Pay for its measured repeat searches
        // before entering it and check the count even if a storage view changes.
        budget.charge_fuel(host, comparisons).await?;
        let mut batch = heap.batch();
        let result = batch.create_string(host, budget, plan.written, |strings, dest, budget| {
            let input = self.input.units(strings)?;
            let needle = self.needle.units(strings)?;
            let mut cursor = Render::default();
            let mut next = Some(self.first);
            while let Some(pos) = next {
                budget.charge(host, Resource::Fuel, 1)?;
                self.render(host, budget, strings, &mut cursor, Some(dest), Some(pos))?;
                next = if self.all
                    && let Some(from) = position(input, needle, Some(pos))?
                {
                    jillclimb_strings::Text::new(input).search(
                        Search::IndexOf,
                        needle,
                        from,
                        || {
                            comparisons = comparisons.checked_sub(1).ok_or(Fault::InvalidState)?;
                            budget.check(host)
                        },
                    )?
                } else {
                    None
                };
            }
            self.render(host, budget, strings, &mut cursor, Some(dest), None)?;
            if comparisons != 0 || cursor.written != plan.written {
                return Err(Fault::InvalidState);
            }
            Ok(cursor.written)
        })?;
        budget.check(host)?;
        batch.commit();
        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::String(result),
        ))))
    }

    // A match emits the preceding gap and replacement. The terminal
    // call emits the suffix and verifies the number of callback results.
    fn render<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        cursor: &mut Render,
        mut dest: Option<&mut [u16]>,
        pos: Option<usize>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let input = self.input.units(strings)?;
        let needle = self.needle.units(strings)?;
        let mut append = |text: &[u16], budget: &mut Budget| {
            let end = cursor
                .written
                .checked_add(text.len())
                .ok_or(Fault::Overflow)?;
            if let Some(dest) = dest.as_deref_mut() {
                let tail = dest.get_mut(cursor.written..end).ok_or(Fault::Capacity)?;
                jillclimb_heap::copy(host, budget, text, tail)?;
            }
            cursor.written = end;
            Ok::<_, Fault<H::Error>>(())
        };
        let Some(pos) = pos else {
            if let Material::Literals(values) = self.material
                && cursor.literal != values.len()
            {
                return Err(Fault::InvalidState);
            }
            return append(input.get(cursor.last..).ok_or(Fault::InvalidState)?, budget);
        };
        append(
            input.get(cursor.last..pos).ok_or(Fault::InvalidState)?,
            budget,
        )?;
        cursor.last = pos.checked_add(needle.len()).ok_or(Fault::Overflow)?;
        match &self.material {
            Material::Template(text) => {
                let template = text.units(strings)?;
                let mut scan = Template::new(0, false);
                while let Some(piece) =
                    scan.next(template, || budget.charge(host, Resource::Fuel, 1))?
                {
                    let text = match piece {
                        Piece::Text(range) => template.get(range),
                        Piece::Prefix => input.get(..pos),
                        Piece::Match => Some(needle),
                        Piece::Suffix => input.get(cursor.last..),
                        Piece::Capture(_) | Piece::Named(_) => return Err(Fault::InvalidState),
                    };
                    append(text.ok_or(Fault::InvalidState)?, budget)?;
                }
            }
            Material::Literals(values) => {
                let value = *values.get(cursor.literal).ok_or(Fault::Capacity)?;
                let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                append(text.units(strings)?, budget)?;
                cursor.literal = cursor.literal.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Render {
    last: usize,
    literal: usize,
    written: usize,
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
    method: StringMethod,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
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
    method: StringMethod,
    input: Text,
    search: Value,
    replacement: Value,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if !matches!(method, StringMethod::Replace | StringMethod::ReplaceAll) {
        return Err(Fault::InvalidState);
    }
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
    let all = method == StringMethod::ReplaceAll;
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
                resume: Resume {
                    callback,
                    after: After::Prepared,
                },
            }
        };
        budget.check(host)?;
        batch.commit();
        return Ok(step);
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
    _call: Call<'_>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let callback = resume.callback;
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
            return callback.invoke();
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
            callback,
            after: After::Convert(pending),
        })))
    }
}

/// Direct dispatch is limited to calls that complete without a guest frame.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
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
