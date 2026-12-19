//! Bind guest source storage and string compilation permission independently.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::error::Error;
use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Capability, CompileOptions, DynamicHost, ExecutionError, ExtensionHost, ExtensionId, Fault,
    Host, HostBinding, HostDispatch, HostResult, Policy, Realm, RealmSetup, SourceAccess,
    StringCompilationHost, Value, compile,
};
use jillclimb_host::{Local, ScriptGrant, implement_storage, run, storage};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! buffers {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;
        async fn $request(&self, count: usize) -> Result<Self::$buffer, Failure> {
            storage(count).map_err(Failure::Other)
        }
    };
}

const CHILD: ExtensionId = ExtensionId::new(1);
static CHILD_SETUP: RealmSetup = RealmSetup::new(None, &[]);
const FRESH: &str = include_str!("sources_cases/fresh.js");

#[derive(Default)]
struct Services {
    sources: Bytes,
    selections: AtomicUsize,
    denied: AtomicBool,
    cancelled: AtomicBool,
    cancel_on_release: bool,
}

impl Host for Services {
    type Error = Failure;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
            || (self.cancel_on_release && self.sources.usage.dropped.load(Relaxed))
    }
}

impl SourceAccess for Services {
    type SourceError = Failure;
    type Sources = Bytes;

    fn source_provider(&self) -> &Bytes {
        self.selections.fetch_add(1, Relaxed);
        &self.sources
    }
}

impl StringCompilationHost for Services {
    type Compilation = ScriptGrant;

    fn string_compilation(&self) -> &ScriptGrant {
        ScriptGrant::select(!self.denied.load(Relaxed))
    }
}

impl ExtensionHost for Services {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (_, service, call) = request.into_parts();
        assert_eq!(service, CHILD);
        assert!(call.arguments().is_empty());
        Ok(Some(HostResult::CreateRealm(&CHILD_SETUP)))
    }
}

implement_storage!(Services => buffers; scripts, sources);

#[derive(Debug)]
enum Failure {
    Source(TryReserveError),
    Other(TryReserveError),
}

impl From<TryReserveError> for Failure {
    fn from(error: TryReserveError) -> Self {
        Self::Source(error)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("storage refused")
    }
}

impl Error for Failure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Source(error) | Self::Other(error) => Some(error),
        }
    }
}

#[derive(Default)]
struct Bytes {
    refuse: bool,
    shorten: bool,
    pending: AtomicBool,
    usage: Arc<Usage>,
}

impl DynamicHost for Bytes {
    type Error = TryReserveError;
    type SourceBuffer = Buffer;

    async fn source_buffer(&self, count: usize) -> Result<Buffer, TryReserveError> {
        let data = storage(if self.refuse { usize::MAX } else { count })?;
        self.usage.live.fetch_add(1, Relaxed);
        let buffer = Buffer {
            data,
            usage: Arc::clone(&self.usage),
            shorten: self.shorten,
            checked: false,
        };
        poll_fn(|_| {
            if self.pending.load(Relaxed) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        Ok(buffer)
    }
}

struct Buffer {
    data: Vec<u8>,
    usage: Arc<Usage>,
    shorten: bool,
    checked: bool,
}

impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

impl AsMut<[u8]> for Buffer {
    fn as_mut(&mut self) -> &mut [u8] {
        if self.shorten && self.checked {
            self.data.pop();
        }
        self.checked = true;
        &mut self.data
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.usage.live.fetch_sub(1, Relaxed);
        self.usage.dropped.store(true, Relaxed);
    }
}

#[derive(Default)]
struct Usage {
    live: AtomicUsize,
    dropped: AtomicBool,
}

#[derive(Clone, Copy)]
enum Outcome {
    Resume,
    Cancel,
    Revoke,
    Drop,
}

/// Restored closures and non-string eval need no source storage. New
/// string compilation consults the receiving instance before selection.
#[test]
fn restore_rebinds_sources() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let options = CompileOptions::default();
        let setup = run(compile(
            &host,
            include_str!("sources_cases/restore_rebinds_sources.js"),
            options,
            &policy,
        ))
        .unwrap();
        let invoke = run(compile(
            &host,
            include_str!("sources_cases/restore_rebinds_sources_2.js"),
            options,
            &policy,
        ))
        .unwrap();
        let fresh = run(compile(&host, FRESH, options, &policy)).unwrap();
        assert_eq!(host.selections.load(Relaxed), 0);
        run(realm.execute(&setup)).unwrap();
        assert_eq!(host.selections.load(Relaxed), 1);
        assert_eq!(host.sources.usage.live.load(Relaxed), 0);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let saved = realm.snapshot(&mut out).unwrap();
            for denied in [true, false] {
                let mut receiving = Services::default();
                receiving.sources.refuse = true;
                receiving.denied.store(denied, Relaxed);
                let restored = run(Realm::restore(
                    &receiving,
                    &policy,
                    &saved,
                    &mut out.input(),
                ))
                .unwrap();
                assert_eq!(run(restored.execute(&invoke)).unwrap(), Value::Number(42.0));
                assert_eq!(receiving.selections.load(Relaxed), 0);
                let error = run(restored.execute(&fresh)).unwrap_err();
                if denied {
                    assert!(matches!(
                        error,
                        ExecutionError::Fault(Fault::MissingCapability(
                            Capability::StringCompilation
                        ))
                    ));
                    assert_eq!(receiving.selections.load(Relaxed), 0);
                } else {
                    assert!(matches!(
                        error,
                        ExecutionError::Fault(Fault::Host(Failure::Source(_)))
                    ));
                    assert_eq!(receiving.selections.load(Relaxed), 1);
                }
            }
        }
        assert_eq!(run(realm.execute(&fresh)).unwrap(), Value::Number(42.0));
    }
}

