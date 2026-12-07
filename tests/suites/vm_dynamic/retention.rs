//! Storage, suspension and revocation during first-time dynamic compilation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Policy, Program, Realm,
    Value, compile,
};

macro_rules! storage {
    (BytecodeBuffer, $request:ident, $item:ty) => {
        storage!(@tracked BytecodeBuffer, $request, $item);
    };
    (ProgramBuffer, $request:ident, $item:ty) => {
        storage!(@tracked ProgramBuffer, $request, $item);
    };
    (@tracked $buffer:ident, $request:ident, $item:ty) => {
        type $buffer = Buffer<$item>;
        async fn $request(&self, count: usize) -> Result<Self::$buffer, Self::Error> {
            self.allocate(count).await
        }
    };
    ($buffer:ident, $request:ident, $item:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $item);
    };
}

#[derive(Default)]
struct Provider {
    target: usize,
    calls: AtomicUsize,
    live: Arc<AtomicUsize>,
    mode: Mode,
    resume: AtomicBool,
}

impl Provider {
    async fn allocate<T>(&self, mut count: usize) -> Result<Buffer<T>, TryReserveError>
    where
        T: Default,
    {
        let call = self.calls.fetch_add(1, Relaxed) + 1;
        let pause = if call == self.target {
            match self.mode {
                Mode::Short => {
                    count -= 1;
                    false
                }
                Mode::Long => {
                    count += 1;
                    false
                }
                Mode::Refuse => return Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err()),
                Mode::Drop | Mode::Cancel | Mode::Revoke | Mode::Resume => true,
            }
        } else {
            false
        };
        let data = jillclimb_host::storage(count)?;
        self.live.fetch_add(1, Relaxed);
        let buffer = Buffer {
            data,
            live: Arc::clone(&self.live),
        };
        if pause {
            poll_fn(|_| {
                if self.resume.load(Relaxed) {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
        }
        Ok(buffer)
    }
    fn probe(&self, realm: &Realm<'_, Self>, code: &Program<Vec<u8>>) {
        let mut operation = pin!(realm.execute(code));
        let mut cx = Context::from_waker(Waker::noop());
        let first = operation.as_mut().poll(&mut cx);
        if matches!(self.mode, Mode::Short | Mode::Long) {
            assert!(matches!(
                first,
                Poll::Ready(Err(ExecutionError::Fault(Fault::Capacity)))
            ));
            return;
        }
        if matches!(self.mode, Mode::Refuse) {
            assert!(matches!(
                first,
                Poll::Ready(Err(ExecutionError::Fault(Fault::Host(_))))
            ));
            return;
        }
        assert!(first.is_pending());
        assert!(matches!(
            run(pin!(realm.execute(code))),
            Err(ExecutionError::Busy)
        ));
        if matches!(self.mode, Mode::Drop) {
            return;
        }
        self.resume.store(true, Relaxed);
        let result = run(operation);
        if matches!(self.mode, Mode::Cancel) {
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::Cancelled))
            ));
        } else if matches!(self.mode, Mode::Revoke) {
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::StringCompilation
                )))
            ));
        } else {
            assert_eq!(result.unwrap(), Value::Number(42.0));
        }
    }
}

impl Host for Provider {
    type Error = TryReserveError;
    fn allow_string_compilation(&self) -> bool {
        !(self.resume.load(Relaxed) && matches!(self.mode, Mode::Revoke))
    }
    fn cancelled(&self) -> bool {
        self.resume.load(Relaxed) && matches!(self.mode, Mode::Cancel)
    }
}
impl ExtensionHost for Provider {}
jillclimb_host::implement_storage!(Provider => storage);

#[derive(Clone, Copy, Default)]
enum Mode {
    Short,
    Long,
    Refuse,
    Drop,
    Cancel,
    Revoke,
    #[default]
    Resume,
}

struct Buffer<T> {
    data: Vec<T>,
    live: Arc<AtomicUsize>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        &self.data
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.data
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Relaxed);
    }
}

/// Fail or suspend each bytecode and program slot request while retaining
/// a borrowed script and its generated code. No failed execution may
/// publish its closure, keep storage alive or bypass grant revocation.
#[test]
fn first_generation() {
    for source in [
        "try { eval('42') } catch { -1 }",
        "try { Function('return 42')() } catch { -1 }",
    ] {
        let code = run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            let control = Provider::default();
            let realm = Realm::new(&control, &policy);
            assert_eq!(
                run(pin!(realm.execute(&code))).unwrap(),
                Value::Number(42.0)
            );
            assert!(control.calls.load(Relaxed) >= 3);
            drop(realm);
            assert_eq!(control.live.load(Relaxed), 0);
            for target in 1..=control.calls.load(Relaxed) {
                for mode in [
                    Mode::Short,
                    Mode::Long,
                    Mode::Refuse,
                    Mode::Drop,
                    Mode::Cancel,
                    Mode::Revoke,
                    Mode::Resume,
                ] {
                    let host = Provider {
                        target,
                        mode,
                        ..Provider::default()
                    };
                    let realm = Realm::new(&host, &policy);
                    host.probe(&realm, &code);
                    if !matches!(mode, Mode::Resume) {
                        assert_eq!(host.live.load(Relaxed), 0);
                        assert!(matches!(
                            run(pin!(realm.execute(&code))),
                            Err(ExecutionError::Fault(Fault::InvalidState))
                        ));
                    }
                    drop(realm);
                    assert_eq!(host.live.load(Relaxed), 0);
                }
            }
        }
    }
}
