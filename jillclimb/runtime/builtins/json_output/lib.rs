//! Immutable values and explicit delimiters for two-pass JSON rendering.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

/// The captured replacer list, if present, occupies base..list.
#[derive(Clone, Copy)]
pub struct Options {
    pub base: usize,
    pub list: Option<usize>,
    pub replacer: Option<ObjectId>,
    pub gap: Gap,
}

/// The current property and format survive intervening guest evaluations.
#[derive(Clone, Copy)]
pub struct Walk {
    pub options: Options,
    pub parent: Option<usize>,
    pub member: Member,
}

#[derive(Clone, Copy)]
pub enum Member {
    Root(Value),
    Element(ObjectId, usize),
    Property(ObjectId, Key),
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
            Self::Property(id, Key::Name(name)) => {
                return jillclimb_proxy_trap::read_key(
                    host,
                    budget,
                    heap,
                    id,
                    PropertyKey::String(name),
                    Value::Object(id),
                );
            }
            Self::Property(id, Key::Inline(value)) => {
                text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                (id, text.inline().ok_or(Fault::InvalidState)?)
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
    length: usize,
}

impl Gap {
    pub fn number<E>(number: f64) -> Result<Self, Fault<E>> {
        let length = usize::try_from(jillclimb_binary::to_integer_saturating(number).clamp(0, 10))
            .map_err(|_| Fault::Overflow)?;
        Ok(Self {
            units: [u16::from(b' '); 10],
            length,
        })
    }

    pub fn text(input: &[u16]) -> Self {
        let mut units = [0; 10];
        let length = input.len().min(units.len());
        for (dest, source) in units.iter_mut().zip(input) {
            *dest = *source;
        }
        Self { units, length }
    }

    pub fn units<E>(&self) -> Result<&[u16], Fault<E>> {
        self.units.get(..self.length).ok_or(Fault::InvalidState)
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
        let Some(text) = Text::new(value)? else {
            return Ok(None);
        };
        let key = Key::converted(host, budget, heap, value, &text)?;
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
    Inline(Value),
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
        let Some(text) = Text::new(value)? else {
            return Ok(None);
        };
        Ok(Some(Self::converted(host, budget, heap, value, &text)?))
    }

    fn converted<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
        text: &Text,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::String(id) = value {
            return Ok(Self::Name(id));
        }
        Ok(
            match heap.find(host, budget, text.units(heap.strings()?)?)? {
                Some(id) => Self::Name(id),
                None => Self::Inline(value),
            },
        )
    }

    pub const fn primitive(self) -> Value {
        match self {
            Self::Name(id) => Value::String(id),
            Self::Inline(value) => value,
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
        let text = Text::new(self.primitive())?.ok_or(Fault::InvalidState)?;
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
    Number(f64),
    String(Key),
    Raw(StringId),
}

impl Scalar {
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
                decimal = jillclimb_number::decimal(number).map_err(|_| Fault::InvalidState)?;
                decimal.as_bytes()
            }
            Self::String(key) => return key.quote(strings, out).await,
            Self::Raw(id) => {
                for &unit in strings.get(id).ok_or(Fault::InvalidState)? {
                    out.put(unit).await?;
                }
                return Ok(());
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
    pub comma: bool,
    pub content: Content,
}

/// The two passes differ only in whether they have a destination.
pub struct Output<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    units: Option<&'a mut [u16]>,
    written: usize,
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
        }
    }

    pub const fn written(&self) -> usize {
        self.written
    }

    pub async fn step(&mut self) -> Result<(), Fault<H::Error>> {
        self.budget.charge_fuel(self.host, 1).await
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
        if self.comma {
            out.put(u16::from(b',')).await?;
        }
        let separate = if let Content::Close { populated, .. } = self.content {
            populated
        } else {
            self.depth != 0
        };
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
            Content::Close { array, .. } => {
                out.put(u16::from(if array { b']' } else { b'}' })).await
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Content {
    Scalar(Scalar),
    Open(Frame),
    Close { array: bool, populated: bool },
}

#[derive(Clone, Copy)]
pub struct Frame {
    pub parent: Option<usize>,
    pub object: ObjectId,
    pub cursor: Children,
    pub populated: bool,
}

impl Frame {
    pub const fn array(&self) -> bool {
        matches!(self.cursor, Children::Array { .. })
    }
}

#[derive(Clone, Copy)]
pub enum Children {
    None,
    Array { next: usize, end: usize },
    Names { next: usize, end: usize },
    Captured(jillclimb_key_list::Array),
}
