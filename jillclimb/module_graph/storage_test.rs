//! Admission, suspension and rollback at the public module loader boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::io;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use host::{Local, run};
use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, Fault, Goal, Host, Limit,
    ModuleError, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy,
    Program, Realm, Resource, SnapshotError, Value, compile,
};
use snapshot_examples::{Encoding, Output};

macro_rules! storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;
        async fn $request(&self, count: usize) -> io::Result<Self::$buffer> {
            host::storage(count).map_err(io::Error::other)
        }
    };
}

const ROOT: ModuleKey = ModuleKey(0);

#[derive(Default)]
struct Loader {
    pause: Cell<Option<(Boundary, Action)>>,
    visits: Cell<usize>,
    cancelled: Cell<bool>,
    live: Rc<Cell<bool>>,
}

impl Loader {
    async fn enter(&self, boundary: Boundary) -> io::Result<Action> {
        self.visits.set(self.visits.get() + 1);
        let Some((target, action)) = self.pause.get() else {
            return Ok(Action::Resume);
        };
        if target != boundary {
            return Ok(Action::Resume);
        }
        self.pause.set(None);
        let mut first = true;
        poll_fn(|cx| {
            assert!(!self.cancelled.get(), "cancelled request polled");
            if first {
                first = false;
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        if action == Action::CancelReady {
            self.cancelled.set(true);
            return Ok(Action::Resume);
        }
        if action == Action::Refuse {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(action)
    }
}

impl Host for Loader {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl ExtensionHost for Loader {}

host::implement_storage!(Loader => storage);

impl ModuleLoader for Loader {
    type Error = io::Error;
    type ModuleBuffer = Scratch;

    async fn module_buffer(&self, count: usize) -> io::Result<Scratch> {
        let slots = host::storage(count).map_err(io::Error::other)?;
        assert!(!self.live.replace(true));
        let mut scratch = Scratch {
            slots,
            other: None,
            live: Rc::clone(&self.live),
        };
        match self.enter(Boundary::Buffer).await? {
            Action::Short => {
                scratch.slots.pop().unwrap();
            }
            Action::Long => {
                scratch.slots.try_reserve(1).map_err(io::Error::other)?;
                scratch.slots.push(ModuleSlot::default());
            }
            Action::Disjoint => {
                scratch.other = Some(host::storage(count).map_err(io::Error::other)?);
            }
            Action::Resume => {}
            _ => panic!("unexpected scratch response"),
        }
        Ok(scratch)
    }

    async fn resolve(
        &self,
        from: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> io::Result<ModuleResolution> {
        match self.enter(Boundary::Resolve(from)).await? {
            Action::Deny => Ok(ModuleResolution::Denied),
            Action::Reject => Ok(ModuleResolution::Rejected(ErrorKind::Syntax)),
            Action::Outside => Ok(ModuleResolution::Module(ModuleKey(u32::MAX))),
            Action::Resume => {
                assert_eq!(request.attributes(), 0);
                let key = from.0 + 1;
                assert!(
                    request
                        .specifier()
                        .unwrap()
                        .eq(key.to_string().encode_utf16())
                );
                Ok(ModuleResolution::Module(ModuleKey(key)))
            }
            _ => panic!("unexpected resolver response"),
        }
    }
}

struct Scratch {
    slots: Vec<ModuleSlot>,
    other: Option<Vec<ModuleSlot>>,
    live: Rc<Cell<bool>>,
}

impl AsRef<[ModuleSlot]> for Scratch {
    fn as_ref(&self) -> &[ModuleSlot] {
        &self.slots
    }
}

impl AsMut<[ModuleSlot]> for Scratch {
    fn as_mut(&mut self) -> &mut [ModuleSlot] {
        self.other.as_mut().unwrap_or(&mut self.slots)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(self.live.replace(false));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Buffer,
    Resolve(ModuleKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Resume,
    Drop,
    Cancel,
    CancelReady,
    Refuse,
    Short,
    Long,
    Disjoint,
    Deny,
    Reject,
    Outside,
}

impl Action {
    fn check(self, result: Result<Value, ModuleError<io::Error>>) {
        match result {
            Ok(Value::Undefined) => assert_eq!(self, Self::Resume),
            Err(ModuleError::Link(ErrorKind::Syntax)) => assert_eq!(self, Self::Reject),
            Err(ModuleError::Execution(ExecutionError::Fault(error))) => match error {
                Fault::Capacity => {
                    assert!(matches!(self, Self::Short | Self::Long | Self::Disjoint))
                }
                Fault::Host(error) => {
                    assert_eq!(self, Self::Refuse);
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                }
                Fault::MissingCapability(Capability::ModuleLoader) => {
                    assert_eq!(self, Self::Deny)
                }
                Fault::InvalidState => assert_eq!(self, Self::Outside),
                Fault::Cancelled => assert!(matches!(self, Self::Cancel | Self::CancelReady)),
                other => panic!("{self:?} {other:?}"),
            },
            other => panic!("{self:?} {other:?}"),
        }
    }
}

fn registry() -> [Program<Vec<u8>>; 3] {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    [
        "import {x,inc} from '1';import '1';globalThis.read=()=>x;globalThis.next=inc;",
        "export {x,inc} from '2';",
        "export let x=40; export function inc(){return ++x;}",
    ]
    .map(|text| run(compile(&Local, text, options, &Policy::default())).unwrap())
}

fn script(realm: &Realm<'_, Loader>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap()
}

fn trial(programs: &[Program<Vec<u8>>], policy: &Policy, boundary: Boundary, action: Action) {
    let host = Loader::default();
    let realm = Realm::new(&host, policy);
    run(realm.execute_module(ROOT, programs, &host)).unwrap();
    assert_eq!(host.visits.get(), 3);
    assert_eq!(
        script(&realm, "let first=read; next()"),
        Value::Number(41.0)
    );
    let mut original = Output::new(Encoding::Fixed);
    let before = realm.snapshot(&mut original).unwrap();
    host.pause.set(Some((boundary, action)));
    {
        let mut operation = pin!(realm.execute_module(ROOT, programs, &host));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(operation.as_mut().poll(&mut cx).is_pending());
        assert!(host.live.get());
        let visits = host.visits.get();
        assert!(matches!(
            realm.snapshot(&mut Output::new(Encoding::Fixed)),
            Err(SnapshotError::Busy)
        ));
        assert!(matches!(
            run(realm.execute_module(ROOT, programs, &host)),
            Err(ModuleError::Execution(ExecutionError::Busy))
        ));
        assert_eq!(host.visits.get(), visits);
        if action != Action::Drop {
            host.cancelled.set(action == Action::Cancel);
            let Poll::Ready(result) = operation.as_mut().poll(&mut cx) else {
                panic!("loader suspended twice")
            };
            action.check(result);
        }
    }
    assert!(!host.live.get());
    if matches!(action, Action::Cancel | Action::CancelReady) {
        host.cancelled.set(false);
        assert!(matches!(
            run(realm.execute_module(ROOT, programs, &host)),
            Err(ModuleError::Execution(ExecutionError::Fault(
                Fault::Cancelled
            )))
        ));
        // Recovery requires the embedder to authorize a distinct instance.
        let fresh = run(Realm::restore(
            &host,
            policy,
            &before,
            &mut original.input(),
        ))
        .unwrap();
        assert_eq!(script(&fresh, "first()"), Value::Number(41.0));
        run(fresh.execute_module(ROOT, programs, &host)).unwrap();
        assert_eq!(script(&fresh, "first()-read()"), Value::Number(1.0));
    } else {
        if action != Action::Resume {
            let mut current = Output::new(Encoding::Fixed);
            let after = realm.snapshot(&mut current).unwrap();
            assert!(
                original.bytes() == current.bytes(),
                "{boundary:?} {action:?}"
            );
            assert!(after.budget().used(Resource::Fuel) > before.budget().used(Resource::Fuel));
            for resource in [
                Resource::Modules,
                Resource::HostOperations,
                Resource::MemoryBytes,
            ] {
                assert_eq!(
                    after.budget().used(resource),
                    before.budget().used(resource)
                );
            }
            run(realm.execute_module(ROOT, programs, &host)).unwrap();
        }
        assert_eq!(
            script(&realm, "next(); next(); first()*100+read()"),
            Value::Number(4142.0)
        );
    }
    assert!(!host.live.get());
}

/// Abandoning a suspended request releases its scratch and preserves older
/// imports. Cancellation latches, and clean retries pay for the work done.
#[test]
fn suspended_requests() {
    let programs = registry();
    let common = [
        Action::Refuse,
        Action::Drop,
        Action::Cancel,
        Action::CancelReady,
        Action::Resume,
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        for boundary in [
            Boundary::Buffer,
            Boundary::Resolve(ROOT),
            Boundary::Resolve(ModuleKey(1)),
        ] {
            let specific = match boundary {
                Boundary::Buffer => [Action::Short, Action::Long, Action::Disjoint],
                Boundary::Resolve(_) => [Action::Deny, Action::Reject, Action::Outside],
            };
            for action in common.into_iter().chain(specific) {
                trial(&programs, &policy, boundary, action);
            }
        }
    }
}

/// Reject a zero allowance before invoking either loader service.
#[test]
fn zero_limits() {
    let programs = registry();
    let host = Loader::default();
    for policy in [Policy::default(), Policy::permissive()] {
        for resource in [
            Resource::SourceBytes,
            Resource::BytecodeBytes,
            Resource::VerifyWork,
            Resource::Fuel,
            Resource::Modules,
            Resource::HostOperations,
            Resource::MemoryBytes,
        ] {
            let mut restricted = policy.clone();
            restricted.set(resource, Limit::Finite(0));
            let realm = Realm::new(&host, &restricted);
            assert!(matches!(
                run(realm.execute_module(ROOT, &programs, &host)),
                Err(ModuleError::Execution(ExecutionError::Fault(Fault::Exhausted(r)))) if r == resource
            ));
            assert_eq!(host.visits.get(), 0);
        }
    }
}
