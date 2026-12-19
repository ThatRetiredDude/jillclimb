//! Result arrays for `RegExpBuiltinExec` and `MakeMatchIndicesIndexPairArray`.

#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_coerce::Text;
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PendingGetter, Strings};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_property::Descriptor;
use jillclimb_regexp::{Pattern, Slot};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_instance::MatchIndex;
use jillclimb_regexp_match::Match;
use jillclimb_regexp_stack::{MatchAccess, MatchStack};
use jillclimb_utf16::CodePoint;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

// Copy short spans as before. A longer stored capture needs one view
// regardless of the number of sibling captures that overlap it.
const SHORT_CAPTURE: usize = 8;

/// Unpublished results borrow only the heap. Dropping this value discards the
/// result and leaves the original `lastIndex` intact.
#[must_use]
pub struct Pending<'h, H: HeapHost> {
    batch: Batch<'h, H>,
    result: ObjectId,
    history: Option<History>,
    update: Option<(ObjectId, PropertyKey, Value)>,
}

impl<H> Pending<'_, H>
where
    H: HeapHost,
{
    /// Release pattern and matcher scratch before publishing. The host may
    /// request cancellation while dropping those buffers.
    pub fn commit(self, host: &H, budget: &mut Budget) -> Result<ObjectId, Fault<H::Error>> {
        self.batch
            .commit_regexp(host, budget, self.history.as_ref(), self.update, None)?;
        Ok(self.result)
    }
}

/// Offsets refer to this exact subject and pattern. Keep the heap and the
/// search scratch borrowed until the result has been staged.
pub struct Found<'h, 'p, 'w, H: HeapHost> {
    heap: &'h mut Heap<H>,
    budget: &'w mut Budget,
    input: Value,
    pattern: Pattern<'p>,
    matched: Match<'w>,
}

impl<'h, 'p, 'w, H> Found<'h, 'p, 'w, H>
where
    H: HeapHost,
{
    pub async fn search(
        host: &H,
        stack: &'w mut MatchStack<'_, H::MatchBuffer>,
        heap: &'h mut Heap<H>,
        input: Value,
        pattern: Pattern<'p>,
        start: usize,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: MatchAccess<MatchError = <H as Host>::Error>,
    {
        heap.check_payer(stack.budget())?;
        let text = Text::converted(input)?;
        let (matched, budget) =
            pin!(stack.run(host, text.units(heap.strings()?)?, pattern, start)).await?;
        Ok(matched.map(|matched| Self {
            heap,
            budget,
            input,
            pattern,
            matched,
        }))
    }

    pub fn history(
        &mut self,
        host: &H,
        receiver: ObjectId,
    ) -> Result<Option<History>, Fault<H::Error>> {
        Tracking::receiver(self.heap, receiver, self.input)?.matched(
            host,
            self.budget,
            self.pattern.captures(),
            &self.matched,
        )
    }

    pub const fn range(&self) -> Range<usize> {
        self.matched.whole()
    }

    pub async fn measure(self, host: &H) -> Result<Captures<'h, 'p, 'w, H>, Fault<H::Error>> {
        self.budget.charge_fuel(host, 1).await?;
        let whole = self.range();
        let input = Text::converted(self.input)?;
        let len = input.units(self.heap.strings()?)?.len();
        let mut layout = pin!(Layout::measure(
            host,
            self.budget,
            len,
            self.pattern,
            &self.matched
        ))
        .await?;
        if !matches!(self.input, Value::String(_)) {
            layout.add(1, len)?;
        }
        Ok(Captures {
            heap: self.heap,
            budget: self.budget,
            input,
            pattern: self.pattern,
            matched: self.matched,
            whole,
            layout,
        })
    }

    /// Stage history and any `lastIndex` write from the same successful
    /// search. Scratch can then be released before publishing the result.
    pub async fn prepare(
        mut self,
        host: &H,
        last: MatchIndex,
    ) -> Result<Pending<'h, H>, Fault<H::Error>> {
        let receiver = last.receiver(self.heap)?;
        let last = last.index();
        let flags = self.pattern.flags();
        let update = if flags.global() || flags.sticky() {
            if !last.writable() {
                return Err(Fault::InvalidState);
            }
            Some((receiver, last.key(), number(self.range().end)?))
        } else {
            None
        };
        let history = self.history(host, receiver)?;
        let captured = pin!(self.measure(host)).await?;
        let (batch, result, _) = pin!(captured.write(host, 0, 0)).await?;
        Ok(Pending {
            batch,
            result,
            history,
            update,
        })
    }
}

