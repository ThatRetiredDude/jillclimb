//! Assemble completed `RegExp` replacements from an immutable frame window.
//! No guest access or conversion callback takes place during either pass.
#![no_std]

use core::pin::pin;

use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, Render, Strings};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_substitution::{GroupNumber, Piece, Reference, Template};
use jillclimb_value::{ObjectId, StringId, Value};

const PAIR: usize = 2;

#[derive(Clone, Copy, Debug)]
pub enum Replacement {
    Function(ObjectId),
    Template(Value),
}

/// Each record starts with the matched spelling and position. Functional
/// records end with the validated primitive result. Template records hold
/// a count, capture pairs, a named-groups flag and one capture
/// pair per named reference, in encounter order.
#[derive(Clone, Copy, Debug)]
pub struct Subject {
    pub input: StringId,
    pub replacement: Replacement,
}

impl Subject {
    /// Convert the current row to callable arguments in place. Its first
    /// two registers survive for the eventual substitution. Each pair
    /// narrows to a single argument without overwriting unread captures.
    pub async fn arguments<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        row: &mut [Value],
        groups: Value,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        let Some(([matched, position, output], pairs)) = row.split_first_chunk_mut::<3>() else {
            return Err(Fault::Capacity);
        };
        let count = index(*output)?;
        let named = !matches!(groups, Value::Undefined);
        let length = count
            .checked_add(if named { 4 } else { 3 })
            .ok_or(Fault::Overflow)?;
        if pairs.len() < length.checked_sub(1).ok_or(Fault::Overflow)?
            || pairs.len() < Capture::width(count)?
        {
            return Err(Fault::Capacity);
        }
        let word = Text::converted(*matched)?;
        let mut slots = usize::from(word.inline().is_some());
        let mut units = word.inline().map_or(0, <[u16]>::len);
        for i in 0..count {
            budget.charge_fuel(host, 1).await?;
            if let Some(text) = Capture::read(pairs.as_chunks::<PAIR>().0, i)?.text()?
                && let Some(inline) = text.inline()
            {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                units = units.checked_add(inline.len()).ok_or(Fault::Overflow)?;
            }
        }
        if slots != 0 {
            pin!(heap.reserve(host, budget, slots, units)).await?;
        }
        let mut batch = heap.batch();
        *matched = Value::String(word.intern(host, budget, &mut batch)?);
        *output = *matched;
        for i in 0..count {
            budget.charge_fuel(host, 1).await?;
            let arg = if let Some(text) = Capture::read(pairs.as_chunks::<PAIR>().0, i)?.text()? {
                Value::String(text.intern(host, budget, &mut batch)?)
            } else {
                Value::Undefined
            };
            *pairs.get_mut(i).ok_or(Fault::Capacity)? = arg;
        }
        let Some([pos, input, extra @ ..]) = pairs.get_mut(count..) else {
            return Err(Fault::Capacity);
        };
        *pos = *position;
        *input = Value::String(self.input);
        if named {
            let [arg, ..] = extra else {
                return Err(Fault::Capacity);
            };
            *arg = groups;
        }
        budget.check(host)?;
        batch.commit();
        Ok(length)
    }

    /// A result longer than a single heap span produces a guest range
    /// error. A refused reservation for a valid string remains a host fault.
    pub async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        records: &[Value],
    ) -> Result<Option<StringId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if records.is_empty() {
            return Ok(Some(self.input));
        }
        let substitutions = Substitutions {
            subject: self,
            records,
        };
        let len = pin!(substitutions.render(host, budget, heap.strings()?, None)).await?;
        if u32::try_from(len).is_err() {
            return Ok(None);
        }
        pin!(heap.reserve(host, budget, 1, len)).await?;
        let mut batch = heap.batch();
        let id = pin!(batch.create_string_async(host, budget, len, substitutions)).await?;
        budget.check(host)?;
        batch.commit();
        Ok(Some(id))
    }
}

#[derive(Clone, Copy)]
struct Substitutions<'a> {
    subject: Subject,
    records: &'a [Value],
}