/// A constructor can retain code, but cannot save grants with it.
/// Both restored copies and the original require each authority on use.
#[test]
fn retained_functions_cannot_grant_services() {
    let options = CompileOptions::default();
    let call = run(compile(
        &Local,
        include_str!("sources_cases/retained_functions_cannot_grant_services.js"),
        options,
        &Policy::default(),
    ))
    .unwrap();
    for (body, expected) in [
        (
            include_str!("sources_cases/retained_functions_cannot_grant_services_2.raw.js"),
            Capability::Clock,
        ),
        (
            include_str!("sources_cases/retained_functions_cannot_grant_services_3.raw.js"),
            Capability::Random,
        ),
        (
            include_str!("sources_cases/retained_functions_cannot_grant_services_4.raw.js"),
            Capability::ModuleLoader,
        ),
        (
            include_str!("sources_cases/retained_functions_cannot_grant_services_5.raw.js"),
            Capability::SecondaryRealms,
        ),
    ] {
        let setup = run(compile(
            &Local,
            &format!(
                include_str!("sources_cases/retained_functions_cannot_grant_services.js.in"),
                body = body
            ),
            options,
            &Policy::default(),
        ))
        .unwrap();
        let check = |realm: &Realm<'_, Services>| {
            if expected == Capability::SecondaryRealms {
                let binding = HostBinding::Function {
                    arity: 0,
                    service: CHILD,
                };
                run(realm.install(None, "child", binding)).unwrap();
            }
            let result = run(realm.execute(&call));
            assert!(
                matches!(result, Err(ExecutionError::Fault(Fault::MissingCapability(actual))) if actual == expected),
                "{body} returned {result:?}"
            );
        };
        for policy in [Policy::default(), Policy::permissive()] {
            let host = Services::default();
            let original = Realm::new(&host, &policy);
            run(original.execute(&setup)).unwrap();
            assert_eq!(host.selections.load(Relaxed), 1);
            for codec in [Encoding::Fixed, Encoding::Varint] {
                let mut out = Output::new(codec);
                let saved = original.snapshot(&mut out).unwrap();
                let receiving = Services::default();
                receiving.denied.store(true, Relaxed);
                let restored = run(Realm::restore(
                    &receiving,
                    &policy,
                    &saved,
                    &mut out.input(),
                ))
                .unwrap();
                check(&restored);
                assert_eq!(receiving.selections.load(Relaxed), 0);
            }
            check(&original);
            assert_eq!(host.selections.load(Relaxed), 1);
            assert_eq!(host.sources.usage.live.load(Relaxed), 0);
        }
    }
}

