//! At the public boundary, interruption retires the whole realm. The
//! environment tests separately check reuse of the rolled-back scope index.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::{Future, poll_fn};
use std::io;
use std::pin::pin;
use std::sync::{Arc, LockResult, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Clock, ClockHost, CompileOptions, EnvironmentSlot, ExecutionError, ExtensionHost, Fault, Host,
    Policy, Program, Realm, Value, compile,
};

macro_rules! storage {
    (EnvironmentBuffer, environment_buffer, $element:ty) => {
        type EnvironmentBuffer = Environment;

        async fn environment_buffer(&self, count: usize) -> io::Result<Environment> {
            let len = count.checked_add(1).ok_or(io::ErrorKind::OutOfMemory)?;
            let buffer = Environment {
                data: self.storage(len)?,
                state: Arc::clone(&self.state),
                count,
            };
            self.growth(count).await?;
            Ok(buffer)
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Buffer<$element>;

        async fn $request(&self, count: usize) -> io::Result<Self::$buffer> {
            self.storage(count)
        }
    };
}

// The first clock effect arms the next scope write. A second effect
// occurs only if the guest reaches the catch or completes its loop.
const SOURCE: &str = r#"
    function capture() {
        let cells = [];
        try {
            for (let i = 0, j = 9; i < 16; ++i, --j) {
                cells[i] = () => i * 100 + j;
                if (i === 1 && Date.now() === 17) continue;
            }
        } catch (e) { Date.now(); throw e; }
        Date.now();
        return cells;
    }
    let cells = capture();
    cells[0]() === 9 && cells[1]() === 108 && cells[2]() === 207 && cells[15]() === 1494
"#;

#[derive(Default)]
struct Probe {
    // Only environment reservations share the state. All guest buffers hold a lease.
    state: Arc<ScopeClock>,
    leases: Arc<()>,
}

impl Probe {
    fn storage<T>(&self, len: usize) -> io::Result<Buffer<T>>
    where
        T: Default,
    {
        Ok(Buffer {
            slots: jillclimb_host::storage(len).map_err(io::Error::other)?,
            _lease: Arc::clone(&self.leases),
        })
    }

    async fn growth(&self, count: usize) -> io::Result<()> {
        poll_fn(|cx| {
            let mut state = self.state.lock().unwrap();
            // The first sibling after continue must fit. Do not mistake
            // buffer admission or copying for the write/read of that scope.
            assert!(matches!(state.stage, Stage::Initial | Stage::Read));
            if state.growth == Growth::Pause && state.ticks == 1 {
                assert!(state.extent > 0 && count > state.extent);
                state.growth = Growth::Waiting;
                drop(state);
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if state.growth == Growth::Refuse {
                return Poll::Ready(Err(io::ErrorKind::OutOfMemory.into()));
            }
            if state.growth == Growth::Waiting {
                state.growth = Growth::Normal;
            }
            state.extent = count;
            Poll::Ready(Ok(()))
        })
        .await
    }

    fn check_released(&self) {
        assert_eq!(Arc::strong_count(&self.state), 1);
        assert_eq!(Arc::strong_count(&self.leases), 1);
    }

    fn check_retirement(&self, realm: &Realm<'_, Self>, code: &Program<Vec<u8>>, policy: &Policy) {
        assert_eq!(self.state.lock().unwrap().ticks, 1);
        self.check_released();
        *self.state.lock().unwrap() = State::default();
        assert!(matches!(
            run(pin!(realm.execute(code))),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert_eq!(self.state.lock().unwrap().ticks, 0);
        self.check_released();
        let retry = Realm::new(self, policy);
        assert_eq!(
            run(pin!(retry.execute(code))).unwrap(),
            Value::Boolean(true)
        );
        assert_eq!(self.state.lock().unwrap().ticks, 2);
        assert_eq!(self.state.lock().unwrap().stage, Stage::Read);
        assert_eq!(Arc::strong_count(&self.state), 2);
        drop(retry);
        self.check_released();
    }
}

impl Host for Probe {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.state.lock().unwrap().cancelled
    }
}

impl ClockHost<io::Error> for Probe {
    type Clock = ScopeClock;

    fn clock(&self) -> &ScopeClock {
        &self.state
    }
}

jillclimb_host::implement_storage!(Probe => storage; clock);
impl ExtensionHost for Probe {}

// Borrow the existing shared state so clock selection creates no lease.
#[derive(Default)]
struct ScopeClock(Mutex<State>);

impl ScopeClock {
    fn lock(&self) -> LockResult<MutexGuard<'_, State>> {
        self.0.lock()
    }
}

impl Clock for ScopeClock {
    type Error = io::Error;

    async fn utc_millis(&self) -> io::Result<Option<i64>> {
        let mut state = self.lock().unwrap();
        state.ticks += 1;
        if state.ticks == 1 {
            state.stage = Stage::Armed;
        }
        Ok(Some(17))
    }
}

#[derive(Default)]
struct State {
    mode: View,
    stage: Stage,
    ticks: usize,
    extent: usize,
    cancelled: bool,
    growth: Growth,
}

#[derive(Debug, Default, PartialEq)]
enum Growth {
    #[default]
    Normal,
    Pause,
    Waiting,
    Refuse,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
enum View {
    #[default]
    Exact,
    Short,
    Long,
    Shifted,
    Cancel,
    ShortAndCancel,
    LongAndCancel,
    ShortThenCancelOnDrop,
}

#[derive(Debug, PartialEq, Default)]
enum Stage {
    #[default]
    Initial,
    Armed,
    Written,
    Read,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Resume,
    Refuse,
    Cancel,
    Drop,
}

struct Buffer<T> {
    slots: Vec<T>,
    _lease: Arc<()>,
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.slots
    }
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        &self.slots
    }
}

struct Environment {
    data: Buffer<EnvironmentSlot>,
    count: usize,
    state: Arc<ScopeClock>,
}

impl AsMut<[EnvironmentSlot]> for Environment {
    fn as_mut(&mut self) -> &mut [EnvironmentSlot] {
        let mut state = self.state.lock().unwrap();
        if state.stage == Stage::Armed {
            state.stage = Stage::Written;
        }
        &mut self.data.slots[..self.count]
    }
}

impl AsRef<[EnvironmentSlot]> for Environment {
    fn as_ref(&self) -> &[EnvironmentSlot] {
        let mut state = self.state.lock().unwrap();
        let slots = &self.data.slots;
        if state.stage == Stage::Written {
            state.stage = Stage::Read;
            if matches!(
                state.mode,
                View::Cancel | View::ShortAndCancel | View::LongAndCancel
            ) {
                state.cancelled = true;
            }
            match state.mode {
                View::Exact | View::Cancel => (),
                View::Short | View::ShortAndCancel | View::ShortThenCancelOnDrop => {
                    return &slots[..self.count - 1];
                }
                View::Long | View::LongAndCancel => return slots,
                // Same extent, but the new scope reads as an empty slot.
                View::Shifted => return &slots[1..],
            }
        }
        &slots[..self.count]
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap();
        if state.mode == View::ShortThenCancelOnDrop && state.stage == Stage::Read {
            state.cancelled = true;
        }
    }
}

/// A changed view after staging a sibling must stop with the first typed
/// fault and release every buffer while the retired realm is still alive.
#[test]
fn changed_view_during_clone() {
    for policy in [Policy::default(), Policy::permissive()] {
        let code = run(pin!(compile(
            &Local,
            SOURCE,
            CompileOptions::default(),
            &policy
        )))
        .unwrap();
        for mode in [
            View::Short,
            View::Long,
            View::Shifted,
            View::Cancel,
            View::ShortAndCancel,
            View::LongAndCancel,
            View::ShortThenCancelOnDrop,
        ] {
            let host = Probe::default();
            host.state.lock().unwrap().mode = mode;
            let realm = Realm::new(&host, &policy);
            let result = run(pin!(realm.execute(&code)));
            assert_eq!(host.state.lock().unwrap().stage, Stage::Read);
            let expected = match mode {
                View::Short
                | View::Long
                | View::ShortAndCancel
                | View::LongAndCancel
                | View::ShortThenCancelOnDrop => {
                    matches!(result, Err(ExecutionError::Fault(Fault::Capacity)))
                }
                View::Shifted => matches!(result, Err(ExecutionError::Fault(Fault::InvalidState))),
                View::Cancel => matches!(result, Err(ExecutionError::Fault(Fault::Cancelled))),
                View::Exact => false,
            };
            assert!(expected, "{mode:?} {result:?}");
            assert_eq!(
                host.cancelled(),
                matches!(
                    mode,
                    View::Cancel
                        | View::ShortAndCancel
                        | View::LongAndCancel
                        | View::ShortThenCancelOnDrop
                )
            );
            host.check_retirement(&realm, &code, &policy);
        }
    }
}

/// A pending environment replacement owns its buffer and the exclusive
/// realm lease across threads. Abandoning it cannot leak either.
#[test]
fn suspend_scope_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let code = run(pin!(compile(
            &Local,
            SOURCE,
            CompileOptions::default(),
            &policy
        )))
        .unwrap();
        for action in [Action::Resume, Action::Refuse, Action::Cancel, Action::Drop] {
            let host = Probe::default();
            host.state.lock().unwrap().growth = Growth::Pause;
            let realm = Realm::new(&host, &policy);
            {
                let mut future = pin!(realm.execute(&code));
                thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            let result = future
                                .as_mut()
                                .poll(&mut Context::from_waker(Waker::noop()));
                            assert!(result.is_pending(), "{result:?}");
                        })
                        .join()
                        .unwrap();
                });
                assert_eq!(host.state.lock().unwrap().growth, Growth::Waiting);
                // The realm and the suspended provider own one environment each.
                assert_eq!(Arc::strong_count(&host.state), 3);
                let live = Arc::strong_count(&host.leases);
                assert!(live >= 3);
                assert!(matches!(
                    run(pin!(realm.execute(&code))),
                    Err(ExecutionError::Busy)
                ));
                assert_eq!(host.state.lock().unwrap().ticks, 1);
                assert_eq!(Arc::strong_count(&host.state), 3);
                assert_eq!(Arc::strong_count(&host.leases), live);
                match action {
                    Action::Resume => {
                        assert_eq!(run(future).unwrap(), Value::Boolean(true));
                        assert_eq!(host.state.lock().unwrap().ticks, 2);
                        assert_eq!(Arc::strong_count(&host.state), 2);
                    }
                    Action::Refuse => {
                        host.state.lock().unwrap().growth = Growth::Refuse;
                        assert!(
                            matches!(run(future), Err(ExecutionError::Fault(Fault::Host(e))) if e.kind() == io::ErrorKind::OutOfMemory)
                        );
                    }
                    Action::Cancel => {
                        host.state.lock().unwrap().cancelled = true;
                        assert!(matches!(
                            run(future),
                            Err(ExecutionError::Fault(Fault::Cancelled))
                        ));
                    }
                    Action::Drop => {}
                }
            }
            if action != Action::Resume {
                host.check_retirement(&realm, &code, &policy);
            }
            drop(realm);
            host.check_released();
        }
    }
}
