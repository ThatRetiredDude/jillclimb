//! Storage and suspension boundaries of inert data-module compilation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_host::run;
use jillclimb_interpreter::{
    Cancellation, CodeHost, Fault, ImageHost, JsonModule, JsonModuleError, JsonModuleSlot,
    JsonModuleStorage, Limit, PatternAccess, PatternHost, PatternSlot, Policy, Resource,
    TextModule, VerificationAccess, VerificationHost, VerificationSlot,
};

const JSON: &str = r#"{"k":["v",-0]}"#;

struct Control {
    calls: AtomicUsize,
    live: AtomicUsize,
    cancelled: AtomicBool,
    at: usize,
    action: Action,
}

impl Control {
    const fn new(at: usize, action: Action) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
            at,
            action,
        }
    }

    async fn acquire<T>(&self, count: usize, initial: T) -> Result<Buffer<'_, T>, io::ErrorKind>
    where
        T: Clone + Default,
    {
        let call = self.calls.fetch_add(1, Relaxed) + 1;
        let action = (call == self.at).then_some(self.action);
        let mut buffer = Buffer {
            control: self,
            items: vec![initial; count],
            action,
            writes: 0,
        };
        self.live.fetch_add(1, Relaxed);
        match action {
            Some(Action::Refuse) => return Err(io::ErrorKind::PermissionDenied),
            Some(Action::Oversize) => buffer.items.push(T::default()),
            Some(Action::Suspend) => {
                let mut paused = false;
                poll_fn(|cx| {
                    if paused {
                        Poll::Ready(())
                    } else {
                        paused = true;
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                })
                .await;
            }
            Some(
                Action::Grow
                | Action::Shorten(_)
                | Action::ShortenThenCancel
                | Action::CancelOnRelease,
            )
            | None => {}
        }
        Ok(buffer)
    }
}

struct Storage<'a> {
    control: &'a Control,
}

impl Cancellation for Storage<'_> {
    fn is_cancelled(&self) -> bool {
        self.control.cancelled.load(Relaxed)
    }
}

impl<'a> ImageHost for Storage<'a> {
    type Error = io::Error;
    type BytecodeBuffer = Buffer<'a>;

    async fn bytecode_buffer(&self, count: usize) -> Result<Buffer<'a>, Self::Error> {
        Ok(self.control.acquire(count, 0xa5).await?)
    }
}

impl PatternAccess for Storage<'_> {
    type PatternError = <Self as ImageHost>::Error;
    type Patterns = Patterns;

    fn pattern_provider(&self) -> &Patterns {
        &Patterns
    }
}

impl VerificationAccess for Storage<'_> {
    type VerificationError = <Self as ImageHost>::Error;
    type Verification = Verification;

    fn verification_provider(&self) -> &Verification {
        &Verification
    }
}

// The live code verifier still runs on every module. These separate providers
// must not be asked for storage for patterns or control-flow joins.
struct Patterns;

impl PatternHost for Patterns {
    type Error = io::Error;
    type PatternBuffer = Vec<PatternSlot>;

    async fn regexp_pattern(&self, _: usize) -> Result<Self::PatternBuffer, Self::Error> {
        panic!("a data module has no pattern")
    }
}

struct Verification;

impl VerificationHost for Verification {
    type Error = io::Error;
    type VerificationSlots = Vec<VerificationSlot>;

    async fn verification_slots(&self, _: usize) -> Result<Self::VerificationSlots, Self::Error> {
        panic!("a data module has no control-flow joins")
    }
}

struct Scratch<'a>(&'a Control);

impl<'a> JsonModuleStorage for Scratch<'a> {
    type Error = io::Error;
    type Units = Buffer<'a, u16>;
    type Records = Buffer<'a, JsonModuleSlot>;

    async fn json_module_units(&self, count: usize) -> Result<Self::Units, Self::Error> {
        Ok(self.0.acquire(count, 0xffff).await?)
    }

    async fn json_module_records(&self, count: usize) -> Result<Self::Records, Self::Error> {
        Ok(self.0.acquire(count, JsonModuleSlot::default()).await?)
    }
}

struct Buffer<'a, T = u8> {
    control: &'a Control,
    items: Vec<T>,
    action: Option<Action>,
    writes: usize,
}

impl<T> AsRef<[T]> for Buffer<'_, T> {
    fn as_ref(&self) -> &[T] {
        &self.items
    }
}

impl<T: Default> AsMut<[T]> for Buffer<'_, T> {
    fn as_mut(&mut self) -> &mut [T] {
        self.writes += 1;
        if self.writes == 2 && matches!(self.action, Some(Action::Grow)) {
            self.items.push(T::default());
        }
        if matches!(self.action, Some(Action::Shorten(at)) if self.writes == at)
            || (self.writes == 2 && matches!(self.action, Some(Action::ShortenThenCancel)))
        {
            self.items.pop().unwrap();
        }
        &mut self.items
    }
}

