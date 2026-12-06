//! Ordered reads and conversions in ECMA-402 `CanonicalizeLocaleList`.
//! Collectors can defer writing and deduplicating full canonical tags until
//! every observable read has succeeded.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use call::{BuiltinStep, CallStep, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost};
use object_receiver::Receiver;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{StringId, Value};

const TYPE: ListStep = ListStep::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: ListStep = ListStep::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));

/// Each goal validates the complete list before returning a selection.
#[derive(Clone, Copy, Debug)]
pub enum Goal {
    Validate,
    First,
    English,
    Available(locale_list::Available),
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
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut step: ListStep,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let cursor = match step {
                ListStep::Length { cursor, .. } => cursor,
                ListStep::Item {
                    tag,
                    language,
                    cursor,
                } => {
                    let matched = match self.goal {
                        Goal::Validate => false,
                        Goal::First => true,
                        Goal::English => locale_list::Available::English.supports(language),
                        Goal::Available(service) => service.supports(language),
                    };
                    if matched && self.selected.is_none() {
                        self.selected = Some(tag);
                    }
                    cursor
                }
                ListStep::End => {
                    let id = if let Some(value) = self.selected {
                        let id = pin!(coerce::to_string(host, budget, heap, value))
                            .await?
                            .ok_or(Fault::InvalidState)?;
                        Some(id)
                    } else {
                        None
                    };
                    return Ok(Step::Ready(id));
                }
                ListStep::Invoke(call) => {
                    return Ok(Step::Invoke(call.map_resume(|pending| Resume {
                        selection: self,
                        pending,
                    })));
                }
            };
            step = pin!(next(host, budget, heap, cursor)).await?;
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
pub struct Cursor(Entries);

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
pub struct ListResume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Length(Receiver, array_length::Resume),
    Has(Cursor),
    Get(Cursor),
    Convert(Cursor, primitive::Resume),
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
    let step = pin!(list(host, budget, heap, locales)).await?;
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
    let step = pin!(reply(host, budget, heap, resume.pending, result)).await?;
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
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(locales)?;
    if matches!(locales, Value::Undefined) {
        return Ok(ListStep::Length {
            length: 0,
            cursor: Cursor(Entries::Empty),
        });
    }
    if let Some(tag) = locale_list::locale(heap, locales)? {
        return Ok(ListStep::Length {
            length: 1,
            cursor: Cursor(Entries::Single(tag)),
        });
    }
    let Some(mut object) = Receiver::new(locales) else {
        return Ok(TYPE);
    };
    let got = pin!(array_length::of(host, budget, heap, &mut object)).await?;
    Ok(length(object, got))
}

fn length(object: Receiver, step: array_length::Step) -> ListStep {
    match step {
        array_length::Step::Length(count) => {
            let length = count.get();
            let cursor = Cursor(Entries::Indexed {
                object,
                index: 0,
                length,
            });
            ListStep::Length { length, cursor }
        }
        array_length::Step::Invoke(call) => {
            ListStep::Invoke(call.map_resume(|pending| ListResume(After::Length(object, pending))))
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
    budget.charge(host, Resource::Fuel, 1)?;
    let (mut object, mut index, length) = match cursor.0 {
        Entries::Empty => return Ok(ListStep::End),
        Entries::Single(id) => {
            return item(
                host,
                budget,
                heap,
                Cursor(Entries::Empty),
                Value::String(id),
            );
        }
        Entries::Indexed {
            object,
            index,
            length,
        } => (object, index, length),
    };
    while index < length {
        budget.charge(host, Resource::Fuel, 1)?;
        let mut digits = [0; 20];
        let key = heap::index_units(index, &mut digits).ok_or(Fault::Overflow)?;
        let present = if let Some(result) = checked.take() {
            result
        } else {
            let step = pin!(object.has(host, budget, heap, key)).await?;
            let CallStep::Complete(BuiltinStep::Return(Value::Boolean(present))) = step else {
                let cursor = Cursor(Entries::Indexed {
                    object,
                    index,
                    length,
                });
                return Ok(ListStep::Invoke(
                    step.map_resume(|()| ListResume(After::Has(cursor))),
                ));
            };
            present
        };
        index = index.checked_add(1).ok_or(Fault::Overflow)?;
        if !present {
            continue;
        }
        // A Has trap may replace, remove or shadow the property.
        let step = pin!(object.get(host, budget, heap, key)).await?;
        let cursor = Cursor(Entries::Indexed {
            object,
            index,
            length,
        });
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(ListStep::Invoke(
                step.map_resume(|()| ListResume(After::Get(cursor))),
            ));
        };
        return pin!(entry(host, budget, heap, cursor, value)).await;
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
    budget.charge(host, Resource::Fuel, 1)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if let Err(thrown) = result {
        return Ok(ListStep::Invoke(CallStep::Complete(BuiltinStep::Throw(
            thrown,
        ))));
    }
    match resume.0 {
        After::Length(object, pending) => {
            let step = pin!(array_length::resume(host, budget, heap, pending, result)).await?;
            Ok(length(object, step))
        }
        After::Has(cursor) => {
            let Value::Boolean(present) = value else {
                return Err(Fault::InvalidState);
            };
            pin!(scan(host, budget, heap, cursor, Some(present))).await
        }
        After::Get(cursor) => pin!(entry(host, budget, heap, cursor, value)).await,
        After::Convert(cursor, pending) => {
            let step = pin!(primitive::resume(host, budget, heap, pending, result)).await?;
            converted(host, budget, heap, cursor, step)
        }
    }
}

async fn entry<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Cursor,
    value: Value,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(id) = locale_list::locale(heap, value)? {
        return item(host, budget, heap, cursor, Value::String(id));
    }
    if !matches!(value, Value::Object(_)) {
        return Ok(TYPE);
    }
    let step = pin!(primitive::begin(host, budget, heap, value, Hint::String)).await?;
    converted(host, budget, heap, cursor, step)
}

fn converted<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    cursor: Cursor,
    step: CallStep<primitive::Resume>,
) -> Result<ListStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if let CallStep::Complete(BuiltinStep::Return(tag)) = step {
        item(host, budget, heap, cursor, tag)
    } else {
        Ok(ListStep::Invoke(step.map_resume(|pending| {
            ListResume(After::Convert(cursor, pending))
        })))
    }
}

fn item<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    cursor: Cursor,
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
    let Some(language) = locale_list::language(host, budget, text.units(heap.strings()?)?)? else {
        return Ok(RANGE);
    };
    Ok(ListStep::Item {
        tag,
        language,
        cursor,
    })
}
