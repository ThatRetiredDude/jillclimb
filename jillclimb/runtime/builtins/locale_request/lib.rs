//! Ordered reads and conversions in ECMA-402 `CanonicalizeLocaleList`.
//! Collectors can defer writing and deduplicating full canonical tags until
//! every observable read has succeeded.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_object_receiver::{Presence, Receiver};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{StringId, Value};

const TYPE: ListStep = ListStep::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: ListStep = ListStep::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));

/// Each goal validates the complete list before returning a selection.
#[derive(Clone, Copy, Debug)]
pub enum Goal {
    Validate,
    First,
    Available(jillclimb_locale_list::Available),
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// Original spelling of the selected request, including extensions.
    Ready(Option<StringId>),
    Invoke(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    selection: Selection,
    pending: ListResume,
}

#[derive(Clone, Copy, Debug)]
struct Selection {
    goal: Goal,
    selected: Option<Value>,
}

impl Selection {
    // Match each initial, subsequent and resumed result here to keep extra
    // copies of large continuations off the calling function's stack.
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut step: Result<ListStep, Fault<H::Error>>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let cursor = match step {
                Err(fault) => return Err(fault),
                Ok(ListStep::Length { cursor, .. }) => cursor,
                Ok(ListStep::Item {
                    tag,
                    language,
                    cursor,
                }) => {
                    let matched = match self.goal {
                        Goal::Validate => false,
                        Goal::First => true,
                        Goal::Available(service) => service.supports(language),
                    };
                    if matched && self.selected.is_none() {
                        self.selected = Some(tag);
                    }
                    cursor
                }
                Ok(ListStep::End) => {
                    let id = if let Some(value) = self.selected {
                        let id = pin!(jillclimb_coerce::to_string(host, budget, heap, value))
                            .await?
                            .ok_or(Fault::InvalidState)?;
                        Some(id)
                    } else {
                        None
                    };
                    return Ok(Step::Ready(id));
                }
                Ok(ListStep::Invoke(call)) => {
                    return Ok(Step::Invoke(call.map_resume(|pending| Resume {
                        selection: self,
                        pending,
                    })));
                }
            };
            step = pin!(next(host, budget, heap, cursor)).await;
        }
    }
}

