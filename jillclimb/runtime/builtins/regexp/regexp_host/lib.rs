//! Storage used by both pattern literals and the `RegExp` constructor.

#![no_std]

use core::convert::Infallible;
use core::error;
use core::future::Future;
use core::num::NonZeroUsize;
use core::pin::pin;

use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Stop};
use jillclimb_regexp::{Error, Flags, capacity};
use jillclimb_regexp_text::Cursor;
use jillclimb_utf16::SourceText;

pub use jillclimb_regexp::Slot as PatternSlot;

/// Pattern records and temporary nesting frames. The two views must expose
/// the same initialized slots. Dropping the buffer releases the reservation.
pub trait PatternHost: Sync {
    type Error: error::Error + Send + 'static;
    type PatternBuffer: AsRef<[PatternSlot]> + AsMut<[PatternSlot]> + Send;

    fn regexp_pattern(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::PatternBuffer, Self::Error>> + Send;
}

/// Select the pattern storage for an operation. Cancellation belongs to
/// the caller and is independent of the selected storage provider.
pub trait PatternAccess: Cancellation {
    type PatternError: error::Error + Send + 'static;
    type Patterns: PatternHost<Error: Into<Self::PatternError>>;

    fn pattern_provider(&self) -> &Self::Patterns;
}

impl<P: Cancellation + PatternHost> PatternAccess for P {
    type PatternError = P::Error;
    type Patterns = P;

    fn pattern_provider(&self) -> &P {
        self
    }
}

pub type PatternBuffer<H> = <<H as PatternAccess>::Patterns as PatternHost>::PatternBuffer;

/// Number of scratch slots required for a pattern. Selecting the largest
/// extent lets a single reservation serve all the literals in a program.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PatternExtent(NonZeroUsize);

impl PatternExtent {
    /// Count UTF-16 code units or use the UTF-8 byte length as an upper bound.
    /// Even an empty pattern needs one slot.
    pub fn for_units(units: usize) -> Result<Self, Fault<Infallible>> {
        let slots = capacity(units)
            .and_then(NonZeroUsize::new)
            .ok_or(Fault::Overflow)?;
        Ok(Self(slots))
    }

    pub fn for_literal<'s>(
        text: impl Into<SourceText<'s>>,
        step: impl FnMut() -> Result<(), Stop>,
    ) -> Result<Self, Fault<Infallible>> {
        let text = text.into();
        Self::measure(text.spelling.len(), Cursor::literal(text), step)
    }

    pub fn for_encoded(
        pattern: &[u8],
        flags: &[u8],
        step: impl FnMut() -> Result<(), Stop>,
    ) -> Result<Self, Fault<Infallible>> {
        Self::measure(
            pattern.as_chunks::<2>().0.len(),
            Cursor::encoded(pattern, flags),
            step,
        )
    }

    pub fn for_pattern(
        units: &[u16],
        flags: Flags,
        step: impl FnMut() -> Result<(), Stop>,
    ) -> Result<Self, Fault<Infallible>> {
        Self::measure(units.len(), Some((Cursor::pattern(units), flags)), step)
    }

    // In Unicode mode an unquoted \u{ consumes its leading zeroes as
    // part of a single character escape, or fails syntax. Retaining one
    // zero leaves the same slot bound even for a name or class string.
    // The parser still reads and charges the complete original spelling.
    fn measure(
        mut units: usize,
        source: Option<(Cursor<'_>, Flags)>,
        mut step: impl FnMut() -> Result<(), Stop>,
    ) -> Result<Self, Fault<Infallible>> {
        if let Some((mut cursor, flags)) = source
            && flags.full_unicode()
        {
            while !cursor.done() {
                step().map_err(Stop::fault)?;
                if !cursor.eat(b'\\') || !cursor.eat(b'u') {
                    // Skip both characters of a quoted backslash.
                    cursor.advance();
                    continue;
                }
                if cursor.eat(b'{') && cursor.eat(b'0') {
                    while cursor.eat(b'0') {
                        step().map_err(Stop::fault)?;
                        units = units.checked_sub(1).ok_or(Fault::Overflow)?;
                    }
                }
            }
        }
        Self::for_units(units)
    }

    pub const fn slots(self) -> usize {
        self.0.get()
    }

    /// Select and call the provider only after both memory and host-operation
    /// admission. The caller charges work.
    pub async fn reserve<'a, H>(
        self,
        host: &H,
        budget: &'a mut Budget,
    ) -> Result<PatternStorage<'a, PatternBuffer<H>>, Fault<H::PatternError>>
    where
        H: PatternAccess,
    {
        let count = self.slots();
        let (buffer, guard) = pin!(budget.storage(host, count, || {
            host.pattern_provider().regexp_pattern(count)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))?;
        Ok(PatternStorage {
            buffer,
            extent: self,
            guard,
        })
    }
}

/// A successful reservation authenticates only the initial views. Keep the
/// provider opaque and drop it before releasing its memory charge.
#[derive(Debug)]
pub struct PatternStorage<'a, B> {
    buffer: B,
    extent: PatternExtent,
    guard: Reservation<'a>,
}

impl<'a, B: AsMut<[PatternSlot]>> PatternStorage<'a, B> {
    /// Poll after borrowing from the host, before reporting any mismatch.
    pub fn view(
        &mut self,
        host: &impl Cancellation,
    ) -> Result<(&mut [PatternSlot], &mut Budget), Fault<Infallible>> {
        let slots = self.buffer.as_mut();
        self.guard.poll(host).map_err(Stop::fault)?;
        if slots.len() != self.extent.slots() {
            return Err(Fault::Capacity);
        }
        Ok((slots, &mut self.guard))
    }

    /// Release host storage before polling for cancellation from its destructor.
    pub fn release(self) -> Reservation<'a> {
        drop(self.buffer);
        self.guard
    }
}

/// Project errors after checking pattern syntax at the caller boundary.
pub fn fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Work(fault) => fault,
        Error::Syntax(_) | Error::InvalidState => Fault::InvalidState,
        Error::Capacity => Fault::Capacity,
        Error::Overflow => Fault::Overflow,
        Error::Unsupported => Fault::Unsupported,
    }
}