/// The storage bound belongs to one match, not to a set of independent
/// offsets and strings the caller can replace after measurement.
pub struct Captures<'h, 'p, 'w, H: HeapHost> {
    heap: &'h mut Heap<H>,
    budget: &'w mut Budget,
    input: Text,
    pattern: Pattern<'p>,
    matched: Match<'w>,
    whole: Range<usize>,
    layout: Layout,
}

impl<'h, 'w, H> Captures<'h, '_, 'w, H>
where
    H: HeapHost,
{
    pub fn subject(&self) -> Result<&[u16], Fault<H::Error>> {
        self.input.units(self.heap.strings()?)
    }

    pub const fn range(&self) -> &Range<usize> {
        &self.whole
    }

    /// Includes the whole match, every capture, the position and input,
    /// and a final groups object only for named captures.
    pub fn argument_count(&self) -> Option<usize> {
        let count = usize::try_from(self.layout.length).ok()?;
        count.checked_add(if self.layout.named { 3 } else { 2 })
    }

    /// Stage callable replacement arguments in the caller's private work
    /// registers. Their contents are valid only after the batch commits.
    /// Neither a result array nor indices are observable to the replacer.
    pub async fn arguments(
        self,
        host: &H,
        registers: &mut [Value],
    ) -> Result<(Batch<'h, H>, usize), Fault<H::Error>> {
        let count = self.argument_count().ok_or(Fault::Overflow)?;
        let registers = registers.get_mut(..count).ok_or(Fault::Capacity)?;
        let budget = self.budget;
        pin!(
            self.heap
                .reserve(host, budget, self.layout.slots, self.layout.units)
        )
        .await?;
        let mut batch = self.heap.batch();
        budget.check(host)?;
        let mut next = registers.iter_mut();
        let prototype = batch.intrinsic(Intrinsic::ArrayPrototype)?;
        let input = self.input.intern(host, budget, &mut batch)?;
        let mut builder = Builder {
            host,
            budget,
            heap: &mut batch,
            prototype,
        };
        let groups = builder.groups(&self.layout)?;
        for i in 0..self.layout.length {
            builder.budget.charge_fuel(host, 1).await?;
            let (name, value) = pin!(builder.member(input, self.pattern, &self.matched, i)).await?;
            builder.named(groups, name, value)?;
            *next.next().ok_or(Fault::Capacity)? = value;
        }
        *next.next().ok_or(Fault::Capacity)? = number(self.whole.start)?;
        *next.next().ok_or(Fault::Capacity)? = Value::String(input);
        if let Some(groups) = groups {
            *next.next().ok_or(Fault::Capacity)? = Value::Object(groups);
        }
        budget.check(host)?;
        Ok((batch, count))
    }

    /// An iterator may need space in this same transaction for its
    /// iterator result. No reservation can detach the match from its heap.
    pub async fn write(
        self,
        host: &H,
        extra_slots: usize,
        extra_units: usize,
    ) -> Result<(Batch<'h, H>, ObjectId, &'w mut Budget), Fault<H::Error>> {
        let slots = self
            .layout
            .slots
            .checked_add(extra_slots)
            .ok_or(Fault::Overflow)?;
        let units = self
            .layout
            .units
            .checked_add(extra_units)
            .ok_or(Fault::Overflow)?;
        let budget = self.budget;
        pin!(self.heap.reserve(host, budget, slots, units)).await?;
        let mut batch = self.heap.batch();
        let prototype = batch.intrinsic(Intrinsic::ArrayPrototype)?;
        let input = self.input.intern(host, budget, &mut batch)?;
        let mut builder = Builder {
            host,
            budget,
            heap: &mut batch,
            prototype,
        };
        let result = pin!(builder.build(
            input,
            self.pattern,
            &self.matched,
            &self.layout,
            self.whole.start,
        ))
        .await?;
        Ok((batch, result, budget))
    }
}

/// An array of matched substrings and non-participating captures for native
/// symbol methods. The first pass sizes storage. The second runs inside the
/// caller's batch and must repeat the same inert search.
pub struct List {
    owner: PendingGetter<()>,
    input: Subject,
    layout: Layout,
}

