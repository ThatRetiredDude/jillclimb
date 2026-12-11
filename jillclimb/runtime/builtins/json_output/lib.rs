//! Immutable values and explicit delimiters for two-pass JSON rendering.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_json::JsonQuoting;
use jillclimb_policy::{Budget, Fault};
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
        if let Value::String(id) = value {
            return Ok(Some(Self::Name(id)));
        }
        let Some(text) = Text::new(value)? else {
            return Ok(None);
        };
        Ok(Some(
            match heap.find(host, budget, text.units(heap.strings()?)?)? {
                Some(id) => Self::Name(id),
                None => Self::Inline(value),
            },
        ))
    }

    pub const fn primitive(self) -> Value {
        match self {
            Self::Name(id) => Value::String(id),
            Self::Inline(value) => value,
        }
    }

    /// A later getter or conversion can intern an earlier inline spelling.
    pub fn same<H>(self, other: Self, heap: &Heap<H>) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let (Self::Name(a), Self::Name(b)) = (self, other) {
            return Ok(a == b);
        }
        if self.primitive().same_value_zero(other.primitive()) {
            return Ok(true);
        }
        let left = Text::new(self.primitive())?.ok_or(Fault::InvalidState)?;
        let right = Text::new(other.primitive())?.ok_or(Fault::InvalidState)?;
        let strings = heap.strings()?;
        Ok(left.units(strings)? == right.units(strings)?)
    }

    fn quote<E>(
        self,
        strings: Strings<'_>,
        quoting: JsonQuoting,
        put: impl FnMut(u16) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let text = Text::new(self.primitive())?.ok_or(Fault::InvalidState)?;
        jillclimb_json::quote_with(text.units(strings)?, quoting, put)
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
    fn write<E>(
        self,
        strings: Strings<'_>,
        quoting: JsonQuoting,
        mut put: impl FnMut(u16) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let decimal;
        let bytes: &[u8] = match self {
            Self::Null => b"null",
            Self::Boolean(true) => b"true",
            Self::Boolean(false) => b"false",
            Self::Number(number) => {
                decimal = jillclimb_number::decimal(number).map_err(|_| Fault::InvalidState)?;
                decimal.as_bytes()
            }
            Self::String(key) => return key.quote(strings, quoting, put),
            Self::Raw(id) => {
                for &unit in strings.get(id).ok_or(Fault::InvalidState)? {
                    put(unit)?;
                }
                return Ok(());
            }
        };
        for &byte in bytes {
            put(u16::from(byte))?;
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

impl Part {
    pub fn write<E>(
        self,
        gap: &[u16],
        strings: Strings<'_>,
        quoting: JsonQuoting,
        mut put: impl FnMut(u16) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        if self.comma {
            put(u16::from(b','))?;
        }
        let separate = if let Content::Close { populated, .. } = self.content {
            populated
        } else {
            self.depth != 0
        };
        if separate && !gap.is_empty() {
            put(u16::from(b'\n'))?;
            for _ in 0..self.depth {
                for &unit in gap {
                    put(unit)?;
                }
            }
        }
        if let Some(key) = self.key {
            key.quote(strings, quoting, &mut put)?;
            put(u16::from(b':'))?;
            if !gap.is_empty() {
                put(u16::from(b' '))?;
            }
        }
        match self.content {
            Content::Scalar(value) => value.write(strings, quoting, put),
            Content::Open(frame) => put(u16::from(if frame.array() { b'[' } else { b'{' })),
            Content::Close { array, .. } => put(u16::from(if array { b']' } else { b'}' })),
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
