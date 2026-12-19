//! A lock transfers exclusive access without retaining its mutex guard.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use jillclimb::{Budget, Host, Lock, OwnedBudget, Policy, Stop};
use jillclimb_host::RealmSlot;
#[cfg(panic = "unwind")]
use jillclimb_realm_lease::SnapshotWait;
use jillclimb_realm_lease::{Owner, ReadLease, Slot, WriteLease};

struct Registrations {
    slot: RealmSlot<Slot<(i32, OwnedBudget)>>,
    retired: AtomicUsize,
    cancelled: AtomicBool,
}

impl Registrations {
    fn new(policy: &Policy) -> Self {
        Self {
            slot: RealmSlot::occupied(Slot::new((17, Budget::new(policy)))),
            retired: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
        }
    }
}

impl Owner<(i32, OwnedBudget)> for Registrations {
    type Lock = RealmSlot<Slot<(i32, OwnedBudget)>>;

    fn slot(&self) -> &Self::Lock {
        &self.slot
    }

    fn poll(&self, state: &mut (i32, OwnedBudget)) -> Result<(), Stop> {
        state.1.poll(self)
    }

    fn stopped(&self, state: &(i32, OwnedBudget)) -> bool {
        state.1.status::<Infallible>().is_err()
    }

    fn retire(&self) {
        self.retired.fetch_add(1, Ordering::Relaxed);
    }
}

impl Host for Registrations {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

#[cfg(panic = "unwind")]
struct InterruptedSlot<T> {
    slot: std::sync::Mutex<Slot<T>>,
    interrupt: AtomicBool,
    retired: AtomicBool,
}

#[cfg(panic = "unwind")]
impl<T> Lock<Slot<T>> for InterruptedSlot<T> {
    fn occupied(value: Slot<T>) -> Self {
        Self {
            slot: std::sync::Mutex::new(value),
            interrupt: AtomicBool::new(false),
            retired: AtomicBool::new(false),
        }
    }

    fn with(&self, edit: impl FnOnce(&mut Slot<T>)) {
        edit(&mut self.slot.lock().unwrap());
        assert!(!self.interrupt.swap(false, Ordering::Relaxed));
    }
}

#[cfg(panic = "unwind")]
impl<T: Send> Owner<T> for InterruptedSlot<T> {
    type Lock = Self;

    fn slot(&self) -> &Self {
        self
    }

    fn poll(&self, _: &mut T) -> Result<(), Stop> {
        Ok(())
    }

    fn stopped(&self, _: &T) -> bool {
        false
    }

    fn retire(&self) {
        assert!(!self.retired.swap(true, Ordering::Relaxed));
    }
}

/// An in-flight transfer stays exclusive on another thread. Failed
/// re-entry must not cause a spurious release.
#[test]
fn transferred_lease_owns_one_release() {
    for policy in [Policy::default(), Policy::permissive()] {
        let registrations = Registrations::new(&policy);
        let mut write = WriteLease::new(&registrations).unwrap();
        thread::scope(|scope| {
            let lock = &registrations.slot;
            scope
                .spawn(move || {
                    assert!(ReadLease::new(lock).is_none());
                    let ((value, _), changes) = write.edit().unwrap();
                    changes.mark();
                    *value = 23;
                    write.publish().unwrap();
                })
                .join()
                .unwrap();
        });
        let read = ReadLease::new(&registrations.slot).unwrap();
        assert!(WriteLease::new(&registrations).is_none());
        assert_eq!(read.state().unwrap().0, 23);
        drop(read);
        assert_eq!(
            ReadLease::new(&registrations.slot)
                .unwrap()
                .state()
                .unwrap()
                .0,
            23
        );
        assert_eq!(registrations.retired.load(Ordering::Relaxed), 0);
    }
}

/// Cancellation at publication retires the transferred state even when
/// quotas are disabled. Neither kind of later lease can revive it.
#[test]
fn cancelled_publication_retires_the_slot() {
    for policy in [Policy::default(), Policy::permissive()] {
        let registrations = Registrations::new(&policy);
        let mut write = WriteLease::new(&registrations).unwrap();
        let ((value, _), changes) = write.edit().unwrap();
        changes.mark();
        *value = 23;
        registrations.cancelled.store(true, Ordering::Relaxed);
        assert_eq!(write.publish(), Err(Stop::Cancelled));
        registrations.cancelled.store(false, Ordering::Relaxed);
        assert_eq!(write.publish(), Err(Stop::Cancelled));
        drop(write);
        assert!(
            ReadLease::new(&registrations.slot)
                .unwrap()
                .state()
                .is_none()
        );
        assert!(WriteLease::new(&registrations).unwrap().edit().is_none());
        assert!(
            ReadLease::new(&registrations.slot)
                .unwrap()
                .state()
                .is_none()
        );
        assert_eq!(registrations.retired.load(Ordering::Relaxed), 1);
    }
}

/// A clean lease cannot publish a different slot's pending write.
#[test]
fn markers_stay_with_their_slot() {
    let left = Registrations::new(&Policy::default());
    let right = Registrations::new(&Policy::default());
    let mut first = WriteLease::new(&left).unwrap();
    let mut second = WriteLease::new(&right).unwrap();
    let ((value, _), changes) = first.edit().unwrap();
    changes.mark();
    *value = 23;
    assert_eq!(first.inspect().unwrap().0, 23);
    second.publish().unwrap();
    drop((first, second));
    assert!(ReadLease::new(&left.slot).unwrap().state().is_none());
    assert_eq!(ReadLease::new(&right.slot).unwrap().state().unwrap().0, 17);
    assert_eq!(left.retired.load(Ordering::Relaxed), 1);
    assert_eq!(right.retired.load(Ordering::Relaxed), 0);
    assert_eq!(
        WriteLease::new(&left).unwrap().publish(),
        Err(Stop::InvalidState)
    );
}

/// The host can unwind after the edit without receiving the state or
/// stranding a snapshot waiter. Each acquisition can then be retried.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_transfers_stay_recoverable() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::task::Waker;