impl<T> Drop for Buffer<'_, T> {
    fn drop(&mut self) {
        assert_ne!(self.control.live.fetch_sub(1, Relaxed), 0);
        if matches!(
            self.action,
            Some(Action::ShortenThenCancel | Action::CancelOnRelease)
        ) {
            self.control.cancelled.store(true, Relaxed);
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Refuse,
    Oversize,
    Grow,
    Shorten(usize),
    ShortenThenCancel,
    CancelOnRelease,
    Suspend,
}

fn retry(host: &Storage<'_>, policy: &Policy) {
    assert_eq!(host.control.live.load(Relaxed), 0);
    host.control.cancelled.store(false, Relaxed);
    let program = run(TextModule::new("retry").compile(host, policy)).unwrap();
    assert_eq!(host.control.live.load(Relaxed), 1);
    assert_eq!(
        program.source(),
        Some("var $=\"retry\";export{$ as default};")
    );
    drop(program);
    assert_eq!(host.control.live.load(Relaxed), 0);
}

fn json_retry(host: &Storage<'_>, scratch: &Scratch<'_>, policy: &Policy) {
    assert_eq!(host.control.live.load(Relaxed), 0);
    host.control.cancelled.store(false, Relaxed);
    let program = run(JsonModule::new(JSON).compile(host, scratch, policy)).unwrap();
    assert_eq!(host.control.live.load(Relaxed), 1);
    assert_eq!(program.layout().registers, 4);
    drop(program);
    assert_eq!(host.control.live.load(Relaxed), 0);
}

/// Invalid capacities and host refusal retain their first cause even when
/// releasing an unpublished buffer signals cancellation.
#[test]
fn recover_after_bad_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for at in [1, 2] {
            // Initial check and source. In the final buffer, ten UTF-16
            // units, ten records and the final verifier each borrow again.
            let writes = if at == 1 { 2 } else { 23 };
            for action in [
                Action::Refuse,
                Action::Oversize,
                Action::Grow,
                Action::ShortenThenCancel,
            ]
            .into_iter()
            .chain((1..=writes).map(Action::Shorten))
            {
                let control = Control::new(at, action);
                let host = Storage { control: &control };
                let error = run(TextModule::new("🐈").compile(&host, &policy))
                    .err()
                    .unwrap();
                match (action, error) {
                    (Action::Refuse, Fault::Host(error)) => {
                        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied)
                    }
                    (
                        Action::Oversize
                        | Action::Grow
                        | Action::Shorten(_)
                        | Action::ShortenThenCancel,
                        Fault::Capacity,
                    ) => {}
                    (_, other) => panic!("wrong first cause at storage request {at}: {other}"),
                }
                assert_eq!(control.calls.load(Relaxed), at);
                retry(&host, &policy);
            }
        }
        let control = Control::new(1, Action::CancelOnRelease);
        let host = Storage { control: &control };
        assert!(matches!(
            run(TextModule::new("").compile(&host, &policy)),
            Err(Fault::Cancelled)
        ));
        assert_eq!(control.calls.load(Relaxed), 2);
        retry(&host, &policy);
    }
}

/// Moving the pinned future is safe for any bytecode provider. A stopped
/// request releases its own buffer and all previously acquired storage.
#[test]
fn pending_storage() {
    fn movable<H>(host: &H, policy: &Policy)
    where
        H: CodeHost,
    {
        fn send(_: impl Send) {}
        send(TextModule::new("").compile(host, policy));
    }
    for policy in [Policy::default(), Policy::permissive()] {
        for at in [1, 2] {
            for cancel in [None, Some(true), Some(false)] {
                let control = Control::new(at, Action::Suspend);
                let host = Storage { control: &control };
                movable(&host, &policy);
                {
                    let mut future = pin!(TextModule::new("text").compile(&host, &policy));
                    assert!(
                        future
                            .as_mut()
                            .poll(&mut Context::from_waker(Waker::noop()))
                            .is_pending()
                    );
                    assert_eq!(control.live.load(Relaxed), at);
                    if let Some(cancel) = cancel {
                        control.cancelled.store(cancel, Relaxed);
                        let outcome =
                            std::thread::scope(|s| s.spawn(move || run(future)).join().unwrap());
                        if cancel {
                            assert!(matches!(outcome, Err(Fault::Cancelled)));
                        } else {
                            assert_eq!(
                                outcome.unwrap().source(),
                                Some("var $=\"text\";export{$ as default};")
                            );
                        }
                    }
                }
                retry(&host, &policy);
            }
        }
    }
}

