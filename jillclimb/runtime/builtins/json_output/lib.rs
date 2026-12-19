//! Immutable values and explicit delimiters for two-pass JSON rendering.
#![no_std]

use core::num::NonZeroUsize;
use core::ops::Range;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_coerce::{InlinePrimitive, PrimitiveKey, Text};
use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

// ECMA-262 limits the indentation gap to ten UTF-16 units.
const MAX_GAP: u8 = 10;

/// A callable replacer and a captured key list are mutually exclusive.
/// The key source starts as an array and ends as a scratch-buffer prefix.
#[derive(Clone, Copy, Debug)]
pub enum Replacer<K> {
    Absent,
    Function(ObjectId),
    Keys(K),
}

#[derive(Clone, Copy)]
pub struct Options {
    base: usize,
    replacer: Replacer<usize>,
    pub gap: Gap,
}

impl Options {
    pub const fn new(base: usize, replacer: Replacer<usize>, gap: Gap) -> Option<Self> {
        if let Replacer::Keys(end) = replacer
            && end < base
        {
            return None;
        }
        Some(Self {
            base,
            replacer,
            gap,
        })
    }

    pub const fn base(&self) -> usize {
        self.base
    }

    pub const fn parts(&self) -> usize {
        match self.replacer {
            Replacer::Keys(end) => end,
            Replacer::Absent | Replacer::Function(_) => self.base,
        }
    }

    pub const fn list(&self) -> Option<Range<usize>> {
        match self.replacer {
            Replacer::Keys(end) => Some(self.base..end),
            Replacer::Absent | Replacer::Function(_) => None,
        }
    }

    pub const fn function(&self) -> Option<ObjectId> {
        match self.replacer {
            Replacer::Function(id) => Some(id),
            Replacer::Absent | Replacer::Keys(_) => None,
        }
    }
}

/// The current property and format survive intervening guest evaluations.
#[derive(Clone, Copy)]
pub struct Walk {
    pub options: Options,
    pub parent: Option<FrameIndex>,
    pub member: Member,
}

#[derive(Clone, Copy)]
pub enum Member {
    Root(Value),
    Element(ObjectId, usize),
    Property(ObjectId, Key, Ordinal),
}

impl Member {
    /// An intercepted index or property still uses its original holder
    /// as receiver. Missing ordinary properties need no interned name.
    pub async fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let text;
        let mut digits = [0; 20];
        let (target, units) = match self {
            Self::Root(value) => return Ok(CallStep::Complete(BuiltinStep::Return(value))),
            Self::Property(id, Key::Name(name), _) => {
                return jillclimb_proxy_trap::read_key(
                    host,
                    budget,
                    heap,
                    id,
                    PropertyKey::String(name),
                    Value::Object(id),
                );
            }
            Self::Property(id, Key::Inline(value), _) => {
                text = value.spell()?;
                (id, text.units()?)
            }
            Self::Element(id, index) => (
                id,
                jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::Overflow)?,
            ),
        };
        pin!(jillclimb_proxy_trap::read_named(
            host, budget, heap, target, units
        ))
        .await
    }
}

/// ECMA-262 specifies an indentation width of at most ten UTF-16 units.
#[derive(Clone, Copy, Default)]
pub struct Gap {
    units: [u16; 10],
    length: u8,
}

impl Gap {
    pub fn number<E>(number: f64) -> Result<Self, Fault<E>> {
        let length = u8::try_from(
            jillclimb_binary::to_integer_saturating(number).clamp(0, i64::from(MAX_GAP)),
        )
        .map_err(|_| Fault::Overflow)?;
        Ok(Self {
            units: [u16::from(b' '); 10],
            length,
        })
    }

    pub fn text(input: &[u16]) -> Self {
        let mut units = [0; 10];
        let length = u8::try_from(input.len()).unwrap_or(MAX_GAP).min(MAX_GAP);
        for (dest, source) in units.iter_mut().zip(input) {
            *dest = *source;
        }
        Self { units, length }
    }

    pub fn units<E>(&self) -> Result<&[u16], Fault<E>> {
        self.units
            .get(..usize::from(self.length))
            .ok_or(Fault::InvalidState)
    }
}

/// A getter can intern an earlier numeric spelling. Use the spelling
/// itself whenever a name could alias an inline primitive. Other names
/// already have unique heap identities, even for unpaired surrogates.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ListedName(Identity);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Identity {
    Stored(StringId),
    Inline([u8; Text::INLINE_UNITS]),
}