impl List {
    /// Keep primitive spellings out of the heap until a substring is needed.
    pub fn primitive<H>(heap: &mut Heap<H>, value: Value) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let input = if let Value::String(id) = value {
            Subject::Stored(id)
        } else if let Some(text) = Text::new(value)? {
            Subject::Primitive(text)
        } else {
            return Ok(None);
        };
        Ok(Some(Self {
            owner: heap.suspend_getter(())?,
            input,
            layout: Layout {
                length: 0,
                named: false,
                slots: 1,
                units: 0,
            },
        }))
    }

    pub fn subject<'a, H>(&'a self, heap: &'a Heap<H>) -> Result<&'a [u16], Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        self.input.units(heap.strings()?)
    }

    pub const fn length(&self) -> u32 {
        self.layout.length
    }

    pub fn count<'a, H>(&'a mut self, heap: &'a mut Heap<H>) -> Result<Pass<'a, H>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        Ok(Pass {
            input: self.input,
            heap,
            phase: Phase::Measure(&mut self.layout),
        })
    }

    pub async fn reserve<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        let layout = &self.layout;
        pin!(heap.reserve(host, budget, layout.slots, layout.units)).await
    }

    /// Keep the result private until its measured length has been written.
    pub fn write<'h, H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &'h mut Heap<H>,
    ) -> Result<Writer<'h, H>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        heap.check_payer(budget)?;
        let mut batch = heap.batch();
        let prototype = batch.intrinsic(Intrinsic::ArrayPrototype)?;
        let mut builder = Builder {
            host,
            budget,
            heap: &mut batch,
            prototype,
        };
        let array = builder.array(self.layout.length)?;
        Ok(Writer {
            batch,
            input: self.input,
            array,
            prototype,
            length: 0,
            total: self.layout.length,
        })
    }
}

/// Dropping a writer rolls back its array and prevents further writes into
/// the same slots if a subsequent batch reuses them.
#[must_use]
pub struct Writer<'h, H: HeapHost> {
    batch: Batch<'h, H>,
    input: Subject,
    array: ObjectId,
    prototype: ObjectId,
    length: u32,
    total: u32,
}

impl<'h, H> Writer<'h, H>
where
    H: HeapHost,
{
    pub fn pass(&mut self) -> Pass<'_, H> {
        Pass {
            input: self.input,
            heap: &mut self.batch,
            phase: Phase::Write {
                array: self.array,
                prototype: self.prototype,
                length: &mut self.length,
                total: self.total,
            },
        }
    }

    pub fn finish(self) -> Result<(Batch<'h, H>, ObjectId), Fault<H::Error>> {
        if self.length != self.total {
            return Err(Fault::InvalidState);
        }
        Ok((self.batch, self.array))
    }
}

/// The same capture search can measure and fill a result, without access
/// to a replaceable heap or a detached mutable array record.
pub struct Pass<'a, H: HeapHost> {
    input: Subject,
    heap: &'a mut Heap<H>,
    phase: Phase<'a>,
}

