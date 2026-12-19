//! Match scratch without any object, pattern or execution service.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::future::{pending, poll_fn};
use std::io;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, PumpError, Request, Resource};
use jillclimb_regexp::{Flags, Slot, capacity, parse};
use jillclimb_regexp_stack::{MatchAccess, MatchFrame, MatchHost, MatchStack};

#[derive(Default)]
struct Signals {
    provider: Frames,
    selections: AtomicUsize,
}

impl Cancellation for Signals {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl MatchAccess for Signals {
    type MatchError = io::Error;
    type MatchBuffer = Vec<MatchFrame>;
    type Matches = Frames;

    fn match_provider(&self) -> &Frames {
        self.selections.fetch_add(1, Relaxed);
        &self.provider
    }
}

#[derive(Default)]
enum Frames {
    #[default]
    Exact,
    Refused,
    Pending,
    Short,
}

impl MatchHost for Frames {
    type Error = io::Error;
    type MatchBuffer = Vec<MatchFrame>;

    async fn regexp_match(&self, slots: usize) -> io::Result<Vec<MatchFrame>> {
        let len = match self {
            Self::Exact => slots,
            Self::Refused => return Err(io::ErrorKind::PermissionDenied.into()),
            Self::Short => slots - 1,
            Self::Pending => pending().await,
        };
        let mut frames = Vec::new();
        frames.try_reserve_exact(len).map_err(io::Error::other)?;
        frames.resize(len, MatchFrame::default());
        Ok(frames)
    }
}

struct Reset(Vec<MatchFrame>, Arc<AtomicUsize>);

impl AsRef<[MatchFrame]> for Reset {
    fn as_ref(&self) -> &[MatchFrame] {
        &self.0
    }
}
impl AsMut<[MatchFrame]> for Reset {
    fn as_mut(&mut self) -> &mut [MatchFrame] {
        if self.1.load(Relaxed) != 0 {
            self.0[0] = MatchFrame::default();
        }
        &mut self.0
    }
}
#[derive(Default)]
struct Refill(Arc<AtomicUsize>);
impl Cancellation for Refill {
    fn is_cancelled(&self) -> bool {
        false
    }
    async fn credit(&self, _: Request) -> Result<NonZeroUsize, PumpError> {
        self.0.fetch_add(1, Relaxed);
        let mut park = true;
        poll_fn(|cx| {
            if std::mem::take(&mut park) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Ok(NonZeroUsize::MIN))
            }
        })
        .await
    }
}
impl MatchHost for Refill {
    type Error = io::Error;
    type MatchBuffer = Reset;
    async fn regexp_match(&self, count: usize) -> io::Result<Reset> {
        Ok(Reset(
            Frames::Exact.regexp_match(count).await?,
            Arc::clone(&self.0),
        ))
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future + Send,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected pending request")
    };
    value
}