impl ListedName {
    pub fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<Option<(Key, Self)>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(key) = Key::new(host, budget, heap, value)? else {
            return Ok(None);
        };
        let text = key.text()?;
        let units = text.units(heap.strings()?)?;
        let mut bytes = [0; Text::INLINE_UNITS];
        if units.len() <= bytes.len() && units.iter().all(|&u| u != 0 && u <= u16::from(u8::MAX)) {
            // Zero padding is unambiguous because no primitive spelling
            // contains NUL. This includes -0, NaN and wrapper conversions.
            for (byte, &unit) in bytes.iter_mut().zip(units) {
                *byte = u8::try_from(unit).map_err(|_| Fault::InvalidState)?;
            }
            return Ok(Some((key, Self(Identity::Inline(bytes)))));
        }
        let Key::Name(id) = key else {
            return Err(Fault::InvalidState);
        };
        Ok(Some((key, Self(Identity::Stored(id)))))
    }

    /// Distinct identities differ within a fixed number of edges.
    /// Read the low bits of all digits first for similar decimal keys.
    pub fn edge(self, depth: usize) -> Option<usize> {
        let Some(bit) = depth.checked_sub(1) else {
            return Some(usize::from(matches!(self.0, Identity::Stored(_))));
        };
        let right = match self.0 {
            Identity::Stored(id) => id.index().checked_shr(u32::try_from(bit).ok()?)? & 1 != 0,
            Identity::Inline(bytes) => {
                let byte = bytes.get(bit.checked_rem(bytes.len())?)?;
                let shift = u32::try_from(bit.checked_div(bytes.len())?).ok()?;
                byte.checked_shr(shift)? & 1 != 0
            }
        };
        Some(usize::from(right))
    }
}

/// A converted replacer entry can name a virtual property without an
/// interned name. Keep its spelling private until guest code needs it.
#[derive(Clone, Copy)]
pub enum Key {
    Name(StringId),
    Inline(InlinePrimitive),
}