impl<H> Pass<'_, H>
where
    H: HeapHost,
{
    pub const fn length(&self) -> u32 {
        match &self.phase {
            Phase::Measure(layout) => layout.length,
            Phase::Write { length, .. } => **length,
        }
    }

    /// Length from the counting pass, available only while filling the array.
    pub const fn measured(&self) -> Option<u32> {
        match self.phase {
            Phase::Measure(_) => None,
            Phase::Write { total, .. } => Some(total),
        }
    }

    pub fn subject(&self) -> Result<&[u16], Fault<H::Error>> {
        self.input.units(self.heap.strings()?)
    }

    /// An absent range contributes an own array element with value undefined.
    pub async fn push(
        &mut self,
        host: &H,
        budget: &mut Budget,
        range: Option<Range<usize>>,
    ) -> Result<(), Fault<H::Error>> {
        let element = match range {
            Some(range) => Element::Substring {
                start: range.start,
                end: range.end,
            },
            None => Element::Capture(Value::Undefined),
        };
        pin!(self.append(host, budget, element)).await
    }

    /// A custom global matcher can return a primitive for its whole
    /// match. Stage its string spelling together with the result array.
    pub async fn append_text(
        &mut self,
        host: &H,
        budget: &mut Budget,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        if matches!(value, Value::String(_)) {
            return pin!(self.append(host, budget, Element::Capture(value))).await;
        }
        self.heap.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        let Some(text) = Text::new(value)? else {
            return Err(Fault::InvalidState);
        };
        let heap = &mut *self.heap;
        let value = match &mut self.phase {
            Phase::Measure(layout) => {
                layout.add(1, text.units(heap.strings()?)?.len())?;
                Value::Undefined
            }
            Phase::Write { .. } => Value::String(text.intern(host, budget, heap)?),
        };
        pin!(self.append(host, budget, Element::Capture(value))).await
    }

    /// Custom splitters may return arbitrary captures. Preserve their
    /// identity and type without coercing them or inspecting properties.
    pub async fn append(
        &mut self,
        host: &H,
        budget: &mut Budget,
        element: Element,
    ) -> Result<(), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        let i = self.length();
        let heap = &mut *self.heap;
        let next = i.checked_add(1).ok_or(Fault::Overflow)?;
        match &mut self.phase {
            Phase::Measure(layout) => {
                let range = match element {
                    Element::Substring { start, end } => Some(start..end),
                    Element::Capture(value) => {
                        heap.check_value(value)?;
                        None
                    }
                };
                let len = self.input.units(heap.strings()?)?.len();
                layout.element(i, range, len, matches!(self.input, Subject::Stored(_)))?;
                layout.length = next;
            }
            Phase::Write {
                array,
                prototype,
                length,
                total,
            } => {
                if i >= *total {
                    return Err(Fault::InvalidState);
                }
                let key = heap.intern_index(host, budget, i)?;
                let mut builder = Builder {
                    host,
                    budget,
                    heap,
                    prototype: *prototype,
                };
                let value = match element {
                    Element::Substring { start, end } => {
                        Value::String(pin!(builder.substring(self.input, start..end)).await?)
                    }
                    Element::Capture(value) => value,
                };
                builder.define(*array, key, value)?;
                **length = next;
            }
        }
        Ok(())
    }
}

/// One entry of a measured result list.
#[derive(Clone, Copy, Debug)]
pub enum Element {
    Substring { start: usize, end: usize },
    Capture(Value),
}

#[derive(Clone, Copy)]
enum Subject {
    Stored(StringId),
    Primitive(Text),
}

impl Subject {
    fn units<'a, E>(&'a self, strings: Strings<'a>) -> Result<&'a [u16], Fault<E>> {
        match self {
            Self::Stored(id) => strings.get(*id).ok_or(Fault::InvalidState),
            Self::Primitive(text) => text.units(strings),
        }
    }
}

enum Phase<'a> {
    Measure(&'a mut Layout),
    Write {
        array: ObjectId,
        prototype: ObjectId,
        length: &'a mut u32,
        total: u32,
    },
}

/// Upper bound before heap interning. Each capture contributes an array key
/// and property, even when it did not participate in the match.
struct Layout {
    length: u32,
    named: bool,
    slots: usize,
    units: usize,
}

impl Layout {
    async fn measure<H>(
        host: &H,
        budget: &mut Budget,
        input_len: usize,
        pattern: Pattern<'_>,
        matched: &Match<'_>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = pattern.captures().checked_add(1).ok_or(Fault::Overflow)?;
        let indices = pattern.flags().indices();
        // Result array. Each named array property needs a key and a slot.
        let mut layout = Self {
            length,
            named: false,
            slots: 1,
            units: 0,
        };
        for label in ["index", "input", "groups"] {
            layout.add(2, label.len())?;
        }
        if indices {
            layout.add(2, "indices".len())?;
            layout.add(2, "groups".len())?;
            // Indices array and the two keys shared by all index pairs.
            layout.add(3, 2)?;
        }
        for i in 0..length {
            budget.charge_fuel(host, 1).await?;
            let range = matched.capture(i).map_err(|_| Fault::InvalidState)?;
            if indices {
                // One element on the indices array. Present captures add a
                // fresh pair array with two properties.
                layout.add(if range.is_some() { 4 } else { 1 }, 0)?;
            }
            layout.element(i, range, input_len, true)?;
            if let Some(id) = pattern.name(i) {
                let letters = pattern.letters(id).ok_or(Fault::InvalidState)?;
                layout.named = true;
                layout.add(if indices { 3 } else { 2 }, name_capacity(letters)?)?;
            }
        }
        if layout.named {
            layout.add(if indices { 2 } else { 1 }, 0)?;
        }
        Ok(layout)
    }

