//! `ArrayBuffer` and view internal slots. The heap owns the bytes and buffer identity.
//! Take a fresh buffer witness after any call into guest code, including coercions.

#![no_std]

use core::fmt;
use core::ops::Range;

use jillclimb_binary::ElementType;
use jillclimb_policy::Host;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};

// ToIndex and CreateByteDataBlock impose this limit independently of quotas.
const MAX_BYTE_LENGTH: usize = 9_007_199_254_740_991;

// Stable tags independent of Rust's enum representation.
const ELEMENTS: [ElementType; 12] = [
    ElementType::Int8,
    ElementType::Uint8,
    ElementType::Uint8Clamped,
    ElementType::Int16,
    ElementType::Uint16,
    ElementType::Int32,
    ElementType::Uint32,
    ElementType::Float16,
    ElementType::Float32,
    ElementType::Float64,
    ElementType::BigInt64,
    ElementType::BigUint64,
];

/// A buffer witness and its growth policy. Transitions prepare new metadata.
/// Publish it only after the backing storage operation succeeds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Buffer {
    length: usize,
    maximum: Option<usize>,
    kind: Kind,
}

impl Buffer {
    pub fn new(byte_length: usize, max_byte_length: Option<usize>) -> Result<Self, Error> {
        let limit = max_byte_length.unwrap_or(byte_length);
        if byte_length > limit || limit > MAX_BYTE_LENGTH {
            return Err(Error::InvalidLength);
        }
        Ok(Self {
            length: byte_length,
            maximum: max_byte_length,
            kind: Kind::Ordinary,
        })
    }

    pub fn shared(byte_length: usize, max_byte_length: Option<usize>) -> Result<Self, Error> {
        Ok(Self {
            kind: Kind::Shared,
            ..Self::new(byte_length, max_byte_length)?
        })
    }

    /// Immutable data is always ordinary, attached, and fixed length.
    pub fn immutable(byte_length: usize) -> Result<Self, Error> {
        Ok(Self {
            kind: Kind::Immutable,
            ..Self::new(byte_length, None)?
        })
    }

    /// An embedding service owns the detach key of this fixed local block.
    pub const fn protected(self) -> Result<Self, Error> {
        if !self.is_fixed_length() || !matches!(self.kind, Kind::Ordinary | Kind::Protected) {
            return Err(Error::WrongKind);
        }
        Ok(Self {
            kind: Kind::Protected,
            ..self
        })
    }

    /// Only a protected mirror can be detached by its owning service.
    pub const fn detached_mirror(self) -> Result<Self, Error> {
        if !self.is_protected() {
            return Err(Error::WrongKind);
        }
        Ok(Self {
            kind: Kind::Detached,
            ..self
        })
    }

    pub const fn is_protected(self) -> bool {
        matches!(self.kind, Kind::Protected)
    }

    pub const fn is_immutable(self) -> bool {
        matches!(self.kind, Kind::Immutable)
    }

    pub const fn is_shared(self) -> bool {
        matches!(self.kind, Kind::Shared)
    }

    pub const fn is_detached(self) -> bool {
        matches!(self.kind, Kind::Detached)
    }

    pub const fn is_fixed_length(self) -> bool {
        self.maximum.is_none()
    }

    pub const fn byte_length(self) -> usize {
        if self.is_detached() { 0 } else { self.length }
    }

    pub const fn max_byte_length(self) -> usize {
        if self.is_detached() {
            return 0;
        }
        match self.maximum {
            Some(maximum) => maximum,
            None => self.length,
        }
    }

    pub fn resized(self, byte_length: usize) -> Result<Self, Error> {
        if self.is_fixed_length() {
            return Err(Error::FixedLength);
        }
        self.require_ordinary()?;
        Self::new(byte_length, self.maximum)
    }

    pub fn grown(self, byte_length: usize) -> Result<Self, Error> {
        if self.is_fixed_length() {
            return Err(Error::FixedLength);
        }
        if !self.is_shared() {
            return Err(Error::WrongKind);
        }
        if byte_length < self.length {
            return Err(Error::InvalidLength);
        }
        Self::shared(byte_length, self.maximum)
    }

    pub fn transferred(self, byte_length: Option<usize>, mode: Transfer) -> Result<Self, Error> {
        self.require_ordinary()?;
        let length = byte_length.unwrap_or(self.length);
        match mode {
            Transfer::Preserve => Self::new(length, self.maximum),
            Transfer::Fixed => Self::new(length, None),
            Transfer::Immutable => Self::immutable(length),
        }
    }

    pub const fn detached(self) -> Result<Self, Error> {
        if self.is_shared() || self.is_immutable() || self.is_protected() {
            return Err(Error::WrongKind);
        }
        Ok(Self {
            kind: Kind::Detached,
            ..self
        })
    }