impl Key {
    pub fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let inline = match PrimitiveKey::new(value)? {
            PrimitiveKey::Stored(PropertyKey::String(id)) => return Ok(Some(Self::Name(id))),
            PrimitiveKey::Stored(PropertyKey::Symbol(_)) => return Ok(None),
            PrimitiveKey::Inline(value) => value,
        };
        let text = inline.spell()?;
        Ok(Some(match heap.find(host, budget, text.units()?)? {
            Some(id) => Self::Name(id),
            None => Self::Inline(inline),
        }))
    }

    fn text<E>(self) -> Result<Text, Fault<E>> {
        match self {
            Self::Name(id) => Ok(Text::Stored(id)),
            Self::Inline(value) => Ok(Text::Inline(value.spell()?)),
        }
    }

    async fn quote<H>(
        self,
        strings: Strings<'_>,
        out: &mut Output<'_, H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let text = self.text()?;
        for unit in jillclimb_json::quoted(text.units(strings)?) {
            out.put(unit).await?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Scalar {
    Null,
    Boolean(bool),
    Number(jillclimb_number::Finite),
    String(Key),
    Raw(jillclimb_heap::RawJsonId),
}

impl Scalar {
    /// ECMA-262 `SerializeJSONProperty` maps nonfinite numbers to null.
    pub fn number(value: f64) -> Self {
        jillclimb_number::Finite::new(value).map_or(Self::Null, Self::Number)
    }

    async fn write<H>(
        self,
        strings: Strings<'_>,
        out: &mut Output<'_, H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let decimal;
        let bytes: &[u8] = match self {
            Self::Null => b"null",
            Self::Boolean(true) => b"true",
            Self::Boolean(false) => b"false",
            Self::Number(number) => {
                decimal = number.decimal().map_err(|_| Fault::InvalidState)?;
                decimal.as_bytes()
            }
            Self::String(key) => return key.quote(strings, out).await,
            Self::Raw(id) => {
                let raw = pin!(id.resolve(strings, &mut *out)).await?;
                return out.raw(&raw);
            }
        };
        for &byte in bytes {
            out.put(u16::from(byte)).await?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Part {
    pub depth: usize,
    pub key: Option<Key>,
    pub content: Content,
}

/// The two passes differ only in whether they have a destination.
pub struct Output<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    units: Option<&'a mut [u16]>,
    written: usize,
    after_value: bool,
}

impl<'a, H> Output<'a, H>
where
    H: Host,
{
    pub const fn new(host: &'a H, budget: &'a mut Budget, units: Option<&'a mut [u16]>) -> Self {
        Self {
            host,
            budget,
            units,
            written: 0,
            after_value: false,
        }
    }

    pub const fn written(&self) -> usize {
        self.written
    }

    pub async fn step(&mut self) -> Result<(), Fault<H::Error>> {
        self.budget.charge_fuel(self.host, 1).await
    }

    /// The primitive reader debits one step per unit before publication.
    fn raw(&mut self, raw: &jillclimb_json::Raw<'_>) -> Result<(), Fault<H::Error>> {
        let end = self
            .written
            .checked_add(raw.units().len())
            .ok_or(Fault::Overflow)?;
        if let Some(output) = &mut self.units {
            output
                .get_mut(self.written..end)
                .ok_or(Fault::Capacity)?
                .copy_from_slice(raw.units());
        }
        self.written = end;
        Ok(())
    }

    async fn put(&mut self, unit: u16) -> Result<(), Fault<H::Error>> {
        self.step().await?;
        if let Some(output) = &mut self.units {
            *output.get_mut(self.written).ok_or(Fault::Capacity)? = unit;
        }
        self.written = self.written.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }
}

impl<H: Host> jillclimb_json::Work for &mut Output<'_, H> {
    type Error = Fault<H::Error>;

    async fn unit(&mut self) -> Result<(), Self::Error> {
        self.step().await
    }
}

impl Part {
    pub async fn write<H>(
        self,
        gap: &[u16],
        strings: Strings<'_>,
        out: &mut Output<'_, H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        // Key rows do not emit text. A scalar or closing delimiter
        // ends a value, even when its parent omitted earlier members.
        let closes = matches!(self.content, Content::Close { .. });
        if out.after_value && !closes {
            out.put(u16::from(b',')).await?;
        }
        let separate = if closes {
            out.after_value
        } else {
            self.depth != 0
        };
        out.after_value = !matches!(self.content, Content::Open(_));
        if separate && !gap.is_empty() {
            out.put(u16::from(b'\n')).await?;
            for _ in 0..self.depth {
                for &unit in gap {
                    out.put(unit).await?;
                }
            }
        }
        if let Some(key) = self.key {
            key.quote(strings, out).await?;
            out.put(u16::from(b':')).await?;
            if !gap.is_empty() {
                out.put(u16::from(b' ')).await?;
            }
        }
        match self.content {
            Content::Scalar(value) => value.write(strings, out).await,
            Content::Open(frame) => {
                out.put(u16::from(if frame.array() { b'[' } else { b'{' }))
                    .await
            }
            Content::Close { array } => out.put(u16::from(if array { b']' } else { b'}' })).await,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Content {
    Scalar(Scalar),
    Open(Frame),
    Close { array: bool },
}

/// Output can open at index zero. Store the one-past index so optional
/// indices occupy a single word in suspended walks.
#[derive(Clone, Copy, Debug)]
pub struct FrameIndex(NonZeroUsize);

impl FrameIndex {
    pub fn new(index: usize) -> Option<Self> {
        NonZeroUsize::MIN.checked_add(index).map(Self)
    }

    pub const fn get(self) -> usize {
        self.0.get().saturating_sub(1)
    }
}

/// A completed child can release exactly the cursor that selected it.
#[derive(Clone, Copy)]
pub struct FrameCursor {
    index: FrameIndex,
    next: usize,
}

impl FrameCursor {
    pub const fn index(self) -> FrameIndex {
        self.index
    }

    pub fn admits(self, frame: &Frame) -> bool {
        frame.consumed() == Some(self.next)
    }
}

/// Advancing a name cursor produces a nonzero position. Keeping it with
/// the key distinguishes two states of the same host-backed frame.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Ordinal(NonZeroUsize);

#[derive(Clone, Copy)]
pub struct Frame {
    pub parent: Option<FrameCursor>,
    pub object: ObjectId,
    pub cursor: Children,
}

impl Frame {
    pub fn at(&self, index: FrameIndex) -> Option<FrameCursor> {
        Some(FrameCursor {
            index,
            next: self.consumed()?,
        })
    }

    fn consumed(&self) -> Option<usize> {
        match self.cursor {
            Children::Indexed { next, .. } => Some(next),
            Children::Captured(keys) => usize::try_from(keys.consumed()).ok(),
        }
    }

    fn ordinal(&self) -> Option<Ordinal> {
        if self.array() {
            return None;
        }
        NonZeroUsize::new(self.consumed()?).map(Ordinal)
    }

    pub fn property(&self, key: Key) -> Option<Member> {
        Some(Member::Property(self.object, key, self.ordinal()?))
    }

    pub fn admits(&self, member: Member) -> bool {
        match member {
            Member::Root(_) => false,
            Member::Element(owner, index) => {
                self.object == owner
                    && matches!(self.cursor, Children::Indexed { source: Source::Elements, next, .. }
                    if index.checked_add(1) == Some(next))
            }
            Member::Property(owner, _, position) => {
                self.object == owner && self.ordinal() == Some(position)
            }
        }
    }

    pub const fn array(&self) -> bool {
        self.cursor.array()
    }
}

impl Children {
    const fn array(&self) -> bool {
        matches!(
            self,
            Self::Indexed {
                source: Source::Elements,
                ..
            }
        )
    }
}

#[derive(Clone, Copy)]
pub enum Children {
    Indexed {
        source: Source,
        next: usize,
        end: usize,
    },
    Captured(jillclimb_key_list::Array),
}

/// Both bounded walks keep the same range. Grouping them leaves room
/// for the heap identity on a captured array without enlarging paid records.
#[derive(Clone, Copy)]
pub enum Source {
    Elements,
    Names,
}
