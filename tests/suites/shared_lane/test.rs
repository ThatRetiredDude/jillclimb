//! Mixed-width shared accesses, interleavings and retry admission.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::ops::Range;
use std::sync::Barrier;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::thread;

use jillclimb_interpreter::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_shared_lane::Lane;

struct Stop(bool);

impl Host for Stop {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.0
    }
}

struct Competing<'a>(&'a AtomicU64);

impl Host for Competing<'_> {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        // Change the other byte once, between sampling and publication.
        self.0.fetch_or(0x100, SeqCst);
        false
    }
}

/// Every in-word offset and width must read and write exactly its
/// little-endian bytes. A mismatched comparison cannot change the block.
#[test]
fn overlapping_ranges() {
    let mut budget = Budget::new(&Policy::default());
    for start in 0..8 {
        for end in start + 1..=8 {
            let words = [AtomicU64::new(0), AtomicU64::new(u64::MAX)];
            let whole = Lane::at(&words, 8..16).unwrap();
            let lane = Lane::at(&words, 8 + start..8 + end).unwrap();
            assert_eq!(lane.word().is_some(), end - start == 8);
            let bytes = [0x80, 1, 2, 3, 4, 5, 6, 0xf7];
            let mut expected = [255; 8];
            expected[start..end].copy_from_slice(&bytes[..end - start]);
            lane.store(&Stop(false), &mut budget, u64::from_le_bytes(bytes))
                .unwrap();
            assert_eq!(whole.load().to_le_bytes(), expected);
            let before = lane.load();
            assert!(!lane.try_replace(before ^ 1, 0));
            assert_eq!(whole.load().to_le_bytes(), expected);
            assert!(lane.try_replace(before, u64::MAX));
            assert_eq!(whole.load(), u64::MAX);
            assert_eq!(words[0].load(SeqCst), 0);
        }
    }
    let words = [AtomicU64::new(0), AtomicU64::new(0)];
    for invalid in [
        0..0,
        Range { start: 5, end: 4 },
        7..9,
        16..17,
        0..usize::MAX,
        usize::MAX - 1..usize::MAX,
    ] {
        assert!(Lane::at(&words, invalid).is_none());
    }
}

/// A failed attempt costs one retry. Refusal or cancellation must
/// preserve both the other agent's write and the original target byte.
#[test]
fn retry_limits() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 1] {
            let words = [AtomicU64::new(0)];
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let byte = Lane::at(&words, 0..1).unwrap();
            let result = byte.store(&Competing(&words[0]), &mut budget, 4);
            if limit == 0 {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                assert_eq!(words[0].load(SeqCst), 0x100);
            } else {
                assert_eq!(result, Ok(()));
                assert_eq!(words[0].load(SeqCst), 0x104);
            }
            assert_eq!(budget.used(Resource::Fuel), limit);
        }
        for size in [1, 8] {
            let words = [AtomicU64::new(7)];
            let lane = Lane::at(&words, 0..size).unwrap();
            let mut budget = Budget::new(&policy);
            assert_eq!(
                lane.store(&Stop(true), &mut budget, 0),
                Err(Fault::Cancelled)
            );
            assert_eq!(words[0].load(SeqCst), 7);
        }
    }
}

/// Competing agents repeatedly update disjoint halves of one word.
/// Each observed prior value must belong to that half's own sequence.
#[test]
fn racing_neighbors() {
    let words = [AtomicU64::new(0)];
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        for start in [0, 4] {
            let lane = Lane::at(&words, start..start + 4).unwrap();
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                for value in 0..2048 {
                    loop {
                        assert_eq!(lane.load(), value);
                        if lane.try_replace(value, value + 1) {
                            break;
                        }
                    }
                }
            });
        }
    });
    assert_eq!(words[0].load(SeqCst), (2048 << 32) | 2048);
}