    /// The pre-detach length is needed to validate surviving views.
    pub fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.named_u8(
            "buffer_kind",
            match self.kind {
                Kind::Ordinary => 0,
                Kind::Shared => 1,
                Kind::Detached => 2,
                Kind::Immutable => 3,
                Kind::Protected => 4,
            },
        )?;
        out.named_size("byte_length", self.length)?;
        out.named_flag("has_maximum", self.maximum.is_some())?;
        if let Some(maximum) = self.maximum {
            out.named_size("maximum", maximum)?;
        }
        Ok(())
    }

    pub const MIN_SNAPSHOT_BYTES: usize = 10;

    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let kind = match input.named_u8("buffer_kind")? {
            0 => Kind::Ordinary,
            1 => Kind::Shared,
            2 => Kind::Detached,
            3 => Kind::Immutable,
            4 => Kind::Protected,
            _ => return Err(SnapshotError::Invalid),
        };
        let length = input.named_size("byte_length")?;
        let maximum = if input.named_flag("has_maximum")? {
            if matches!(kind, Kind::Immutable | Kind::Protected) {
                return Err(SnapshotError::Invalid);
            }
            Some(input.named_size("maximum")?)
        } else {
            None
        };
        let mut shape = Self::new(length, maximum).map_err(|_| SnapshotError::Invalid)?;
        shape.kind = kind;
        Ok(shape)
    }

    const fn require_ordinary(self) -> Result<(), Error> {
        match self.kind {
            Kind::Ordinary => Ok(()),
            Kind::Detached => Err(Error::Detached),
            Kind::Shared | Kind::Immutable | Kind::Protected => Err(Error::WrongKind),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Ordinary,
    Shared,
    Detached,
    Immutable,
    Protected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transfer {
    Preserve,
    Fixed,
    Immutable,
}

/// A typed view with an aligned offset and a fixed or tracking length.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TypedArray {
    element: ElementType,
    view: DataView,
}

impl TypedArray {
    pub fn new(
        element: ElementType,
        buffer: Buffer,
        byte_offset: usize,
        length: Option<usize>,
    ) -> Result<Self, Error> {
        let size = element.size();
        if !byte_offset.is_multiple_of(size) {
            return Err(Error::Misaligned);
        }
        if buffer.is_detached() {
            return Err(Error::Detached);
        }
        let byte_length = match length {
            Some(length) => Some(length.checked_mul(size).ok_or(Error::InvalidLength)?),
            None if buffer.is_fixed_length() && !buffer.length.is_multiple_of(size) => {
                return Err(Error::Misaligned);
            }
            None => None,
        };
        let view = DataView::new(buffer, byte_offset, byte_length)?;
        Ok(Self { element, view })
    }

    pub const fn element(self) -> ElementType {
        self.element
    }

    /// `IsTypedArrayFixedLength` also depends on whether the buffer can shrink.
    pub const fn is_fixed_length(self, buffer: Buffer) -> bool {
        self.view.end.is_some() && (buffer.is_fixed_length() || buffer.is_shared())
    }

    /// Use the captured length and the stored byte offset. Argument
    /// conversions may have shrunk or detached the buffer since capture.
    pub fn subarray_arguments(
        self,
        source_length: usize,
        start: usize,
        end: Option<usize>,
    ) -> Result<(usize, Option<usize>), Error> {
        let offset = start
            .checked_mul(self.element.size())
            .and_then(|n| n.checked_add(self.view.offset))
            .ok_or(Error::InvalidOffset)?;
        let length = match end {
            None if self.view.end.is_none() => None,
            None => Some(source_length.saturating_sub(start)),
            Some(end) => Some(end.saturating_sub(start)),
        };
        Ok((offset, length))
    }

    /// Return only complete elements, including when the buffer ends mid-element.
    pub fn bounds(self, buffer: Buffer) -> Result<Range<usize>, Error> {
        let mut range = self.view.bounds(buffer)?;
        let trailing = range
            .end
            .checked_rem(self.element.size())
            .ok_or(Error::InvalidLength)?;
        range.end = range
            .end
            .checked_sub(trailing)
            .ok_or(Error::InvalidLength)?;
        Ok(range)
    }

    pub fn length(self, buffer: Buffer) -> usize {
        let Ok(range) = self.bounds(buffer) else {
            return 0;
        };
        range.len().checked_div(self.element.size()).unwrap_or(0)
    }

    /// Look up a non-negative integral index. Property lookup rejects -0 first.
    pub fn index(self, buffer: Buffer, index: usize) -> Option<Range<usize>> {
        let byte_index = index.checked_mul(self.element.size())?;
        self.view.access(buffer, byte_index, self.element).ok()
    }

    pub fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        let tag = ELEMENTS
            .iter()
            .position(|&element| element == self.element)
            .ok_or(SnapshotError::Invalid)?;
        out.named_u8(
            "element_type",
            u8::try_from(tag).map_err(|_| SnapshotError::Invalid)?,
        )?;
        self.view.write_snapshot(out)
    }

    /// Check the layout now and call `valid_for` once the heap resolves
    /// the identity of the backing buffer.
    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let tag = usize::from(input.named_u8("element_type")?);
        let element = *ELEMENTS.get(tag).ok_or(SnapshotError::Invalid)?;
        let view = DataView::read_snapshot(input)?;
        if !view.offset.is_multiple_of(element.size())
            || view
                .end
                .is_some_and(|end| !end.is_multiple_of(element.size()))
        {
            return Err(SnapshotError::Invalid);
        }
        Ok(Self { element, view })
    }

    pub fn valid_for(self, buffer: Buffer) -> bool {
        self.view.valid_for(buffer)
    }
}