/// Check admission before selection, including the exact one-frame boundary.
/// An invalid or unnecessary growth must leave the reservation untouched.
#[test]
fn admission() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (resource, needed) in [
            (Resource::Fuel, 1),
            (Resource::MemoryBytes, size_of::<MatchFrame>()),
        ] {
            for limit in [0, needed - 1, needed] {
                let host = Signals::default();
                let mut policy = policy.clone();
                policy.set(resource, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                {
                    let mut stack = MatchStack::new(&host, &mut budget).unwrap();
                    assert!(matches!(
                        ready(stack.grow(&host, 0)),
                        Err(Fault::InvalidState)
                    ));
                    assert_eq!(stack.budget().used(Resource::Fuel), 0);
                    let result = ready(stack.grow(&host, 1));
                    if limit == needed {
                        result.unwrap();
                        assert_eq!(host.selections.load(Relaxed), 1);
                        assert_eq!(stack.storage_bytes(), size_of::<MatchFrame>());
                    } else {
                        assert!(matches!(result, Err(Fault::Exhausted(r)) if r == resource));
                        assert_eq!(host.selections.load(Relaxed), 0);
                        assert_eq!(stack.storage_bytes(), 0);
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// A failed or dropped replacement leaves the original captures and live
/// charge intact. The retry copies that prefix without refunding spent fuel.
#[test]
fn failed_growth_preserves_captures() {
    let source: Vec<_> = "(a+)(b)?".encode_utf16().collect();
    let input: Vec<_> = "xaaaab".encode_utf16().collect();
    let mut slots = vec![Slot::default(); capacity(source.len()).unwrap()];
    let pattern = parse(&source, Flags::default(), &mut slots, || {
        Ok::<_, Infallible>(())
    })
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Signals::default();
        let mut budget = Budget::new(&policy);
        {
            let mut stack = MatchStack::new(&host, &mut budget).unwrap();
            let found = ready(stack.run(&host, &input, pattern, 0))
                .unwrap()
                .0
                .unwrap();
            assert_eq!(found.capture(0).unwrap(), Some(1..6));
            assert_eq!(found.capture(1).unwrap(), Some(1..5));
            assert_eq!(found.capture(2).unwrap(), Some(5..6));
            let frames = stack.frames(&host).unwrap().0;
            let len = frames.len();
            let saved = format!("{frames:?}");
            let bytes = size_of_val(frames);
            let fuel = stack.budget().used(Resource::Fuel);
            for mode in [Frames::Refused, Frames::Short, Frames::Pending] {
                host.provider = mode;
                {
                    let future = pin!(stack.grow(&host, len + 1));
                    let result = future.poll(&mut Context::from_waker(Waker::noop()));
                    match host.provider {
                        Frames::Refused => assert!(
                            matches!(result, Poll::Ready(Err(Fault::Host(e))) if e.kind() == io::ErrorKind::PermissionDenied)
                        ),
                        Frames::Short => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                        }
                        Frames::Pending => assert!(result.is_pending()),
                        Frames::Exact => unreachable!(),
                    }
                }
                assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
                assert_eq!(stack.storage_bytes(), bytes);

                assert_eq!(stack.frames(&host).unwrap().0.len(), len);
            }
            host.provider = Frames::Exact;
            ready(stack.grow(&host, len + 1)).unwrap();
            assert_eq!(stack.budget().used(Resource::MemoryBytes), 2 * bytes);
            assert_eq!(stack.budget().used(Resource::Fuel), fuel + 9 * len);
            let prefix = &stack.frames(&host).unwrap().0[..len];
            assert_eq!(format!("{prefix:?}"), saved);
            assert!(
                ready(stack.run(&host, &[], pattern, 0))
                    .unwrap()
                    .0
                    .is_none()
            );
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

// Matching "ab" fills four frames before the second capture needs space.
fn growth_pattern(slots: &mut Vec<Slot>) -> jillclimb_regexp::Pattern<'_> {
    let source: Vec<_> = "(a)(b|c)+".encode_utf16().collect();
    slots.resize(capacity(source.len()).unwrap(), Slot::default());
    parse(&source, Flags::default(), slots, || Ok::<_, Infallible>(())).unwrap()
}

/// A host can lend a second equally long prefix at completion or growth.
/// Its empty groups must not be paired with the successful whole-match span.
#[test]
fn captures_keep_the_matched_view() {
    const REPLACEMENT: usize = 8;
    struct Host(usize);
    struct Storage {
        slots: Vec<MatchFrame>,
        stale: Option<std::sync::OnceLock<Vec<MatchFrame>>>,
        writes: usize,
    }

    impl AsRef<[MatchFrame]> for Storage {
        fn as_ref(&self) -> &[MatchFrame] {
            if self.writes >= 2
                && let Some(stale) = &self.stale
            {
                stale.get_or_init(|| {
                    let mut slots = self.slots.clone();
                    slots[0] = MatchFrame::default();
                    slots
                })
            } else {
                &self.slots
            }
        }
    }

    impl AsMut<[MatchFrame]> for Storage {
        fn as_mut(&mut self) -> &mut [MatchFrame] {
            self.writes += 1;
            if self.writes == 3 && self.slots.len() == REPLACEMENT {
                self.slots[0] = MatchFrame::default();
            }
            if self.writes > 2
                && let Some(stale) = &mut self.stale
            {
                stale.get_mut().unwrap()
            } else {
                &mut self.slots
            }
        }
    }

    impl Cancellation for Host {
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    impl MatchHost for Host {
        type Error = io::Error;
        type MatchBuffer = Storage;

        async fn regexp_match(&self, count: usize) -> io::Result<Storage> {
            let slots = Frames::Exact.regexp_match(count).await?;
            Ok(Storage {
                stale: (count == self.0).then(std::sync::OnceLock::new),
                slots,
                writes: 0,
            })
        }
    }

    let mut slots = Vec::new();
    let pattern = growth_pattern(&mut slots);
    // A third writable loan on the copied prefix can erase a capture.
    {
        let host = Host(0);
        let subject = [u16::from(b'a'), u16::from(b'b')];
        let mut budget = Budget::new(&Policy::permissive());
        let mut stack = MatchStack::new(&host, &mut budget).unwrap();
        ready(stack.grow(&host, 4)).unwrap();
        let found = ready(stack.run(&host, &subject, pattern, 0))
            .unwrap()
            .0
            .unwrap();
        assert_eq!(found.capture(1).unwrap(), Some(0..1));
    }
    // Abandoning a staged copy leaves the stack and original charge
    // usable. A resumed direct pass receives the only writable target loan.
    {
        use jillclimb_regexp_match::{Matcher, Outcome};

        let host = Host(0);
        let subject = [u16::from(b'a'), u16::from(b'b')];
        let mut budget = Budget::new(&Policy::permissive());
        let mut stack = MatchStack::new(&host, &mut budget).unwrap();
        ready(stack.grow(&host, 4)).unwrap();
        let original = stack.storage_bytes();
        let mut matcher = Matcher::new(pattern, &subject, 0);
        let (frames, live) = stack.frames(&host).unwrap();
        let Some(Outcome::NeedSpace(expansion)) =
            matcher.advance(frames, || live.try_fuel(&host)).unwrap()
        else {
            panic!("expected growth after capture")
        };
        drop(ready(stack.grow_search(&host, expansion)).unwrap());
        assert_eq!(stack.budget().used(Resource::MemoryBytes), original);

        let mut matcher = Matcher::new(pattern, &subject, 0);
        let (frames, live) = stack.frames(&host).unwrap();
        let Some(Outcome::NeedSpace(mut next)) =
            matcher.advance(frames, || live.try_fuel(&host)).unwrap()
        else {
            panic!("expected another request")
        };
        loop {
            let mut loan = ready(stack.grow_search(&host, next)).unwrap();
            let (frames, live) = loan.frames(&host).unwrap();
            match matcher.advance(frames, || live.try_fuel(&host)).unwrap() {
                Some(Outcome::NeedSpace(expansion)) => next = expansion,
                Some(Outcome::Matched(found)) => {
                    assert_eq!(found.capture(1).unwrap(), Some(0..1));
                    assert!(matches!(loan.frames(&host), Err(Fault::InvalidState)));
                    break;
                }
                _ => panic!("expected match or growth"),
            }
        }
        drop(stack);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    // Replacement drives the matcher directly. Its growth request must
    // carry the source of completed groups through that separate pass.
    {
        use jillclimb_regexp_match::{Matcher, Outcome};

        let host = Host(4);
        let subject = [u16::from(b'a'), u16::from(b'b')];
        let mut budget = Budget::new(&Policy::permissive());
        let mut stack = MatchStack::new(&host, &mut budget).unwrap();
        ready(stack.grow(&host, host.0)).unwrap();
        let held = stack.storage_bytes();
        let mut matcher = Matcher::new(pattern, &subject, 0);
        let (frames, live) = stack.frames(&host).unwrap();
        let Some(Outcome::NeedSpace(expansion)) =
            matcher.advance(frames, || live.try_fuel(&host)).unwrap()
        else {
            panic!("expected growth after capture")
        };
        assert!(matches!(
            ready(stack.grow_search(&host, expansion))
                .unwrap()
                .frames(&host),
            Err(Fault::InvalidState)
        ));
        assert_eq!(stack.budget().used(Resource::MemoryBytes), held);
    }
    // Four frames trigger growth after capture one. The larger buffer
    // holds the whole search and triggers the terminal view check.
    // At eight frames both later views switch together on the destination.
    for (count, stale) in [(4, 4), (32, 32), (4, REPLACEMENT)] {
        let host = Host(stale);
        let mut budget = Budget::new(&Policy::permissive());
        let mut stack = MatchStack::new(&host, &mut budget).unwrap();
        ready(stack.grow(&host, count)).unwrap();
        let subject = [u16::from(b'a'), u16::from(b'b')];
        assert!(matches!(
            ready(stack.run(&host, &subject, pattern, 0)),
            Err(Fault::InvalidState)
        ));
        let spent = stack.budget().used(Resource::Fuel);
        let held = stack.storage_bytes();
        assert_eq!(held, stale * size_of::<MatchFrame>());
        assert!(spent > 0);
        assert_eq!(stack.budget().used(Resource::MemoryBytes), held);
        drop(stack);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Fuel), spent);

        let host = Signals::default();
        let mut retry = MatchStack::new(&host, &mut budget).unwrap();
        let found = ready(retry.run(&host, &subject, pattern, 0))
            .unwrap()
            .0
            .unwrap();
        assert_eq!(found.capture(1).unwrap(), Some(0..1));
    }
}

/// Fuel waits cannot reopen the capture prefix for host mutation.
#[test]
fn fuel_keeps_captures() {
    const SLOTS: usize = 32;
    let source: Vec<_> = "(a)b".encode_utf16().collect();
    let input: Vec<_> = "ab".encode_utf16().collect();
    let mut slots = vec![Slot::default(); capacity(source.len()).unwrap()];
    let pattern = parse(&source, Flags::default(), &mut slots, || {
        Ok::<_, Infallible>(())
    })
    .unwrap();
    let run = |fuel| {
        let host = Refill::default();
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        budget.start_execution();
        let mut waits = 0;
        {
            let mut stack = MatchStack::new(&host, &mut budget).unwrap();
            ready(stack.grow(&host, SLOTS)).unwrap();
            let mut search = pin!(stack.run(&host, &input, pattern, 0));
            let mut context = Context::from_waker(Waker::noop());
            let found = loop {
                if let Poll::Ready(result) = search.as_mut().poll(&mut context) {
                    break result.unwrap().0.unwrap();
                }
                waits += 1;
                assert_eq!(host.0.load(Relaxed), waits);
            };
            assert_eq!(found.capture(0).unwrap(), Some(0..2));
            assert_eq!(found.capture(1).unwrap(), Some(0..1), "fuel {fuel}");
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let spent = budget.used(Resource::Fuel);
        assert_eq!(waits, spent.saturating_sub(fuel));
        spent
    };
    let spent = run(usize::MAX);
    assert!(spent > SLOTS);
    for fuel in (SLOTS..spent).rev() {
        assert_eq!(run(fuel), spent);
    }
}

/// Moving the replacement into the stack preserves a host's inline frames.
#[test]
fn growth_moves_inline_frames() {
    struct Host;
    struct Frames([MatchFrame; 32], usize);

    impl Cancellation for Host {
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    impl MatchHost for Host {
        type Error = io::Error;
        type MatchBuffer = Frames;

        async fn regexp_match(&self, count: usize) -> io::Result<Frames> {
            Ok(Frames([MatchFrame::default(); 32], count))
        }
    }

    impl AsRef<[MatchFrame]> for Frames {
        fn as_ref(&self) -> &[MatchFrame] {
            &self.0[..self.1]
        }
    }

    impl AsMut<[MatchFrame]> for Frames {
        fn as_mut(&mut self) -> &mut [MatchFrame] {
            &mut self.0[..self.1]
        }
    }

    let mut slots = Vec::new();
    let pattern = growth_pattern(&mut slots);
    let mut budget = Budget::new(&Policy::permissive());
    let mut stack = MatchStack::new(&Host, &mut budget).unwrap();
    ready(stack.grow(&Host, 4)).unwrap();
    let subject = [u16::from(b'a'), u16::from(b'b')];
    let found = ready(stack.run(&Host, &subject, pattern, 0))
        .unwrap()
        .0
        .unwrap();
    assert_eq!(found.capture(1).unwrap(), Some(0..1));
}

/// An empty stack cannot skip copying a live prefix or spend a peer's credit.
#[test]
fn growth_requires_previous_extent() {
    use jillclimb_regexp_match::{Matcher, Outcome};
    let mut slots = Vec::new();
    let pattern = growth_pattern(&mut slots);
    let host = Signals::default();
    let subject = [u16::from(b'a'), u16::from(b'b')];
    let mut payer = Budget::new(&Policy::permissive());
    let mut stack = MatchStack::new(&host, &mut payer).unwrap();
    ready(stack.grow(&host, 4)).unwrap();
    let mut matcher = Matcher::new(pattern, &subject, 0);
    let (frames, live) = stack.frames(&host).unwrap();
    let Some(Outcome::NeedSpace(expansion)) =
        matcher.advance(frames, || live.try_fuel(&host)).unwrap()
    else {
        panic!()
    };
    let mut peer = Budget::new(&Policy::permissive());
    let mut second = MatchStack::new(&host, &mut peer).unwrap();
    let selections = host.selections.load(Relaxed);
    assert!(matches!(
        ready(second.grow_search(&host, expansion)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(host.selections.load(Relaxed), selections);
    assert_eq!(second.budget().used(Resource::Fuel), 0);
    assert_eq!(second.storage_bytes(), 0);
    let found = ready(stack.run(&host, &subject, pattern, 0))
        .unwrap()
        .0
        .unwrap();
    assert_eq!(found.capture(1).unwrap(), Some(0..1));
}