/// All partial reservations roll back on refusal, a malformed view or
/// cancellation during release. Drop cannot mask a preceding capacity error.
#[test]
fn json_recovers_after_bad_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for at in 1..=4 {
            // The final buffer has 10 text units, 8 constants, 2 module
            // entries, 13 instructions, two initial views and verification.
            let writes = if at == 4 { 36 } else { 2 };
            for action in [
                Action::Refuse,
                Action::Oversize,
                Action::Grow,
                Action::ShortenThenCancel,
            ]
            .into_iter()
            .chain((1..=writes).map(Action::Shorten))
            {
                let control = Control::new(at, action);
                let host = Storage { control: &control };
                let scratch = Scratch(&control);
                let error = run(JsonModule::new(JSON).compile(&host, &scratch, &policy))
                    .err()
                    .unwrap();
                match (action, error) {
                    (Action::Refuse, JsonModuleError::Fault(Fault::Host(error))) => {
                        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied)
                    }
                    (
                        Action::Oversize
                        | Action::Grow
                        | Action::Shorten(_)
                        | Action::ShortenThenCancel,
                        JsonModuleError::Fault(Fault::Capacity),
                    ) => {}
                    (_, other) => panic!("wrong first cause at storage request {at}: {other}"),
                }
                assert_eq!(control.calls.load(Relaxed), at);
                json_retry(&host, &scratch, &policy);
            }
        }
        for at in 1..=3 {
            let control = Control::new(at, Action::CancelOnRelease);
            let host = Storage { control: &control };
            let scratch = Scratch(&control);
            assert!(matches!(
                run(JsonModule::new(JSON).compile(&host, &scratch, &policy)),
                Err(JsonModuleError::Fault(Fault::Cancelled))
            ));
            assert_eq!(control.calls.load(Relaxed), 4);
            json_retry(&host, &scratch, &policy);
        }
    }
}

/// Independently typed providers support Send even while earlier buffers
/// are borrowed. A pending request can finish, cancel or drop on a new thread.
#[test]
fn json_pending_storage() {
    fn movable<H, S>(host: &H, scratch: &S, policy: &Policy)
    where
        H: CodeHost,
        S: JsonModuleStorage,
        H::CodeError: From<S::Error>,
    {
        fn send(_: impl Send) {}
        send(JsonModule::new(JSON).compile(host, scratch, policy));
    }
    for policy in [Policy::default(), Policy::permissive()] {
        for at in 1..=4 {
            for cancel in [None, Some(true), Some(false)] {
                let control = Control::new(at, Action::Suspend);
                let host = Storage { control: &control };
                let scratch = Scratch(&control);
                movable(&host, &scratch, &policy);
                let mut future = Box::pin(JsonModule::new(JSON).compile(&host, &scratch, &policy));
                assert!(
                    future
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert_eq!(control.live.load(Relaxed), at);
                control.cancelled.store(cancel == Some(true), Relaxed);
                std::thread::scope(|s| {
                    s.spawn(move || match cancel {
                        None => drop(future),
                        Some(true) => assert!(matches!(
                            run(future),
                            Err(JsonModuleError::Fault(Fault::Cancelled))
                        )),
                        Some(false) => assert_eq!(run(future).unwrap().layout().registers, 4),
                    })
                    .join()
                    .unwrap();
                });
                json_retry(&host, &scratch, &policy);
            }
        }
    }
}

/// Interrupt every metered step of nested JSON, including string escape
/// decoding and number conversion. Each failure releases all scratch and code.
#[test]
fn json_work_interrupts_without_publication() {
    let json = JsonModule::new(r#"{"k":["\u00a1",-26.25e2]}"#);
    for preset in [Policy::default(), Policy::permissive()] {
        for resource in [Resource::ParseWork, Resource::CompileWork] {
            let mut policy = preset.clone();
            let control = Control::new(0, Action::Refuse);
            let host = Storage { control: &control };
            let scratch = Scratch(&control);
            let mut completed = false;
            for amount in 0..512 {
                policy.set(resource, Limit::Finite(amount));
                match run(json.compile(&host, &scratch, &policy)) {
                    Err(JsonModuleError::Fault(Fault::Exhausted(limit))) => {
                        assert_eq!(limit, resource)
                    }
                    Err(other) => panic!("unexpected first cause at {amount}: {other}"),
                    Ok(program) => {
                        assert!(amount > 24);
                        assert_eq!(program.layout().registers, 4);
                        completed = true;
                        break;
                    }
                }
                assert_eq!(control.live.load(Relaxed), 0);
            }
            assert!(completed);
            assert_eq!(control.live.load(Relaxed), 0);
        }
    }
}