/// A byte range in an `ArrayBuffer`. An absent end tracks the buffer length.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DataView {
    offset: usize,
    end: Option<usize>,
}

impl DataView {
    pub fn new(
        buffer: Buffer,
        byte_offset: usize,
        byte_length: Option<usize>,
    ) -> Result<Self, Error> {
        if buffer.is_detached() {
            return Err(Error::Detached);
        }
        if byte_offset > buffer.length {
            return Err(Error::InvalidOffset);
        }
        let end = match byte_length {
            Some(length) => {
                let end = byte_offset
                    .checked_add(length)
                    .ok_or(Error::InvalidLength)?;
                if end > buffer.length {
                    return Err(Error::InvalidLength);
                }
                Some(end)
            }
            None if buffer.is_fixed_length() => Some(buffer.length),
            None => None,
        };
        Ok(Self {
            offset: byte_offset,
            end,
        })
    }

    pub fn bounds(self, buffer: Buffer) -> Result<Range<usize>, Error> {
        if buffer.is_detached() {
            return Err(Error::Detached);
        }
        let end = self.end.unwrap_or(buffer.length);
        if self.offset > buffer.length || end > buffer.length {
            return Err(Error::ViewOutOfBounds);
        }
        Ok(self.offset..end)
    }

    /// `GetViewValue` and `SetViewValue` check the whole view before the requested index.
    pub fn access(
        self,
        buffer: Buffer,
        byte_index: usize,
        element: ElementType,
    ) -> Result<Range<usize>, Error> {
        let bounds = self.bounds(buffer)?;
        let start = bounds
            .start
            .checked_add(byte_index)
            .ok_or(Error::InvalidIndex)?;
        let end = start
            .checked_add(element.size())
            .ok_or(Error::InvalidIndex)?;
        if end > bounds.end {
            return Err(Error::InvalidIndex);
        }
        Ok(start..end)
    }

    pub fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        out.named_size("byte_offset", self.offset)?;
        out.named_flag("has_end", self.end.is_some())?;
        if let Some(end) = self.end {
            out.named_size("byte_end", end)?;
        }
        Ok(())
    }

    /// The heap must also call `valid_for` on the resolved buffer.
    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let offset = input.named_size("byte_offset")?;
        let end = if input.named_flag("has_end")? {
            Some(input.named_size("byte_end")?)
        } else {
            None
        };
        if offset > MAX_BYTE_LENGTH || end.is_some_and(|end| end < offset || end > MAX_BYTE_LENGTH)
        {
            return Err(SnapshotError::Invalid);
        }
        Ok(Self { offset, end })
    }

    /// A resizable buffer may have shrunk since view creation. Shared
    /// buffers can only grow, so their current length bounds every view.
    pub fn valid_for(self, buffer: Buffer) -> bool {
        if buffer.is_fixed_length() && self.end.is_none() {
            return false;
        }
        let limit = if buffer.is_shared() {
            buffer.length
        } else {
            buffer.maximum.unwrap_or(buffer.length)
        };
        self.end.unwrap_or(self.offset) <= limit
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Detached,
    ViewOutOfBounds,
    FixedLength,
    WrongKind,
    InvalidLength,
    InvalidOffset,
    Misaligned,
    InvalidIndex,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Detached => "detached ArrayBuffer",
            Self::ViewOutOfBounds => "view exceeds the current buffer",
            Self::FixedLength => "buffer has a fixed length",
            Self::WrongKind => "incompatible buffer kind",
            Self::InvalidLength => "invalid buffer or view length",
            Self::InvalidOffset => "invalid view offset",
            Self::Misaligned => "misaligned typed array",
            Self::InvalidIndex => "index exceeds the view",
        })
    }
}

impl core::error::Error for Error {}
