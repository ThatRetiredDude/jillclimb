//! A lock transfers exclusive access without retaining its mutex guard.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use jillclimb_interpreter::{Budget, Fault, Host, Lock, Policy, Stop};
use jillclimb_realm_lease::{ReadLease, Retirement, WriteLease};

struct Slot<T> {
    value: Mutex<Option<T>>,
    releases: AtomicUsize,
}

impl<T> Lock<T> for Slot<T> {
    fn occupied(value: T) -> Self {
        Self {
            value: Mutex::new(Some(value)),
            releases: AtomicUsize::new(0),
        }
    }

    fn acquire(&self) -> Option<T> {
        self.value.lock().unwrap().take()
    }

    fn release(&self, value: T) {
        let previous = self.value.lock().unwrap().replace(value);
        assert!(previous.is_none());
        self.releases.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Registrations(AtomicUsize);

impl Retirement<(i32, Budget)> for Registrations {
    fn stopped(&self, state: &(i32, Budget)) -> bool {
        state.1.status::<Infallible>().is_err()
    }

    fn retire(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

struct Gate(bool);

impl Host for Gate {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.0
    }
}

/// An in-flight transfer stays exclusive on another thread. Failed
/// re-entry must not cause a spurious release.
#[test]
fn transferred_lease_owns_one_release() {
    for policy in [Policy::default(), Policy::permissive()] {
        let slot = Slot::occupied(Some((17, Budget::new(&policy))));
        let registrations = Registrations::default();
        let mut write = WriteLease::new(&slot, &registrations).unwrap();
        thread::scope(|scope| {
            let lock = &slot;
            scope
                .spawn(move || {
                    assert!(ReadLease::new(lock).is_none());
                    let ((value, budget), changes) = write.edit().unwrap();
                    changes.mark();
                    *value = 23;
                    changes.publish(&Gate(false), budget).unwrap();
                })
                .join()
                .unwrap();
        });
        assert_eq!(slot.releases.load(Ordering::Relaxed), 1);
        let read = ReadLease::new(&slot).unwrap();
        assert!(WriteLease::new(&slot, &registrations).is_none());
        assert_eq!(read.state().unwrap().0, 23);
        drop(read);
        assert_eq!(slot.releases.load(Ordering::Relaxed), 2);
        assert_eq!(registrations.0.load(Ordering::Relaxed), 0);
    }
}

/// Cancellation at publication retires the transferred state even when
/// quotas are disabled. Neither kind of later lease can revive it.
#[test]
fn cancelled_publication_retires_the_slot() {
    for policy in [Policy::default(), Policy::permissive()] {
        let slot = Slot::occupied(Some((17, Budget::new(&policy))));
        let registrations = Registrations::default();
        let mut write = WriteLease::new(&slot, &registrations).unwrap();
        let ((value, budget), changes) = write.edit().unwrap();
        changes.mark();
        *value = 23;
        assert!(matches!(
            changes.publish(&Gate(true), budget),
            Err(Fault::Cancelled)
        ));
        assert_eq!(
            changes.publish_compact(&Gate(false), budget),
            Err(Stop::Cancelled)
        );
        assert!(matches!(
            changes.publish(&Gate(false), budget),
            Err(Fault::Cancelled)
        ));
        drop(write);
        assert!(ReadLease::new(&slot).unwrap().state().is_none());
        assert!(
            WriteLease::new(&slot, &registrations)
                .unwrap()
                .edit()
                .is_none()
        );
        assert_eq!(slot.releases.load(Ordering::Relaxed), 3);
        assert_eq!(registrations.0.load(Ordering::Relaxed), 1);
    }
}