    fn element<E>(
        &mut self,
        i: u32,
        range: Option<Range<usize>>,
        input_len: usize,
        stored: bool,
    ) -> Result<(), Fault<E>> {
        let digits =
            usize::try_from(i.checked_ilog10().unwrap_or(0)).map_err(|_| Fault::Overflow)?;
        let key = digits.saturating_add(1);
        if let Some(range) = range {
            if range.start > range.end || range.end > input_len {
                return Err(Fault::InvalidState);
            }
            if !stored || (range != (0..input_len) && range.len() <= SHORT_CAPTURE) {
                return self.add(3, key.checked_add(range.len()).ok_or(Fault::Overflow)?);
            }
            if range != (0..input_len) {
                return self.add(3, key);
            }
        }
        self.add(2, key)
    }

    fn add<E>(&mut self, slots: usize, units: usize) -> Result<(), Fault<E>> {
        let slots = self.slots.checked_add(slots).ok_or(Fault::Overflow)?;
        self.units = self.units.checked_add(units).ok_or(Fault::Overflow)?;
        self.slots = slots;
        Ok(())
    }
}

struct Builder<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    prototype: ObjectId,
}

impl<H> Builder<'_, H>
where
    H: HeapHost,
{
    fn array(&mut self, length: u32) -> Result<ObjectId, Fault<H::Error>> {
        self.heap.create_object(
            self.host,
            self.budget,
            ObjectKind::Array {
                length,
                writable: true,
            },
            Some(self.prototype),
        )
    }

    fn record(&mut self, layout: &Layout) -> Result<Record, Fault<H::Error>> {
        let array = self.array(layout.length)?;
        let groups = self.groups(layout)?;
        Ok(Record { array, groups })
    }

    fn groups(&mut self, layout: &Layout) -> Result<Option<ObjectId>, Fault<H::Error>> {
        if !layout.named {
            return Ok(None);
        }
        let groups = self
            .heap
            .create_object(self.host, self.budget, ObjectKind::Ordinary, None)?;
        Ok(Some(groups))
    }

    fn define(
        &mut self,
        object: ObjectId,
        key: StringId,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        if !self.heap.define(
            self.host,
            self.budget,
            object,
            PropertyKey::String(key),
            Descriptor::data(value).into(),
        )? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn field(
        &mut self,
        object: ObjectId,
        field: &str,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        let key = self.heap.intern_str(self.host, self.budget, field)?;
        self.define(object, key, value)
    }

    fn capture(
        &mut self,
        record: Record,
        index: StringId,
        name: Option<StringId>,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        self.define(record.array, index, value)?;
        self.named(record.groups, name, value)
    }

    fn named(
        &mut self,
        groups: Option<ObjectId>,
        name: Option<StringId>,
        value: Value,
    ) -> Result<(), Fault<H::Error>> {
        if let Some(name) = name {
            let groups = groups.ok_or(Fault::InvalidState)?;
            // Disjoint alternatives may reuse a name. Create the property
            // at the first occurrence without ever losing a participating one.
            if !matches!(value, Value::Undefined)
                || self
                    .heap
                    .own(self.host, self.budget, groups, PropertyKey::String(name))?
                    .is_none()
            {
                self.define(groups, name, value)?;
            }
        }
        Ok(())
    }

    fn pair(
        &mut self,
        range: Range<usize>,
        [zero, one]: [StringId; 2],
    ) -> Result<ObjectId, Fault<H::Error>> {
        let pair = self.array(2)?;
        self.define(pair, zero, number(range.start)?)?;
        self.define(pair, one, number(range.end)?)?;
        Ok(pair)
    }

    async fn substring(
        &mut self,
        input: Subject,
        range: Range<usize>,
    ) -> Result<StringId, Fault<H::Error>> {
        if let Subject::Stored(id) = input {
            if range == (0..self.heap.string(id)?.len()) {
                return Ok(id);
            }
            if range.len() > SHORT_CAPTURE {
                return pin!(self.heap.intern_slice(self.host, self.budget, id, range)).await;
            }
        }
        let host = self.host;
        self.heap
            .create_string(host, self.budget, range.len(), |strings, output, budget| {
                let source = input
                    .units(strings)?
                    .get(range)
                    .ok_or(Fault::InvalidState)?;
                jillclimb_heap::copy(host, budget, source, output)?;
                Ok(source.len())
            })
    }

    async fn name(&mut self, letters: &[Slot]) -> Result<StringId, Fault<H::Error>> {
        let mut len = 0usize;
        for letter in letters {
            self.budget.charge_fuel(self.host, 2).await?;
            let point = letter
                .letter()
                .and_then(CodePoint::new)
                .ok_or(Fault::InvalidState)?;
            len = len.checked_add(point.width()).ok_or(Fault::Overflow)?;
        }
        pin!(
            self.heap
                .generate_string_funded(self.host, self.budget, len, Name(letters))
        )
        .await
    }

    async fn member(
        &mut self,
        input: StringId,
        pattern: Pattern<'_>,
        matched: &Match<'_>,
        i: u32,
    ) -> Result<(Option<StringId>, Value), Fault<H::Error>> {
        let name = if let Some(id) = pattern.name(i) {
            Some(pin!(self.name(pattern.letters(id).ok_or(Fault::InvalidState)?)).await?)
        } else {
            None
        };
        let value = if let Some(range) = matched.capture(i).map_err(|_| Fault::InvalidState)? {
            Value::String(pin!(self.substring(Subject::Stored(input), range)).await?)
        } else {
            Value::Undefined
        };
        Ok((name, value))
    }

    async fn build(
        &mut self,
        input: StringId,
        pattern: Pattern<'_>,
        matched: &Match<'_>,
        layout: &Layout,
        start: usize,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let result = self.record(layout)?;
        self.field(result.array, "index", number(start)?)?;
        self.field(result.array, "input", Value::String(input))?;
        self.field(
            result.array,
            "groups",
            result.groups.map_or(Value::Undefined, Value::Object),
        )?;
        let indices = if pattern.flags().indices() {
            let record = self.record(layout)?;
            self.field(
                record.array,
                "groups",
                record.groups.map_or(Value::Undefined, Value::Object),
            )?;
            self.field(result.array, "indices", Value::Object(record.array))?;
            let zero = self.heap.intern_index(self.host, self.budget, 0)?;
            let one = self.heap.intern_index(self.host, self.budget, 1)?;
            Some((record, [zero, one]))
        } else {
            None
        };
        for i in 0..layout.length {
            self.budget.enter(self.host).await?;
            let index = self.heap.intern_index(self.host, self.budget, i)?;
            let (name, value) = pin!(self.member(input, pattern, matched, i)).await?;
            self.capture(result, index, name, value)?;
            if let Some((record, keys)) = indices {
                // Each numbered pair is distinct. Its corresponding named
                // entry aliases the same object, even when ranges coincide.
                let pair =
                    if let Some(range) = matched.capture(i).map_err(|_| Fault::InvalidState)? {
                        Value::Object(self.pair(range, keys)?)
                    } else {
                        Value::Undefined
                    };
                self.capture(record, index, name, pair)?;
            }
        }
        Ok(result.array)
    }
}

struct Name<'a>(&'a [Slot]);

impl<H> jillclimb_heap::Generate<H> for Name<'_>
where
    H: HeapHost,
{
    async fn generate(
        self,
        host: &H,
        budget: &mut Budget,
        _: Strings<'_>,
        output: &mut jillclimb_heap::UnitWriter<'_>,
    ) -> Result<(), Fault<H::Error>> {
        let mut buffer = [0; 2];
        for letter in self.0 {
            budget.charge_fuel(host, 1).await?;
            let point = letter
                .letter()
                .and_then(CodePoint::new)
                .ok_or(Fault::InvalidState)?;
            for &unit in point.encode(&mut buffer) {
                output.push(unit).map_err(Fault::widen)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Record {
    array: ObjectId,
    groups: Option<ObjectId>,
}

fn number<E>(index: usize) -> Result<Value, Fault<E>> {
    let index = u32::try_from(index).map_err(|_| Fault::Overflow)?;
    Ok(Value::Number(f64::from(index)))
}

fn name_capacity<E>(letters: &[Slot]) -> Result<usize, Fault<E>> {
    letters.len().checked_mul(2).ok_or(Fault::Overflow)
}
