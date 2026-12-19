//! Metered match storage shared by search, replacement and splitting.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::pin::pin;

use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Stop, live};
use jillclimb_regexp::Pattern;
use jillclimb_regexp_host::{PatternAccess, fault};
use jillclimb_regexp_match::{Expansion, Matcher, Outcome, Progress, Work, advance_in};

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

/// Reusable scratch owns its charge until its buffer is destroyed. Every host
/// view must expose exactly the extent accepted at the last growth.
pub struct MatchStack<'a, B> {
    slots: Slots<B>,
    guard: Reservation<'a>,
}

impl<'a, B> MatchStack<'a, B>
where
    B: AsRef<[MatchFrame]> + AsMut<[MatchFrame]> + Send,
{
    pub fn new<H>(host: &H, budget: &'a mut Budget) -> Result<Self, Fault<H::MatchError>>
    where
        H: MatchAccess<MatchBuffer = B>,
    {
        Ok(Self {
            slots: Slots {
                first: Storage::empty(),
                second: Storage::empty(),
                flipped: false,
            },
            guard: budget
                .reserve_live(host, live::MemoryBytes, 0)
                .map_err(Stop::fault)?,
        })
    }

    pub fn budget(&mut self) -> &mut Budget {
        &mut self.guard
    }

    pub const fn storage_bytes(&self) -> usize {
        self.guard.storage_bytes()
    }

    pub fn frames(
        &mut self,
        host: &impl Cancellation,
    ) -> Result<(&mut [MatchFrame], &mut Budget), Fault<Infallible>> {
        let (storage, _, _) = self.slots.split();
        let frames = storage.write_reserved(host, &mut self.guard)?;
        Ok((frames, &mut self.guard))
    }

    /// A successful match borrows the saved captures until the next search.
    pub async fn run<H>(
        &mut self,
        host: &H,
        input: &[u16],
        pattern: Pattern<'_>,
        index: usize,
    ) -> Result<(Option<Match<'_>>, &mut Budget), Fault<H::MatchError>>
    where
        H: MatchAccess<MatchBuffer = B>,
    {
        let mut matcher = Matcher::new(pattern, input, index);
        let mut loan = SearchLoan {
            stack: Some(self),
            transfer: Transfer::Current,
        };
        loop {
            let progress = pin!(advance_in(
                &mut matcher,
                loan,
                |loan| loan.frames(host),
                Fuel(host),
                |loan| {
                    let stack = loan.finish()?;
                    let (storage, _, _) = stack.slots.split();
                    let frames = storage.read();
                    stack.guard.poll(host).map_err(Stop::fault)?;
                    Ok((frames?, &mut *stack.guard))
                },
            ))
            .await
            .map_err(fault)
            .map_err(Fault::widen)?;
            match progress {
                Progress::NeedSpace(done, expansion) => {
                    let stack = done.finish().map_err(Fault::widen)?;
                    loan = pin!(stack.grow_search(host, expansion)).await?;
                }
                Progress::NoMatch(done) => {
                    return Ok((None, done.finish().map_err(Fault::widen)?.budget()));
                }
                Progress::Matched(found, live) => return Ok((Some(found), live)),
            }
        }
    }

    /// Charge both buffers until the prefix has been transferred.
    pub async fn grow<H>(&mut self, host: &H, need: usize) -> Result<(), Fault<H::MatchError>>
    where
        H: MatchAccess<MatchBuffer = B>,
    {
        let mut loan = self.stage(host, Growth::Reserve(need)).await?;
        loan.frames(host).map_err(Fault::widen)?;
        Ok(())
    }

    /// Stage growth for a separately driven search. Its next frame loan
    /// performs the copy and lends that same writable view to the caller.
    pub async fn grow_search<H>(
        &mut self,
        host: &H,
        expansion: Expansion,
    ) -> Result<SearchLoan<'_, 'a, B>, Fault<H::MatchError>>
    where
        H: MatchAccess<MatchBuffer = B>,
    {
        self.stage(host, Growth::Continue(expansion)).await
    }

    async fn stage<H>(
        &mut self,
        host: &H,
        growth: Growth,
    ) -> Result<SearchLoan<'_, 'a, B>, Fault<H::MatchError>>
    where
        H: MatchAccess<MatchBuffer = B>,
    {
        let (old, fresh, _) = self.slots.split();
        // A forgotten search loan still owns its buffer and charge.
        if fresh.capacity() != 0 {
            return Err(Fault::InvalidState);
        }
        let guard = &mut self.guard;
        let previous = old.capacity();
        let need = match &growth {
            Growth::Reserve(need) => *need,
            Growth::Continue(expansion) => expansion.need(previous).ok_or(Fault::InvalidState)?,
        };
        if need <= previous {
            return Err(Fault::InvalidState);
        }
        let count = guard.growth::<MatchFrame, _>(previous, need, usize::MAX)?;
        pin!(guard.fuel(host, count)).await.map_err(Stop::fault)?;
        let (buffer, live) = pin!(guard.storage(host, count, || {
            host.match_provider().regexp_match(count)
        }))
        .await
        .map_err(|fault| fault.map_host(Into::into))?;
        let bytes = live.storage_bytes();
        live.keep();
        let retiring = guard.storage_bytes();
        guard.reclaim_storage(bytes)?;
        *fresh = Storage::accepted(buffer, count);
        Ok(SearchLoan {
            stack: Some(self),
            transfer: Transfer::Staged {
                growth,
                bytes,
                retiring,
            },
        })
    }
}

/// Both host buffers stay at fixed addresses during transfer, even for
/// inline storage. Dropping an unused or failed loan discards only the spare.
#[must_use]
pub struct SearchLoan<'s, 'a, B> {
    stack: Option<&'s mut MatchStack<'a, B>>,
    transfer: Transfer,
}

impl<'s, 'a, B> SearchLoan<'s, 'a, B>
where
    B: AsRef<[MatchFrame]> + AsMut<[MatchFrame]> + Send,
{
    pub fn frames(
        &mut self,
        host: &impl Cancellation,
    ) -> Result<(&mut [MatchFrame], &mut Budget), Fault<Infallible>> {
        let stack = self.stack.as_deref_mut().ok_or(Fault::InvalidState)?;
        let transfer = core::mem::replace(&mut self.transfer, Transfer::Lent);
        let (growth, bytes, retiring) = match transfer {
            Transfer::Current => return stack.frames(host),
            Transfer::Staged {
                growth,
                bytes,
                retiring,
            } => (growth, bytes, retiring),
            Transfer::Lent | Transfer::Copying(_) => {
                self.transfer = transfer;
                return Err(Fault::InvalidState);
            }
        };
        self.transfer = Transfer::Copying(bytes);
        let (old, fresh, flipped) = stack.slots.split();
        let guard = &mut stack.guard;
        let source = old.read();
        guard.poll(host).map_err(Stop::fault)?;
        let reserve = matches!(growth, Growth::Reserve(_));
        let source = match growth {
            Growth::Reserve(_) => source?,
            Growth::Continue(expansion) => expansion.source(source?).ok_or(Fault::InvalidState)?,
        };
        let target = if source.is_empty() && reserve {
            &mut []
        } else {
            let target = fresh.write_reserved(host, guard)?;
            jillclimb_heap_storage::copy(host, guard, source, target)?;
            target
        };
        guard.poll(host).map_err(Stop::fault)?;
        self.transfer = Transfer::Lent;
        *flipped = !*flipped;
        {
            let _refund = RetiredCharge {
                guard,
                bytes: retiring,
            };
            drop(core::mem::replace(old, Storage::empty()));
        }
        guard.poll(host).map_err(Stop::fault)?;
        Ok((target, guard))
    }

    fn finish(mut self) -> Result<&'s mut MatchStack<'a, B>, Fault<Infallible>> {
        if !matches!(self.transfer, Transfer::Lent) {
            return Err(Fault::InvalidState);
        }
        self.stack.take().ok_or(Fault::InvalidState)
    }
}

impl<B> Drop for SearchLoan<'_, '_, B> {
    fn drop(&mut self) {
        let bytes = match self.transfer {
            Transfer::Staged { bytes, .. } | Transfer::Copying(bytes) => bytes,
            Transfer::Lent | Transfer::Current => return,
        };
        if let Some(stack) = self.stack.take() {
            let _refund = RetiredCharge {
                guard: &mut stack.guard,
                bytes,
            };
            let (_, fresh, _) = stack.slots.split();
            drop(core::mem::replace(fresh, Storage::empty()));
        }
    }
}

struct Slots<B> {
    first: Storage<B>,
    second: Storage<B>,
    flipped: bool,
}

impl<B> Slots<B> {
    const fn split(&mut self) -> (&mut Storage<B>, &mut Storage<B>, &mut bool) {
        if self.flipped {
            (&mut self.second, &mut self.first, &mut self.flipped)
        } else {
            (&mut self.first, &mut self.second, &mut self.flipped)
        }
    }
}

enum Transfer {
    Current,
    Staged {
        growth: Growth,
        bytes: usize,
        retiring: usize,
    },
    Copying(usize),
    Lent,
}

enum Growth {
    Reserve(usize),
    Continue(Expansion),
}

/// Keep the old frames protected through their destructor, including unwind.
struct RetiredCharge<'s, 'a> {
    guard: &'s mut Reservation<'a>,
    bytes: usize,
}

impl Drop for RetiredCharge<'_, '_> {
    fn drop(&mut self) {
        // A failed refund stops the budget. Growth polls it after retirement.
        let _refund = self.guard.shrink::<Infallible>(self.bytes);
    }
}

struct Fuel<'a, H>(&'a H);

impl<H: Cancellation> Work<Budget> for Fuel<'_, H> {
    type Error = Fault<Infallible>;

    fn step(&self, budget: &mut Budget) -> Result<bool, Self::Error> {
        budget.try_fuel(self.0).map_err(Stop::fault)
    }

    async fn refill(&self, budget: &mut Budget) -> Result<(), Self::Error> {
        pin!(budget.admit_fuel(self.0, 1))
            .await
            .map_err(Stop::fault)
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
        .advance(frames, || Fuel(host).step(budget))
        .map_err(fault)
}