    let lock = InterruptedSlot::occupied(Slot::new(42));
    lock.interrupt.store(true, Ordering::Relaxed);
    assert!(catch_unwind(|| ReadLease::new(&lock)).is_err());
    assert_eq!(ReadLease::new(&lock).unwrap().state(), Some(&42));

    lock.interrupt.store(true, Ordering::Relaxed);
    assert!(catch_unwind(|| WriteLease::new(&lock)).is_err());
    assert_eq!(WriteLease::new(&lock).unwrap().inspect(), Ok(&42));
    assert!(!lock.retired.load(Ordering::Relaxed));

    lock.interrupt.store(true, Ordering::Relaxed);
    assert!(catch_unwind(|| SnapshotWait::new(&lock)).is_err());
    let mut wait = SnapshotWait::new(&lock).unwrap();
    lock.interrupt.store(true, Ordering::Relaxed);
    assert!(catch_unwind(AssertUnwindSafe(|| drop(wait.acquire(Waker::noop())))).is_err());
    assert_eq!(wait.acquire(Waker::noop()).unwrap().state(), Some(&42));
}

/// An unwind after disarming cannot drop the only notification.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_release_wakes_the_snapshot() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::task::{Wake, Waker};

    struct Signal(AtomicBool);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    for cancel in [false, true] {
        let lock = InterruptedSlot::occupied(Slot::new(42));
        let signal = Arc::new(Signal(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&signal));
        let mut wait = SnapshotWait::new(&lock).unwrap();
        let lease = ReadLease::new(&lock).unwrap();
        assert!(wait.acquire(&waker).is_none());
        lock.interrupt.store(true, Ordering::Relaxed);
        if cancel {
            assert!(catch_unwind(|| Slot::wake(&lock)).is_err());
            assert!(signal.0.load(Ordering::Relaxed));
            drop(lease);
        } else {
            assert!(catch_unwind(AssertUnwindSafe(|| drop(lease))).is_err());
        }
        assert!(signal.0.load(Ordering::Relaxed));
        assert_eq!(wait.acquire(&waker).unwrap().state(), Some(&42));
    }
}

/// Unwinding from the executor's last displaced waker cannot discard
/// the realm just acquired by the replacing snapshot poll.
#[cfg(panic = "unwind")]
#[test]
fn recovering_after_a_displaced_waker_panics() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::task::{Wake, Waker};

    struct Displaced(AtomicBool);

    impl Wake for Displaced {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    impl Drop for Displaced {
        fn drop(&mut self) {
            assert!(*self.0.get_mut(), "displaced waiter");
        }
    }

    let lock = InterruptedSlot::occupied(Slot::new(42));
    let mut wait = SnapshotWait::new(&lock).unwrap();
    let waker = Waker::from(Arc::new(Displaced(AtomicBool::new(false))));
    assert_eq!(wait.acquire(&waker).unwrap().state(), Some(&42));
    drop(waker);
    assert!(catch_unwind(AssertUnwindSafe(|| drop(wait.acquire(Waker::noop())))).is_err());
    assert_eq!(wait.acquire(Waker::noop()).unwrap().state(), Some(&42));
}

/// An interrupted write stays retired even if dropping host storage
/// unwinds. A snapshot sees retired state instead of waiting forever.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_retirement_keeps_the_slot_available() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::task::Waker;

    struct Storage;

    impl Drop for Storage {
        fn drop(&mut self) {
            panic!("discarding host storage");
        }
    }

    let lock = InterruptedSlot::occupied(Slot::new(Storage));
    let mut lease = WriteLease::new(&lock).unwrap();
    let mut wait = SnapshotWait::new(&lock).unwrap();
    assert!(wait.acquire(Waker::noop()).is_none());
    lease.edit().unwrap().1.mark();
    assert!(catch_unwind(AssertUnwindSafe(|| drop(lease))).is_err());
    assert!(lock.retired.load(Ordering::Relaxed));
    assert!(wait.acquire(Waker::noop()).unwrap().state().is_none());
}
