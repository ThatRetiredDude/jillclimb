//! Metered match storage shared by search, replacement and splitting.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::pin::pin;

use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Stop};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_host::{PatternAccess, fault};
use jillclimb_regexp_match::{Matcher, Outcome};

pub use jillclimb_regexp_match::{Frame as MatchFrame, Match};

/// Scratch storage for one match.
/// Each request must expose exactly the requested capacity in both views.
pub trait MatchHost: Sync {
    type Error: Error + Send + 'static;
    type MatchBuffer: AsRef<[MatchFrame]> + AsMut<[MatchFrame]> + Send;

    fn regexp_match(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::MatchBuffer, Self::Error>> + Send;
}

/// Select match scratch independently of compilation and pattern storage.
pub trait MatchAccess: Cancellation {
    type MatchError: Error + Send + 'static;
    type MatchBuffer: AsRef<[MatchFrame]> + AsMut<[MatchFrame]> + Send;
    type Matches: MatchHost<MatchBuffer = Self::MatchBuffer, Error: Into<Self::MatchError>>;

    fn match_provider(&self) -> &Self::Matches;
}

impl<P: Cancellation + MatchHost> MatchAccess for P {
    type MatchError = P::Error;
    type MatchBuffer = P::MatchBuffer;
    type Matches = P;

    fn match_provider(&self) -> &P {
        self
    }
}

/// Guest `RegExp` operations can request both the pattern and the matcher.
pub trait RegExpAccess: MatchAccess + PatternAccess<PatternError = Self::MatchError> {}

impl<H> RegExpAccess for H where
    H: MatchAccess + PatternAccess<PatternError = <H as MatchAccess>::MatchError>
{
}

/// Reusable scratch under a single live pattern reservation. Every host
/// view must expose exactly the extent accepted at the last growth.
pub struct MatchStack<B> {
    storage: Storage<B>,
}

impl<B> MatchStack<B>
where
    B: AsRef<[MatchFrame]> + AsMut<[MatchFrame]> + Send,
{
    pub const fn empty() -> Self {
        Self {
            storage: Storage::empty(),
        }
    }

    pub fn frames(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<&mut [MatchFrame], Fault<Infallible>> {
        let frames = self.storage.write();
        budget.poll(host).map_err(Stop::fault)?;
        frames
    }

    /// A successful match borrows the saved captures until the next search.
    pub async fn run<H>(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        input: &[u16],
        pattern: Pattern<'_>,
        index: usize,
    ) -> Result<Option<Match<'_>>, Fault<H::MatchError>>
    where
        H: MatchAccess<MatchBuffer = B>,
    {
        let mut matcher = Matcher::new(pattern, input, index);
        let found = loop {
            let frames = self.frames(host, guard).map_err(Fault::widen)?;
            match resume(host, guard, &mut matcher, frames).map_err(Fault::widen)? {
                None => pin!(guard.admit_fuel(host, 1)).await.map_err(Stop::fault)?,
                Some(Outcome::NeedSpace(need)) => pin!(self.grow(host, guard, need)).await?,
                Some(Outcome::NoMatch) => return Ok(None),
                Some(Outcome::Matched(matched)) => break matched.descriptor(),
            }
        };
        let frames = self.storage.read();
        guard.poll(host).map_err(Stop::fault)?;
        Ok(Some(found.bind(frames?).ok_or(Fault::Capacity)?))
    }

    /// Charge both buffers during transfer. On a failed view or copy, the
    /// nested reservation drops with the replacement, preserving the prefix.
    pub async fn grow<H>(
        &mut self,
        host: &H,
        guard: &mut Reservation<'_>,
        need: usize,
    ) -> Result<(), Fault<H::MatchError>>
    where
        H: MatchAccess<MatchBuffer = B>,
    {
        let growth = self.plan(guard, need).map_err(Fault::widen)?;
        pin!(guard.fuel(host, growth.count))
            .await
            .map_err(Stop::fault)?;
        let (buffer, mut live) = pin!(guard.storage(host, growth.count, || {
            host.match_provider().regexp_match(growth.count)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))?;
        let mut fresh = Storage::accepted(buffer, growth.count);
        let bytes = self
            .prepare(host, &mut live, &mut fresh)
            .map_err(Fault::widen)?;
        live.keep();
        growth
            .commit(host, guard, &mut self.storage, fresh, bytes)
            .map_err(Fault::widen)
    }

    fn plan(&self, guard: &mut Reservation<'_>, need: usize) -> Result<Growth, Fault<Infallible>> {
        let previous = self.storage.capacity();
        let old_bytes = previous
            .checked_mul(size_of::<MatchFrame>())
            .ok_or(Fault::Overflow)?;
        if need <= previous || guard.storage_bytes().ok_or(Fault::InvalidState)? < old_bytes {
            return Err(Fault::InvalidState);
        }
        let count = guard.growth::<MatchFrame, _>(previous, need, usize::MAX)?;
        Ok(Growth { count, old_bytes })
    }

    fn prepare(
        &self,
        cancel: &impl Cancellation,
        live: &mut Reservation<'_>,
        fresh: &mut Storage<B>,
    ) -> Result<usize, Fault<Infallible>> {
        if self.storage.capacity() != 0 {
            let source = self.storage.read();
            live.poll(cancel).map_err(Stop::fault)?;
            let source = source?;
            let target = fresh.write();
            live.poll(cancel).map_err(Stop::fault)?;
            jillclimb_heap_storage::copy(cancel, live, source, target?)?;
        }
        live.poll(cancel).map_err(Stop::fault)?;
        live.storage_bytes().ok_or(Fault::InvalidState)
    }
}

/// Frame count admitted for this request and charge retired at publication.
struct Growth {
    count: usize,
    old_bytes: usize,
}

impl Growth {
    fn commit<B>(
        self,
        cancel: &impl Cancellation,
        guard: &mut Reservation<'_>,
        current: &mut Storage<B>,
        fresh: Storage<B>,
        bytes: usize,
    ) -> Result<(), Fault<Infallible>> {
        guard.reclaim_storage(bytes)?;
        *current = fresh;
        guard.shrink(self.old_bytes)?;
        // Destruction of the old view can request cancellation.
        guard.poll(cancel).map_err(Stop::fault)
    }
}

/// A matcher step can stop for fuel or cancellation. Only a later
/// growth request can produce a provider error.
pub fn resume<'a>(
    host: &impl Cancellation,
    budget: &mut Budget,
    matcher: &mut Matcher<'_>,
    frames: &'a mut [MatchFrame],
) -> Result<Option<Outcome<'a>>, Fault<Infallible>> {
    matcher
        .advance(frames, || budget.try_fuel(host).map_err(Stop::fault))
        .map_err(fault)
}