/// A source buffer can shrink after reservation. Never publish or evaluate
/// a partial source, even when the guest attempts to catch the fault.
#[test]
fn changing_view() {
    for policy in [Policy::default(), Policy::permissive()] {
        let code = run(compile(&Local, FRESH, CompileOptions::default(), &policy)).unwrap();
        let mut host = Services::default();
        host.sources.shorten = true;
        let realm = Realm::new(&host, &policy);
        assert!(matches!(
            run(realm.execute(&code)),
            Err(ExecutionError::Fault(Fault::Capacity))
        ));
        assert_eq!(host.selections.load(Relaxed), 1);
        assert_eq!(host.sources.usage.live.load(Relaxed), 0);
        assert!(matches!(
            run(realm.execute(&code)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        drop(realm);
        host.sources.shorten = false;
        assert_eq!(
            run(Realm::new(&host, &policy).execute(&code)).unwrap(),
            Value::Number(42.0)
        );
    }
}

/// Pending requests own the bytes and the realm. Moving, cancelling or
/// dropping the evaluation on another thread releases the request once.
#[test]
fn pending_source() {
    for policy in [Policy::default(), Policy::permissive()] {
        let code = run(compile(&Local, FRESH, CompileOptions::default(), &policy)).unwrap();
        for outcome in [
            Outcome::Resume,
            Outcome::Cancel,
            Outcome::Revoke,
            Outcome::Drop,
        ] {
            let host = Services::default();
            host.sources.pending.store(true, Relaxed);
            let realm = Realm::new(&host, &policy);
            let mut task = Box::pin(realm.execute(&code));
            assert!(
                task.as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(host.sources.usage.live.load(Relaxed), 1);
            assert!(matches!(
                run(pin!(realm.execute(&code))),
                Err(ExecutionError::Busy)
            ));
            std::thread::scope(|scope| {
                scope
                    .spawn(|| match outcome {
                        Outcome::Resume => {
                            host.sources.pending.store(false, Relaxed);
                            assert_eq!(run(task).unwrap(), Value::Number(42.0));
                        }
                        Outcome::Cancel => {
                            host.cancelled.store(true, Relaxed);
                            assert!(matches!(
                                run(task),
                                Err(ExecutionError::Fault(Fault::Cancelled))
                            ));
                        }
                        Outcome::Revoke => {
                            host.denied.store(true, Relaxed);
                            host.sources.pending.store(false, Relaxed);
                            assert!(matches!(
                                run(task),
                                Err(ExecutionError::Fault(Fault::MissingCapability(
                                    Capability::StringCompilation
                                )))
                            ));
                        }
                        Outcome::Drop => drop(task),
                    })
                    .join()
                    .unwrap();
            });
            assert_eq!(host.sources.usage.live.load(Relaxed), 0);
            assert_eq!(host.selections.load(Relaxed), 1);
            if !matches!(outcome, Outcome::Resume) {
                host.cancelled.store(false, Relaxed);
                assert!(matches!(
                    run(pin!(realm.execute(&code))),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
        }
    }
}

/// Releasing source storage can cancel successful code or a pending guest
/// syntax error. A capacity fault already detected keeps its precedence.
#[test]
fn cancellation_on_source_release() {
    for policy in [Policy::default(), Policy::permissive()] {
        for text in [
            FRESH,
            include_str!("sources_cases/cancellation_on_source_release.js"),
            include_str!("sources_cases/cancellation_on_source_release_2.js"),
        ] {
            let code = run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
            for (cancel_on_release, shorten) in [(false, false), (true, false), (true, true)] {
                let mut host = Services {
                    cancel_on_release,
                    ..Services::default()
                };
                host.sources.shorten = shorten;
                let realm = Realm::new(&host, &policy);
                let result = run(realm.execute(&code));
                assert_eq!(host.selections.load(Relaxed), 1);
                assert_eq!(host.sources.usage.live.load(Relaxed), 0);
                assert!(host.sources.usage.dropped.load(Relaxed));
                if shorten {
                    assert!(matches!(
                        result,
                        Err(ExecutionError::Fault(Fault::Capacity))
                    ));
                } else if cancel_on_release {
                    assert!(matches!(
                        result,
                        Err(ExecutionError::Fault(Fault::Cancelled))
                    ));
                } else {
                    assert_eq!(result.unwrap(), Value::Number(42.0));
                }
            }
        }
    }
}

/// Raw surrogates and genuine private-use scalars keep their meanings and
/// source spans through eval, function construction and both snapshot codecs.
#[test]
fn arbitrary_source_units() {
    let host = Services::default();
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    let compile =
        |text: &str| run(compile(&host, text, CompileOptions::default(), &policy)).unwrap();
    let setup = compile(include_str!("sources_cases/arbitrary_source_units.js"));
    let check = compile(include_str!("sources_cases/arbitrary_source_units_2.js"));
    run(realm.execute(&setup)).unwrap();
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut out = Output::new(encoding);
        let saved = realm.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        assert_eq!(run(restored.execute(&check)).unwrap(), Value::Boolean(true));
    }
}

/// Static blocks and their arrows retain the direct eval restriction across restore.
#[test]
fn static_eval() {
    let host = Services::default();
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    let compile =
        |text: &str| run(compile(&host, text, CompileOptions::default(), &policy)).unwrap();
    let setup = compile(include_str!("sources_cases/static_eval.js"));
    let check = compile(include_str!("sources_cases/static_eval_check.js"));
    run(realm.execute(&setup)).unwrap();
    let live = run(realm.execute(&check)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut out = Output::new(encoding);
        let saved = realm.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        let copy = run(restored.execute(&check)).unwrap();
        assert_eq!((live, copy), (Value::Boolean(true), Value::Boolean(true)));
    }
}
