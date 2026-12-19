//! Legacy match history belongs to the executing realm's original constructor.
#![no_std]

use core::pin::pin;

use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_regexp_match::Match;
use jillclimb_regexp_record::Subject;
use jillclimb_value::{ObjectId, StringId, Value};

pub use jillclimb_regexp_record::{Field, History};

/// Native execution only affects the current realm's statics. Keep at most
/// one candidate, then publish it after the host has released its scratch.
#[derive(Clone, Copy, Debug)]
pub enum Tracking {
    Preserve,
    Invalidate,
    Save(Subject),
}

impl Tracking {
    pub fn receiver<H>(heap: &Heap<H>, id: ObjectId, input: Value) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let ObjectKind::RegExp { legacy, .. } = heap.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        if heap.realm_of(id)? != heap.realm() {
            return Ok(Self::Preserve);
        }
        if !legacy {
            return Ok(Self::Invalidate);
        }
        Self::intrinsic(input)
    }

    /// A fresh intrinsic species clone participates even when its source
    /// came from a derived instance.
    pub fn intrinsic<E>(input: Value) -> Result<Self, Fault<E>> {
        let subject = if let Value::String(id) = input {
            Subject::String(id)
        } else {
            let text = Text::new(input)?.ok_or(Fault::InvalidState)?;
            Subject::inline(text.inline().ok_or(Fault::InvalidState)?)?
        };
        Ok(Self::Save(subject))
    }

    pub fn matched<H>(
        self,
        host: &H,
        budget: &mut Budget,
        count: u32,
        matched: &Match<'_>,
    ) -> Result<Option<History>, Fault<H::Error>>
    where
        H: Host,
    {
        match self {
            Self::Preserve => Ok(None),
            Self::Invalidate => Ok(Some(History::invalid())),
            Self::Save(subject) => {
                let size = usize::try_from(count.min(10)).map_err(|_| Fault::Overflow)?;
                budget.charge(
                    host,
                    Resource::Fuel,
                    size.checked_add(1).ok_or(Fault::Overflow)?,
                )?;
                Ok(Some(History::matched(subject, count, |n| {
                    matched.capture(n).map_err(|_| Fault::InvalidState)
                })?))
            }
        }
    }
}

/// Resolve a capture lazily. Invalidation makes it unavailable, even if
/// the input accessor was subsequently set to another string.
pub async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    field: Field,
) -> Result<Option<StringId>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let history = heap.regexp_history()?;
    if field == Field::Input
        && let Some(id) = history.input_override()
    {
        heap.string(id)?;
        budget.check(host)?;
        return Ok(Some(id));
    }
    let Some(&source) = history.subject() else {
        budget.check(host)?;
        return Ok(None);
    };
    let id = match source {
        Subject::String(id) => {
            let units = heap.string(id)?;
            let range = history.span(field, units.len())?;
            if range.start == 0 && range.end == units.len() {
                budget.check(host)?;
                return Ok(Some(id));
            }
            let text = units.get(range.clone()).ok_or(Fault::InvalidState)?;
            if let Some(id) = heap.find(host, budget, text)? {
                budget.check(host)?;
                return Ok(Some(id));
            }
            let size = text.len();
            pin!(heap.reserve(host, budget, 1, size)).await?;
            heap.create_string(host, budget, size, |strings, output, budget| {
                let slice = strings
                    .get(id)
                    .and_then(|s| s.get(range))
                    .ok_or(Fault::InvalidState)?;
                jillclimb_heap::copy(host, budget, slice, output)?;
                Ok(size)
            })?
        }
        Subject::Inline(subject) => {
            let (units, len) = subject.units();
            let text = units
                .get(history.span(field, len)?)
                .ok_or(Fault::InvalidState)?;
            if let Some(id) = heap.find(host, budget, text)? {
                budget.check(host)?;
                return Ok(Some(id));
            }
            pin!(heap.reserve(host, budget, 1, text.len())).await?;
            heap.intern(host, budget, text)?
        }
    };
    Ok(Some(id))
}

/// Read the latest history after guest conversion so a nested match
/// survives. The assigned input never changes any of its captures.
pub async fn set_input<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    primitive: Value,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let input = Text::new(primitive)?.ok_or(Fault::InvalidState)?;
    if let Some(inline) = input.inline() {
        pin!(heap.reserve(host, budget, 1, inline.len())).await?;
    }
    let mut history = heap.regexp_history()?;
    let mut batch = heap.batch();
    let id = input.intern(host, budget, &mut batch)?;
    history.set_input(id);
    batch.commit_regexp(host, budget, Some(&history), None, None)
}