/// Length is an upper bound on the number of items. Array holes are
/// skipped, while inherited properties are read with their original receiver.
#[derive(Clone, Copy, Debug)]
pub enum ListStep {
    Length {
        length: usize,
        cursor: Cursor,
    },
    /// `Text::new(tag)` recovers the validated original spelling even when
    /// an object converted to a primitive such as NaN. The canonical primary
    /// language is ASCII with trailing zero bytes.
    Item {
        tag: Value,
        language: [u8; 8],
        cursor: Cursor,
    },
    End,
    Invoke(CallStep<ListResume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Cursor(PendingGetter<Entries>);

#[derive(Clone, Copy, Debug)]
enum Entries {
    Empty,
    Single(StringId),
    Indexed {
        object: Receiver,
        index: usize,
        length: usize,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct ListResume(PendingGetter<After>);

impl ListResume {
    /// Save the entire phase so a matching slot on a peer heap cannot
    /// substitute its receiver or previously selected spelling.
    fn invoke<H, R>(
        heap: &mut Heap<H>,
        call: CallStep<R>,
        next: impl FnOnce(R) -> After,
    ) -> Result<ListStep, Fault<H::Error>>
    where
        H: HeapHost,
        R: Copy,
    {
        call.try_map_resume(|pending| heap.suspend_getter(next(pending)).map(Self))
            .map(ListStep::Invoke)
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Length(Receiver, jillclimb_array_length::Resume),
    Has(Entries),
    Get(Entries),
    Convert(Entries, jillclimb_primitive::Resume),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    goal: Goal,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(list(host, budget, heap, locales)).await;
    let selection = Selection {
        goal,
        selected: None,
    };
    pin!(selection.advance(host, budget, heap, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(reply(host, budget, heap, resume.pending, result)).await;
    pin!(resume.selection.advance(host, budget, heap, step)).await
}

/// Start a single pass. Length is reported exactly once after any observable
/// length reads or conversions, before the first entry is read.
pub async fn list<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    heap.check_value(locales)?;
    if matches!(locales, Value::Undefined) {
        return Ok(ListStep::Length {
            length: 0,
            cursor: Cursor(heap.suspend_getter(Entries::Empty)?),
        });
    }
    if let Some(tag) = jillclimb_locale_list::locale(heap, locales)? {
        return Ok(ListStep::Length {
            length: 1,
            cursor: Cursor(heap.suspend_getter(Entries::Single(tag))?),
        });
    }
    let Some(mut object) = Receiver::new(locales) else {
        return Ok(TYPE);
    };
    let got = pin!(jillclimb_array_length::of(host, budget, heap, &mut object)).await;
    length(heap, object, got)
}

fn length<H>(
    heap: &mut Heap<H>,
    object: Receiver,
    step: Result<jillclimb_array_length::Step, Fault<H::Error>>,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    match step {
        Err(fault) => Err(fault),
        Ok(jillclimb_array_length::Step::Length(count)) => {
            let length = count.get();
            let entries = Entries::Indexed {
                object,
                index: 0,
                length,
            };
            let cursor = Cursor(heap.suspend_getter(entries)?);
            Ok(ListStep::Length { length, cursor })
        }
        Ok(jillclimb_array_length::Step::Invoke(call)) => {
            ListResume::invoke(heap, call, |pending| After::Length(object, pending))
        }
    }
}

/// Read the next present entry. Earlier conversions may have inserted,
/// removed or changed it since the list length was captured.
pub fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Cursor,
) -> impl Future<Output = Result<ListStep, Fault<H::Error>>>
where
    H: HeapHost,
{
    scan(host, budget, heap, cursor, None)
}

async fn scan<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Cursor,
    mut checked: Option<bool>,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut cursor = cursor.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    // Both traps retain this receiver. Has resumes at the current
    // index, while Get and conversion resume at the following index.
    let (object, index, length) = match &mut cursor {
        Entries::Empty => return Ok(ListStep::End),
        Entries::Single(id) => {
            return pin!(item(host, budget, heap, Entries::Empty, Value::String(*id))).await;
        }
        Entries::Indexed {
            object,
            index,
            length,
        } => (object, index, *length),
    };
    while *index < length {
        budget.charge_fuel(host, 1).await?;
        let mut digits = [0; 20];
        let key = jillclimb_heap::index_units(*index, &mut digits).ok_or(Fault::Overflow)?;
        let present = if let Some(result) = checked.take() {
            result
        } else {
            let result = pin!(object.has(host, budget, heap, key)).await;
            match result {
                Err(fault) => return Err(fault),
                Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(present)))) => present,
                Ok(call) => {
                    return ListResume::invoke(heap, call, |Presence| After::Has(cursor));
                }
            }
        };
        *index = index.checked_add(1).ok_or(Fault::Overflow)?;
        if !present {
            continue;
        }
        // A Has trap may replace, remove or shadow the property.
        let step = pin!(object.get(host, budget, heap, key)).await;
        return match step {
            Err(fault) => Err(fault),
            Ok(CallStep::Complete(BuiltinStep::Return(value))) => {
                pin!(entry(host, budget, heap, cursor, value)).await
            }
            Ok(call) => ListResume::invoke(heap, call, |()| After::Get(cursor)),
        };
    }
    Ok(ListStep::End)
}

/// Feed a guest completion back to the operation that requested it.
pub async fn reply<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: ListResume,
    result: Result<Value, Value>,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = resume.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if let Err(thrown) = result {
        return Ok(ListStep::Invoke(CallStep::Complete(BuiltinStep::Throw(
            thrown,
        ))));
    }
    match next {
        After::Length(object, pending) => {
            let step = pin!(jillclimb_array_length::resume(
                host, budget, heap, pending, result
            ))
            .await;
            length(heap, object, step)
        }
        After::Has(cursor) => {
            let Value::Boolean(present) = value else {
                return Err(Fault::InvalidState);
            };
            let cursor = Cursor(heap.suspend_getter(cursor)?);
            pin!(scan(host, budget, heap, cursor, Some(present))).await
        }
        After::Get(cursor) => pin!(entry(host, budget, heap, cursor, value)).await,
        After::Convert(cursor, pending) => {
            let step = pin!(jillclimb_primitive::resume(
                host, budget, heap, pending, result
            ))
            .await;
            pin!(converted(host, budget, heap, cursor, step)).await
        }
    }
}

async fn entry<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Entries,
    value: Value,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(id) = jillclimb_locale_list::locale(heap, value)? {
        return pin!(item(host, budget, heap, cursor, Value::String(id))).await;
    }
    if !matches!(value, Value::Object(_)) {
        return Ok(TYPE);
    }
    let step = pin!(jillclimb_primitive::begin(
        host,
        budget,
        heap,
        value,
        Hint::String
    ))
    .await;
    pin!(converted(host, budget, heap, cursor, step)).await
}

async fn converted<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Entries,
    step: Result<CallStep<jillclimb_primitive::Resume>, Fault<H::Error>>,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    match step {
        Err(fault) => Err(fault),
        Ok(CallStep::Complete(BuiltinStep::Return(tag))) => {
            pin!(item(host, budget, heap, cursor, tag)).await
        }
        Ok(call) => ListResume::invoke(heap, call, |pending| After::Convert(cursor, pending)),
    }
}

async fn item<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Entries,
    tag: Value,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    // A BigInt produced by ToPrimitive would spell a decimal integer.
    // No such spelling begins with the required language letters.
    if matches!(tag, Value::BigInt(_)) {
        return Ok(RANGE);
    }
    let Some(text) = Text::new(tag)? else {
        return Ok(TYPE);
    };
    let Some(language) = pin!(jillclimb_locale_list::language(
        host,
        budget,
        text.units(heap.strings()?)?
    ))
    .await?
    else {
        return Ok(RANGE);
    };
    Ok(ListStep::Item {
        tag,
        language,
        cursor: Cursor(heap.suspend_getter(cursor)?),
    })
}