impl<H> Render<H> for Substitutions<'_>
where
    H: Host,
{
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        mut dest: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let mut records = self.records;
        let Some(subject) = strings.get(self.subject.input) else {
            return Err(Fault::InvalidState);
        };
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
        let mut next = 0usize;
        while !records.is_empty() {
            budget.charge_fuel(host, 1).await?;
            let Some((&[matched, position, material], tail)) = records.split_first_chunk::<3>()
            else {
                return Err(Fault::InvalidState);
            };
            records = tail;
            let word = Text::converted(matched)?;
            let matched = word.units(strings)?;
            let pos = index(position)?;
            let end = pos.checked_add(matched.len()).ok_or(Fault::Overflow)?;
            if pos > subject.len() {
                return Err(Fault::InvalidState);
            }
            // A custom exec may produce overlapping matches or matched
            // text longer than the subject. Its getter effects have already
            // occurred even if this replacement contributes nothing.
            let include = pos >= next;
            if include {
                append(subject.get(next..pos).ok_or(Fault::InvalidState)?, budget).await?;
                next = end;
            }
            match self.subject.replacement {
                Replacement::Function(_) => {
                    let text = Text::converted(material)?;
                    if include {
                        append(text.units(strings)?, budget).await?;
                    }
                }
                Replacement::Template(template) => {
                    let mut saved = TemplateCaptures::new(records, material)?;
                    // Without named pairs, we already know where the next
                    // row starts. No need to scan a discarded substitution.
                    if !include && !saved.named {
                        records = saved.remaining;
                        continue;
                    }
                    let text = Text::converted(template)?;
                    let template = text.units(strings)?;
                    let mut scan = Template::new(saved.numbered.len(), saved.named);
                    while let Some(piece) = scan.next_funded(host, budget, template).await? {
                        let capture;
                        let text = match piece {
                            Piece::Text(range) => template.get(range),
                            Piece::Match => Some(matched),
                            Piece::Prefix => subject.get(..pos),
                            Piece::Suffix => subject.get(end.min(subject.len())..),
                            Piece::Capture(reference) => {
                                let value = match reference {
                                    Reference::Numbered(number) => saved.numbered(number)?,
                                    Reference::Named(_) => saved.take_named()?,
                                };
                                let Some(text) = value.text()? else { continue };
                                capture = text;
                                Some(capture.units(strings)?)
                            }
                        }
                        .ok_or(Fault::InvalidState)?;
                        if include {
                            append(text, budget).await?;
                        }
                    }
                    records = saved.remaining;
                }
            }
        }
        append(
            subject
                .get(next.min(subject.len())..)
                .ok_or(Fault::InvalidState)?,
            budget,
        )
        .await?;
        Ok(written)
    }
}

/// Numbered pairs can be read repeatedly. The template determines how
/// many named pairs follow them before the next result begins.
struct TemplateCaptures<'a> {
    named: bool,
    numbered: &'a [[Value; PAIR]],
    remaining: &'a [Value],
}

impl<'a> TemplateCaptures<'a> {
    fn new<E>(records: &'a [Value], material: Value) -> Result<Self, Fault<E>> {
        let count = index(material)?;
        let (numbered, tail) = records
            .split_at_checked(Capture::width(count)?)
            .ok_or(Fault::InvalidState)?;
        let Some((&Value::Boolean(named), remaining)) = tail.split_first() else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            named,
            numbered: numbered.as_chunks::<PAIR>().0,
            remaining,
        })
    }

    fn numbered<E>(&self, number: GroupNumber) -> Result<Capture, Fault<E>> {
        Capture::read(self.numbered, number.index())
    }

    fn take_named<E>(&mut self) -> Result<Capture, Fault<E>> {
        let (pair, tail) = self
            .remaining
            .split_first_chunk::<PAIR>()
            .ok_or(Fault::InvalidState)?;
        let capture = Capture::decode(pair)?;
        self.remaining = tail;
        Ok(capture)
    }
}

/// Missing captures and a present value whose conversion returned
/// `undefined` are different. Keep the presence bit in private registers
/// rather than materializing a string that can outlive a later failure.
#[derive(Clone, Copy, Debug)]
pub enum Capture {
    Absent,
    Present(Value),
}

impl Capture {
    pub fn width<E>(count: usize) -> Result<usize, Fault<E>> {
        count.checked_mul(PAIR).ok_or(Fault::Overflow)
    }

    fn read<E>(pairs: &[[Value; PAIR]], index: usize) -> Result<Self, Fault<E>> {
        Self::decode(pairs.get(index).ok_or(Fault::InvalidState)?)
    }

    const fn decode<E>(pair: &[Value; PAIR]) -> Result<Self, Fault<E>> {
        match *pair {
            [Value::Boolean(true), value] => Ok(Self::Present(value)),
            [Value::Boolean(false), Value::Undefined] => Ok(Self::Absent),
            _ => Err(Fault::InvalidState),
        }
    }

    pub fn write<E>(self, values: &mut [Value], index: usize) -> Result<(), Fault<E>> {
        let pair = values
            .get_mut(Self::width(index)?..)
            .and_then(<[Value]>::first_chunk_mut::<PAIR>)
            .ok_or(Fault::Capacity)?;
        *pair = self.encode();
        Ok(())
    }

    pub fn write_last<E>(self, values: &mut [Value]) -> Result<(), Fault<E>> {
        *values.last_chunk_mut::<PAIR>().ok_or(Fault::Capacity)? = self.encode();
        Ok(())
    }

    const fn encode(self) -> [Value; PAIR] {
        match self {
            Self::Absent => [Value::Boolean(false), Value::Undefined],
            Self::Present(value) => [Value::Boolean(true), value],
        }
    }

    pub fn text<E>(self) -> Result<Option<Text>, Fault<E>> {
        match self {
            Self::Absent => Ok(None),
            Self::Present(value) => Ok(Some(Text::converted(value)?)),
        }
    }
}

/// Frame offsets and capture counts must round-trip exactly.
fn index<E>(value: Value) -> Result<usize, Fault<E>> {
    if let Value::Number(n) = value
        && let Some(length) = Length::from_exact(n)
    {
        return Ok(length.get());
    }
    Err(Fault::InvalidState)
}
