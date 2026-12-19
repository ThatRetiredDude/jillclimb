#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::fmt;
use std::future::{Future, pending};
use std::ops::Range;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_environment::{
    Assignment, BindingId, BindingKind, EnvironmentAccess, EnvironmentHost, EnvironmentId,
    EnvironmentSlot, NameSource, TailScopes,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource, live};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_value::{CodeId, ObjectId, StringId, Value};

const GLOBAL: EnvironmentId = EnvironmentId::GLOBAL;
const X: StringId = StringId::new(0);
const Y: StringId = StringId::new(1);

type Environments = jillclimb_environment::Environments<TestHost>;

#[derive(Default)]
struct TestHost {
    cancelled: AtomicBool,
    checks: AtomicUsize,
    secondary: AtomicBool,
    response: Mutex<Response>,
    views: Arc<Mutex<Option<usize>>>,
    exposed: Arc<Mutex<View>>,
    panic_on_drop: Arc<AtomicBool>,
}

struct Children(bool);

impl jillclimb_realm_permission::SecondaryRealmPermission for Children {
    fn granted(&self) -> bool {
        self.0
    }
}

impl jillclimb_realm_permission::SecondaryRealmHost for TestHost {
    type Realms = Children;

    fn secondary_realms(&self) -> &Self::Realms {
        if self.secondary.load(Relaxed) {
            &Children(true)
        } else {
            &Children(false)
        }
    }
}

impl Host for TestHost {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        self.checks.fetch_add(1, Relaxed);
        self.cancelled.load(Relaxed) || *self.views.lock().unwrap() == Some(0)
    }
}

impl EnvironmentAccess for TestHost {
    type EnvironmentError = <Self as Host>::Error;
    type EnvironmentStorage = Self;

    fn environment_provider(&self) -> &Self::EnvironmentStorage {
        self
    }
}

impl EnvironmentHost for TestHost {
    type Error = <Self as Host>::Error;
    type EnvironmentBuffer = Buffer;

    async fn environment_buffer(
        &self,
        slots: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        let response = *self.response.lock().unwrap();
        let count = match response {
            Response::Ready => slots,
            Response::Short => slots - 1,
            Response::Long => slots + 1,
            Response::Refused => return Err(fmt::Error),
            Response::Pending => return pending().await,
        };
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(count + 1)
            .map_err(|_| fmt::Error)?;
        buffer.resize(count + 1, EnvironmentSlot::default());
        Ok(Buffer {
            data: buffer,
            stale: Vec::new(),
            views: Arc::clone(&self.views),
            exposed: Arc::clone(&self.exposed),
            panic_on_drop: Arc::clone(&self.panic_on_drop),
        })
    }
}

struct Buffer {
    data: Vec<EnvironmentSlot>,
    stale: Vec<EnvironmentSlot>,
    views: Arc<Mutex<Option<usize>>>,
    exposed: Arc<Mutex<View>>,
    panic_on_drop: Arc<AtomicBool>,
}

impl Buffer {
    fn range(&self, write: bool) -> Range<usize> {
        let mut view = self.exposed.lock().unwrap();
        let shift = match *view {
            View::Length(len) => return 0..len,
            View::ResizeAfterWrite(len) => {
                if write {
                    *view = View::Length(len);
                }
                false
            }
            View::Original | View::Capture | View::Stale => false,
            View::ShiftReadOnce => {
                if !write {
                    *view = View::Original;
                }
                !write
            }
            View::ShiftRead => !write,
            View::ShiftWrite => write,
            View::ShiftBoth => true,
            View::Pulse => {
                *self.views.lock().unwrap() = (!write).then_some(0);
                false
            }
        };
        if shift {
            1..self.data.len()
        } else {
            0..self.data.len() - 1
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        assert!(
            !self.panic_on_drop.swap(false, Relaxed),
            "retiring lexical storage"
        );
    }
}

impl AsRef<[EnvironmentSlot]> for Buffer {
    fn as_ref(&self) -> &[EnvironmentSlot] {
        if matches!(*self.exposed.lock().unwrap(), View::Stale) {
            return &self.stale;
        }
        &self.data[self.range(false)]
    }
}

impl AsMut<[EnvironmentSlot]> for Buffer {
    fn as_mut(&mut self) -> &mut [EnvironmentSlot] {
        if let Some(n) = self.views.lock().unwrap().as_mut() {
            *n = n.saturating_sub(1);
        }
        let range = self.range(true);
        match *self.exposed.lock().unwrap() {
            View::Capture => self.stale = self.data[range.clone()].to_vec(),
            View::Stale => return &mut self.stale,
            _ => {}
        }
        &mut self.data[range]
    }
}

/// Shifted views deliberately violate the host's stable-storage contract
/// while preserving the advertised capacity.
#[derive(Default)]
enum View {
    #[default]
    Original,
    Length(usize),
    ResizeAfterWrite(usize),
    ShiftRead,
    ShiftReadOnce,
    ShiftWrite,
    ShiftBoth,
    Pulse,
    Capture,
    Stale,
}

#[derive(Default, Clone, Copy)]
enum Response {
    #[default]
    Ready,
    Short,
    Long,
    Refused,
    Pending,
}

#[derive(Default, Clone)]
struct Tape(VecDeque<Atom>);

impl Writer for Tape {
    type Error = Infallible;

    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Tape {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(self.0.pop_front())
    }
}

struct Interruptible {
    tape: Tape,
    stop: Option<usize>,
}

impl Writer for Interruptible {
    type Error = Interrupted;

    fn write(&mut self, atom: Atom) -> Result<(), Interrupted> {
        let count = self.tape.0.len();
        if self.stop == Some(count) {
            return Err(Interrupted([count; 12]));
        }
        self.tape.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Interruptible {
    type Error = Interrupted;

    fn read(&mut self) -> Result<Option<Atom>, Interrupted> {
        let remaining = self.tape.0.len();
        if self.stop == Some(remaining) {
            return Err(Interrupted([remaining; 12]));
        }
        Ok(self.tape.0.pop_front())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Interrupted([usize; 12]);

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("interrupted snapshot")
    }
}

impl std::error::Error for Interrupted {}

fn check_export_prefixes(host: &TestHost, budget: &Budget, env: &Environments, expected: &[Atom]) {
    for prefix in 0..=expected.len() {
        let mut sink = Interruptible {
            tape: Tape::default(),
            stop: Some(prefix),
        };
        let result = (|| {
            let mut out = Encoder::new(host, &mut sink, budget, 1)?;
            env.write_snapshot(&mut out)?;
            out.finish()
        })();
        if prefix == expected.len() {
            assert!(result.is_ok());
        } else {
            assert_eq!(
                result.err(),
                Some(SnapshotError::Codec(Interrupted([prefix; 12])))
            );
        }
        assert_eq!(sink.tape.0.make_contiguous(), &expected[..prefix]);
    }
}

/// Function and binding variants retain their field order. Refusing any
/// field returns the original codec error and leaves a full retry possible.
#[test]
fn scope_snapshot_preserves_each_prefix_on_refusal() {
    use Atom::{U8, U32};
    use jillclimb_value::{ExportId, ParameterId};

    let records: &[&[Atom]] = &[
        &[U32(1), U32(8), U32(8)],
        &[U8(7), U32(0), U32(31), U8(1), U8(1), U32(32)],
        &[U8(6), U32(1), U32(0), U32(10)],
        &[U8(10), U32(1), U32(31), U32(32)],
        &[U8(0), U32(0), U8(1), U32(7), U8(1), U32(33)],
        &[U8(12), U32(4), U32(1), U32(101)],
        &[U8(4), U32(0), U32(0), U32(5), U8(0)],
        &[U8(17), U32(3), U8(0)],
        &[U8(1), U32(7), U32(0), U8(1), U8(2)],
    ];
    let expected = records.concat();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 8)).unwrap();
        let callee = ObjectId::new(31);
        let target = ObjectId::new(32);
        let call = env
            .nest_callee(
                &host,
                &mut budget,
                GLOBAL,
                callee,
                Value::Null,
                Some(target),
            )
            .unwrap();
        let parameter = env
            .create(&host, &mut budget, call, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, parameter, Value::Null)
            .unwrap();
        done(
            env.map_arguments(&host, &mut budget, call, |_: &mut Budget, _| {
                Ok(ParameterId::new(10))
            }),
        )
        .unwrap();
        let derived = env
            .nest_derived(&host, &mut budget, call, callee, target)
            .unwrap();
        let module = env.nest_module(&host, &mut budget, 7).unwrap();
        env.start_module(&host, &mut budget, module, 7, ObjectId::new(33))
            .unwrap();
        let export = env
            .create(&host, &mut budget, module, Y, BindingKind::Immutable)
            .unwrap();
        env.link_export(&host, &mut budget, export, ExportId::new(101).unwrap())
            .unwrap();
        env.create(&host, &mut budget, GLOBAL, X, BindingKind::Import(export))
            .unwrap();
        let catch = env.nest_catch(&host, &mut budget, derived).unwrap();
        let local = env
            .create(&host, &mut budget, catch, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, local, Value::Boolean(false))
            .unwrap();
        check_export_prefixes(&host, &budget, &env, &expected);
        assert_eq!(env.get(local), Ok(Some(Value::Boolean(false))));
    }
}

/// A restored closure reads the same live import and inherited function
/// receiver. The original and restored cells are independently mutable.
#[test]
fn restore_capture_and_alias() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 8)).unwrap();
    let cell = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    let target = ObjectId::new(7);
    let outer = env
        .nest_callee(
            &host,
            &mut budget,
            GLOBAL,
            target,
            Value::Number(-0.0),
            Some(target),
        )
        .unwrap();
    let alias = env
        .create(&host, &mut budget, outer, Y, BindingKind::Import(cell))
        .unwrap();
    let child = env.nest_checked(&host, &mut budget, outer).unwrap();
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();

    for (accept_values, accept_ctor) in [(false, true), (true, false)] {
        let mut data = tape.clone();
        let (mut input, mut restored) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let result = done(Environments::read_mapped_snapshot(
            &host,
            &mut restored,
            &mut input,
            |_| accept_values,
            |_, _| Ok(accept_ctor),
            |_| false,
            |_, id, _| id == target,
        ));
        assert_eq!(
            result.err(),
            Some(SnapshotError::Record(SnapshotRecordError::Reference))
        );
        assert_eq!(restored.used(Resource::MemoryBytes), 0);
    }
    let (mut input, mut restored) =
        Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let mut copy = done(Environments::read_mapped_snapshot(
        &host,
        &mut restored,
        &mut input,
        |_| true,
        |_, id| Ok(id == target),
        |_| false,
        |_, id, _| id == target,
    ))
    .unwrap();
    input.finish().unwrap();
    for &resource in Resource::ALL {
        assert_eq!(restored.used(resource), budget.used(resource));
    }
    assert_eq!(
        copy.resolve(&host, &mut restored, child, Y).unwrap(),
        Some(alias)
    );
    assert_eq!(copy.get(alias).unwrap(), None);
    copy.initialize(&host, &mut restored, cell, Value::Number(8.0))
        .unwrap();
    assert_eq!(copy.get(alias).unwrap(), Some(Value::Number(8.0)));
    assert_eq!(env.get(cell).unwrap(), None);
    let bound = copy.this(&host, &mut restored, child).unwrap().unwrap();
    assert_eq!(bound.new_target, Some(target));
    assert!(bound.receiver().unwrap().same_value(Value::Number(-0.0)));
}

fn alias_snapshot(host: &TestHost, policy: &Policy) -> (Checkpoint, Tape) {
    let mut budget = Budget::new(policy);
    let mut env = Environments::new();
    done(env.reserve(host, &mut budget, 3)).unwrap();
    let cell = env
        .create(host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    let scope = env.nest_checked(host, &mut budget, GLOBAL).unwrap();
    env.create(host, &mut budget, scope, Y, BindingKind::Import(cell))
        .unwrap();
    let mut tape = Tape::default();
    let mut out = Encoder::new(host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    (out.finish().unwrap(), tape)
}

/// A receiving buffer may change after two provisional records. Both a
/// shorter and longer final view fail, and a clean retry starts from zero.
#[test]
fn alias_restore_rechecks_provisional_views() {
    let host = TestHost::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let (checkpoint, tape) = alias_snapshot(&host, &policy);
        for width in [2, 4, 3] {
            let mut tape = tape.clone();
            let (mut input, mut budget) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let result = done(Environments::read_snapshot(
                &host,
                &mut budget,
                &mut input,
                |value| {
                    if value == Value::String(Y) {
                        *host.exposed.lock().unwrap() = View::Length(width);
                    }
                    true
                },
                |_| false,
            ));
            *host.exposed.lock().unwrap() = View::Original;
            if width == 3 {
                let env = result.unwrap();
                input.reconcile(&budget).unwrap();
                input.finish().unwrap();
                assert_eq!(env.environment(2).unwrap().index(), 2);
            } else {
                assert_eq!(result.err(), Some(SnapshotError::Fault(Fault::Capacity)));
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// A 96-byte codec failure at any section field releases staged storage
/// and preserves its payload. A fresh retry also fits this OS thread.
#[test]
fn alias_restore_with_wide_codec_errors() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let host = TestHost::default();
            for policy in [Policy::default(), Policy::permissive()] {
                let (checkpoint, tape) = alias_snapshot(&host, &policy);
                for stop in (1..tape.0.len()).map(Some).chain([None]) {
                    let mut reader = Interruptible {
                        tape: tape.clone(),
                        stop,
                    };
                    let (mut input, mut budget) =
                        Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
                    let future = Environments::read_snapshot(
                        &host,
                        &mut budget,
                        &mut input,
                        |_| true,
                        |_| false,
                    );
                    assert!(size_of_val(&future) <= 1024);
                    let result = done(future);
                    assert_eq!(
                        budget.used(Resource::Fuel),
                        checkpoint.budget().used(Resource::Fuel)
                    );
                    if let Some(remaining) = stop {
                        assert_eq!(
                            result.err(),
                            Some(SnapshotError::Codec(Interrupted([remaining; 12])))
                        );
                        assert_eq!(budget.used(Resource::MemoryBytes), 0);
                    } else {
                        let env = result.unwrap();
                        input.reconcile(&budget).unwrap();
                        input.finish().unwrap();
                        let scope = env.environment(2).unwrap();
                        let alias = env.resolve(&host, &mut budget, scope, Y).unwrap().unwrap();
                        assert_eq!(alias.index(), 3);
                        assert_eq!(env.get(alias).unwrap(), None);
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Malformed binding owners and targets fail before publication. Refusal,
/// cancellation and abandoned allocations release provisional storage.
#[test]
fn restore_rejects_malformed_and_releases_partial_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut env = Environments::new();
        let mut budget = Budget::new(&policy);
        done(env.reserve(&host, &mut budget, 2)).unwrap();
        let cell = env
            .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
            .unwrap();
        env.create(&host, &mut budget, GLOBAL, Y, BindingKind::Import(cell))
            .unwrap();
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        // capacity, first owner, alias owner, duplicate name, zero / self target
        for (pos, n) in [(1, u32::MAX), (4, 1), (8, 1), (9, 0), (10, 0), (10, 2)] {
            let mut data = tape.clone();
            data.0[pos] = Atom::U32(n);
            let (mut input, mut staged) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let result = done(Environments::read_snapshot(
                &host,
                &mut staged,
                &mut input,
                |_| true,
                |_| false,
            ));
            let expected = match pos {
                1 => SnapshotError::Record(SnapshotRecordError::Usage(Resource::MemoryBytes)),
                4 | 8 => SnapshotError::Record(SnapshotRecordError::Reference),
                _ => SnapshotError::Invalid,
            };
            assert_eq!(result.err(), Some(expected), "field {pos}");
            assert_eq!(staged.used(Resource::MemoryBytes), 0);
        }
        for (response, cancel) in [
            (Response::Short, false),
            (Response::Long, false),
            (Response::Refused, false),
            (Response::Pending, false),
            (Response::Pending, true),
        ] {
            let mut data = tape.clone();
            let (mut input, mut staged) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            *host.response.lock().unwrap() = response;
            {
                let mut task = pin!(Environments::read_snapshot(
                    &host,
                    &mut staged,
                    &mut input,
                    |_| true,
                    |_| false
                ));
                let mut cx = Context::from_waker(Waker::noop());
                let result = task.as_mut().poll(&mut cx);
                match response {
                    Response::Short | Response::Long => assert!(matches!(
                        result,
                        Poll::Ready(Err(SnapshotError::Fault(Fault::Capacity)))
                    )),
                    Response::Refused => assert!(matches!(
                        result,
                        Poll::Ready(Err(SnapshotError::Fault(Fault::Host(_))))
                    )),
                    Response::Pending => {
                        assert!(result.is_pending());
                        if cancel {
                            host.cancelled.store(true, Relaxed);
                            assert!(matches!(
                                task.poll(&mut cx),
                                Poll::Ready(Err(SnapshotError::Fault(Fault::Cancelled)))
                            ));
                            host.cancelled.store(false, Relaxed);
                        }
                    }
                    Response::Ready => unreachable!(),
                }
            }
            *host.response.lock().unwrap() = Response::Ready;
            assert_eq!(staged.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Restored ordinary and private names retain their scope. Invalid owners
/// and binding tags release provisional storage.
#[test]
fn restore_name_chains() {
    use jillclimb_environment::SnapshotLink;

    for policy in [Policy::default(), Policy::permissive()] {
        for private in [false, true] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 4)).unwrap();
            let object = ObjectId::new(1);
            let with = env.nest_with(&host, &mut budget, GLOBAL, object).unwrap();
            let scope = env.nest_checked(&host, &mut budget, with).unwrap();
            let mut batch = env.declarations(scope).unwrap();
            let names = [(X, BindingKind::Immutable), (Y, BindingKind::FunctionName)];
            for (name, kind) in names {
                if private {
                    batch.private(&host, &mut budget, name).unwrap().unwrap();
                } else {
                    batch
                        .create(&host, &mut budget, name, kind, None)
                        .unwrap()
                        .unwrap();
                }
            }
            batch.commit(&host, &mut budget).unwrap();
            let mut data = Tape::default();
            let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
            env.write_snapshot(&mut out).unwrap();
            let checkpoint = out.finish().unwrap();

            // The with scope precedes the two declarations. An in-range
            // index for that scope is still an invalid declaration owner.
            assert_eq!(data.0[9], Atom::U8(if private { 9 } else { 2 }));
            assert_eq!(data.0[10], Atom::U32(scope.index()));
            let second_name = if private { 14 } else { 15 };
            assert_eq!(data.0[11], Atom::U32(X.index()));
            assert_eq!(data.0[second_name], Atom::U32(Y.index()));
            for edit in [
                Some((1, Atom::U32(3))),
                Some((9, Atom::U8(255))),
                Some((10, Atom::U32(with.index()))),
                Some((second_name, Atom::U32(X.index()))),
                None,
            ] {
                let mut tape = data.clone();
                if let Some((pos, field)) = edit {
                    tape.0[pos] = field;
                }
                let (mut input, mut staged) =
                    Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
                let result = done(Environments::read_linked_snapshot(
                    &host,
                    &mut staged,
                    &mut input,
                    |v| Ok([Value::String(X), Value::String(Y), Value::Object(object)].contains(&v)),
                    |_, _| Ok(false),
                    |link| Ok(private && matches!(link, SnapshotLink::PrivateName(X | Y))),
                    |_, _, _| Ok(false),
                ));
                if edit.is_some() {
                    assert!(matches!(result, Err(SnapshotError::Invalid)));
                } else {
                    let copy = result.unwrap();
                    input.finish().unwrap();
                    assert_eq!(copy.with_object(with), Ok(Some(object)));
                    for (name, kind) in names {
                        if private {
                            let id = copy
                                .resolve_private(&host, &mut staged, scope, name)
                                .unwrap()
                                .unwrap();
                            assert_eq!(copy.check_private(id), Ok((scope, name)));
                        } else {
                            let id = copy.own(&host, &mut staged, scope, name).unwrap().unwrap();
                            assert_eq!(copy.binding_kind(id), Ok(kind));
                        }
                    }
                    continue;
                }
                assert_eq!(staged.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// A private name and an ordinary binding may share a spelling. A refused
/// private link must discard the earlier staged binding and permit retry.
#[test]
fn restoring_independent_name_chains_is_atomic() {
    use jillclimb_environment::SnapshotLink;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let mut batch = env.declarations(scope).unwrap();
        let value = Value::Number(13.0);
        batch
            .create(&host, &mut budget, X, BindingKind::Mutable, Some(value))
            .unwrap()
            .unwrap();
        batch.private(&host, &mut budget, X).unwrap().unwrap();
        batch.commit(&host, &mut budget).unwrap();
        let binding = env.own(&host, &mut budget, scope, X).unwrap().unwrap();
        let private = env
            .resolve_private(&host, &mut budget, scope, X)
            .unwrap()
            .unwrap();

        let mut data = Tape::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        for refuse in [true, false] {
            let mut tape = data.clone();
            let (mut input, mut staged) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let mut called = false;
            let result = done(Environments::read_linked_snapshot(
                &host,
                &mut staged,
                &mut input,
                |v| Ok(v == Value::String(X) || v == value),
                |_, _| Ok(false),
                |link| {
                    assert!(matches!(link, SnapshotLink::PrivateName(X)));
                    assert!(!called);
                    called = true;
                    if refuse {
                        Err(Fault::Capacity)
                    } else {
                        Ok(true)
                    }
                },
                |_, _, _| Ok(false),
            ));
            assert!(called);
            assert_eq!(staged.used(Resource::Fuel), budget.used(Resource::Fuel));

            if refuse {
                assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
                assert_eq!(staged.used(Resource::MemoryBytes), 0);
                continue;
            }
            let copy = result.unwrap();
            input.reconcile(&staged).unwrap();
            input.finish().unwrap();
            assert_eq!(copy.own(&host, &mut staged, scope, X), Ok(Some(binding)));
            assert_eq!(copy.get(binding), Ok(Some(value)));
            assert_eq!(copy.check_private(private), Ok((scope, X)));
            assert_eq!(
                copy.resolve_private(&host, &mut staged, scope, X),
                Ok(Some(private))
            );
        }
    }
}

/// An empty scope store can round-trip under zero memory and host-operation
/// limits without acquiring a buffer or validating any external links.
#[test]
fn empty_snapshot_needs_no_host_storage() {
    let host = TestHost::default();
    *host.response.lock().unwrap() = Response::Refused;
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let budget = Budget::new(&policy);
    let env = Environments::new();
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let cp = out.finish().unwrap();
    let (mut input, mut staged) = Decoder::new(&host, &mut tape, &cp, &policy, 1).unwrap();
    let copy = done(Environments::read_snapshot(
        &host,
        &mut staged,
        &mut input,
        |_| false,
        |_| false,
    ))
    .unwrap();
    copy.check_parameters(&mut input, |_, _, _| panic!("unexpected parameter"))
        .unwrap();
    copy.check_realm_scopes(&mut input, |_, _| panic!("unexpected module"))
        .unwrap();
    input.finish().unwrap();
    assert_eq!(copy.outer(GLOBAL), Ok(None));
    assert_eq!(copy.environment(1), Err(Fault::InvalidState));
    assert_eq!(staged.used(Resource::MemoryBytes), 0);
}

/// A linked secondary global still needs a grant from the restoring host.
/// Malformed roots and a grant revoked during validation release all storage.
#[test]
fn secondary_scope_rechecks_restore_authority() {
    use jillclimb_environment::SnapshotLink;
    use jillclimb_policy::Capability;
    use jillclimb_value::RealmId;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        let id = RealmId::new(1);
        done(env.reserve(&host, &mut budget, 4)).unwrap();
        assert_eq!(
            env.create_global(&host, &mut budget, RealmId::PRIMARY),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.create_global(&host, &mut budget, id),
            Err(Fault::MissingCapability(Capability::SecondaryRealms))
        );
        assert_eq!(env.environment(1), Err(Fault::InvalidState));
        host.secondary.store(true, Relaxed);
        let child = env.create_global(&host, &mut budget, id).unwrap();
        let inner = env.nest_checked(&host, &mut budget, child).unwrap();
        assert_eq!(
            env.declarations(inner)
                .unwrap()
                .body_var(&host, &mut budget, X, true),
            Err(Fault::InvalidState)
        );
        for (root, value) in [(GLOBAL, Value::Null), (child, Value::Undefined)] {
            let slot = env
                .create(&host, &mut budget, root, X, BindingKind::Mutable)
                .unwrap();
            env.initialize(&host, &mut budget, slot, value).unwrap();
        }
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let cp = out.finish().unwrap();
        assert_eq!(tape.0[3], Atom::U8(16));
        // A primary-only reader cannot link a foreign global even if
        // the same host would grant a linked restore.
        let mut data = tape.clone();
        let (mut input, mut staged) = Decoder::new(&host, &mut data, &cp, &policy, 1).unwrap();
        let result = done(Environments::read_snapshot(
            &host,
            &mut staged,
            &mut input,
            |_| true,
            |_| false,
        ));
        assert_eq!(
            result.err(),
            Some(SnapshotError::Record(SnapshotRecordError::Reference))
        );
        assert_eq!(staged.used(Resource::MemoryBytes), 0);

        for (edit, revoke) in [
            (Some((4, Atom::U32(0))), false),
            (Some((4, Atom::U32(2))), false),
            (Some((5, Atom::U8(1))), false),
            (None, true),
            (None, false),
        ] {
            let fresh = TestHost::default();
            fresh.secondary.store(true, Relaxed);
            let mut data = tape.clone();
            if let Some((index, atom)) = edit {
                data.0[index] = atom;
            }
            let (mut input, mut staged) = Decoder::new(&fresh, &mut data, &cp, &policy, 1).unwrap();
            let result = done(Environments::read_linked_snapshot(
                &fresh,
                &mut staged,
                &mut input,
                |v| Ok([Value::String(X), Value::Null, Value::Undefined].contains(&v)),
                |_, _| Ok(false),
                |link| {
                    if revoke {
                        fresh.secondary.store(false, Relaxed);
                    }
                    Ok(matches!(link, SnapshotLink::Global { realm, scope }
                            if realm == id && scope.get() == child.index()))
                },
                |_, _, _| Ok(false),
            ));
            if let Some((position, atom)) = edit {
                let expected = if (position, atom) == (4, Atom::U32(2)) {
                    SnapshotError::Record(SnapshotRecordError::Reference)
                } else {
                    SnapshotError::Invalid
                };
                assert_eq!(result.err(), Some(expected), "field {position}");
            } else if revoke {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::MissingCapability(
                        Capability::SecondaryRealms
                    )))
                ));
            } else {
                let copy = result.unwrap();
                input.finish().unwrap();
                assert_eq!(copy.outer(child), Ok(None));
                assert_eq!(copy.realm(inner), Ok(id));
                for (scope, expected) in [(GLOBAL, Value::Null), (inner, Value::Undefined)] {
                    let slot = copy
                        .resolve(&fresh, &mut staged, scope, X)
                        .unwrap()
                        .unwrap();
                    assert_eq!(copy.get(slot), Ok(Some(expected)));
                }
                continue;
            }
            assert_eq!(staged.used(Resource::MemoryBytes), 0);
        }
    }
}

fn done<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

/// Closures retain an outer cell after growth. An inner declaration shadows
/// it immediately, including before its initializer runs.
#[test]
fn shadowing_and_capture() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 2)).unwrap();
    let outer = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    env.initialize(&host, &mut budget, outer, Value::Number(1.0))
        .unwrap();
    let capture = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    assert_eq!(env.own(&host, &mut budget, capture, X), Ok(None));
    assert_eq!(env.resolve(&host, &mut budget, capture, X), Ok(Some(outer)));

    done(env.reserve(&host, &mut budget, 2)).unwrap();
    let block = env.nest_checked(&host, &mut budget, capture).unwrap();
    let local = env
        .create(&host, &mut budget, block, X, BindingKind::Immutable)
        .unwrap();
    assert_eq!(env.resolve(&host, &mut budget, block, X), Ok(Some(local)));
    assert_eq!(env.get(local), Ok(None));
    assert_eq!(
        env.set(&host, &mut budget, local, Value::Null, false),
        Ok(Assignment::Uninitialized)
    );
    env.initialize(&host, &mut budget, local, Value::Undefined)
        .unwrap();
    assert_eq!(env.get(local), Ok(Some(Value::Undefined)));
    assert_eq!(
        env.initialize(&host, &mut budget, local, Value::Null),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        env.set(&host, &mut budget, local, Value::Null, false),
        Ok(Assignment::Immutable)
    );
    assert_eq!(
        env.set(&host, &mut budget, outer, Value::Null, true),
        Ok(Assignment::Done)
    );
    assert_eq!(env.resolve(&host, &mut budget, capture, X), Ok(Some(outer)));
    assert_eq!(env.get(outer), Ok(Some(Value::Null)));
    assert_eq!(env.get(local), Ok(Some(Value::Undefined)));
    assert_eq!(env.outer(block), Ok(Some(capture)));
    assert_eq!(env.outer(GLOBAL), Ok(None));
}

/// A local read follows declarations in one checked view. Later reads
/// recheck storage and distinguish a bad view from a failed comparison.
#[test]
fn local_name_lookup_preserves_the_view_and_first_error() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let local = env
            .create(&host, &mut budget, scope, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, local, Value::Number(-0.0))
            .unwrap();
        env.create(&host, &mut budget, scope, Y, BindingKind::Immutable)
            .unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        let fuel = budget.used(Resource::Fuel);
        let mut names = [Y, X].into_iter();
        let found = env
            .nearby_name(&host, &mut budget, scope, 3, |_, name| {
                assert_eq!(names.next(), Some(name));
                *host.exposed.lock().unwrap() = View::Length(0);
                Ok(name == X)
            })
            .unwrap();
        assert_eq!(names.next(), None);
        assert_eq!(budget.used(Resource::Fuel), fuel + 3);
        let NameSource::Declared(operand) = found else {
            panic!("missing local")
        };
        assert_eq!(operand.name(), X);
        assert!(
            matches!(operand.into_local(), Some(Value::Number(n)) if n.to_bits() == (-0.0_f64).to_bits())
        );
        for (view, error) in [
            (View::Length(0), Fault::Capacity),
            (View::ShiftReadOnce, Fault::InvalidState),
        ] {
            *host.exposed.lock().unwrap() = view;
            let result =
                env.nearby_name(&host, &mut budget, scope, 3, |_, _| panic!("invalid view"));
            assert_eq!(result.err(), Some(error));
        }
        let result = env.nearby_name(&host, &mut budget, scope, 3, |_, name| {
            assert_eq!(name, Y);
            *host.exposed.lock().unwrap() = View::Length(0);
            Err(Fault::Host(fmt::Error))
        });
        assert_eq!(result.err(), Some(Fault::Host(fmt::Error)));
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        *host.exposed.lock().unwrap() = View::Original;
        assert_eq!(env.own(&host, &mut budget, scope, X), Ok(Some(local)));
    }
}

/// The inner name of a named function expression ignores assignment in
/// sloppy code and rejects it in strict code. Neither changes the binding.
#[test]
fn expression_name() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 1)).unwrap();
    let name = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::FunctionName)
        .unwrap();
    env.initialize(&host, &mut budget, name, Value::Null)
        .unwrap();
    assert_eq!(
        env.set(&host, &mut budget, name, Value::Undefined, false),
        Ok(Assignment::Done)
    );
    assert_eq!(
        env.set(&host, &mut budget, name, Value::Undefined, true),
        Ok(Assignment::Immutable)
    );
    assert_eq!(env.get(name), Ok(Some(Value::Null)));
}

/// An import aliases one direct cell. Initialization and later updates are
/// visible through the import; it can never be assigned or initialized.
#[test]
fn live_imports() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 4)).unwrap();
    let a = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let b = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let target = env
        .create(&host, &mut budget, a, X, BindingKind::Mutable)
        .unwrap();
    let import = env
        .create(&host, &mut budget, b, X, BindingKind::Import(target))
        .unwrap();
    assert_eq!(env.get(import), Ok(None));
    assert_eq!(
        env.set(&host, &mut budget, import, Value::Null, true),
        Ok(Assignment::Immutable)
    );
    assert_eq!(
        env.initialize(&host, &mut budget, import, Value::Null),
        Err(Fault::InvalidState)
    );
    env.initialize(&host, &mut budget, target, Value::Null)
        .unwrap();
    assert_eq!(env.get(import), Ok(Some(Value::Null)));
    assert_eq!(
        env.set(&host, &mut budget, target, Value::Undefined, true),
        Ok(Assignment::Done)
    );
    assert_eq!(env.get(import), Ok(Some(Value::Undefined)));
    assert_eq!(
        env.create(&host, &mut budget, b, Y, BindingKind::Import(import)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        env.create(&host, &mut budget, a, X, BindingKind::Immutable),
        Err(Fault::InvalidState)
    );
}

/// Scope and binding handles from independent stores can share an
/// index. Reads and writes to a record of the wrong kind must fail.
#[test]
fn mismatched_record_kinds() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut first = Environments::new();
    let mut second = Environments::new();
    done(first.reserve(&host, &mut budget, 1)).unwrap();
    done(second.reserve(&host, &mut budget, 1)).unwrap();
    let cell = first
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    let block = second.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    assert_eq!(cell.index(), block.index());
    assert_eq!(first.outer(block), Err(Fault::InvalidState));
    assert_eq!(second.get(cell), Err(Fault::InvalidState));
    assert_eq!(
        second.initialize(&host, &mut budget, cell, Value::Null),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        second.kind(block),
        Ok(jillclimb_environment::ScopeKind::Lexical)
    ));
    assert_eq!(first.get(cell), Ok(None));
}

/// A refused, malformed or dropped storage request never publishes or
/// charges a replacement. A subsequent valid growth preserves the old cell.
#[test]
fn growth_is_atomic() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        let binding = env
            .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, binding, Value::Null)
            .unwrap();
        for (response, failure) in [
            (Response::Short, Fault::Capacity),
            (Response::Long, Fault::Capacity),
            (Response::Refused, Fault::Host(fmt::Error)),
        ] {
            *host.response.lock().unwrap() = response;
            assert_eq!(done(env.reserve(&host, &mut budget, 1)), Err(failure));
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                size_of::<EnvironmentSlot>()
            );
            assert_eq!(env.get(binding), Ok(Some(Value::Null)));
        }
        *host.response.lock().unwrap() = Response::Pending;
        {
            let future = pin!(env.reserve(&host, &mut budget, 1));
            assert!(
                future
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            size_of::<EnvironmentSlot>()
        );
        *host.response.lock().unwrap() = Response::Ready;
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            2 * size_of::<EnvironmentSlot>()
        );
        assert_eq!(env.get(binding), Ok(Some(Value::Null)));
    }
}

/// Cancellation releases pending storage and latches terminal failure
/// even when all optional quotas are disabled.
#[test]
fn cancel_pending_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        *host.response.lock().unwrap() = Response::Pending;
        let mut cx = Context::from_waker(Waker::noop());
        {
            let mut future = pin!(env.reserve(&host, &mut budget, 1));
            assert!(future.as_mut().poll(&mut cx).is_pending());
            host.cancelled.store(true, Relaxed);
            assert_eq!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            );
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        host.cancelled.store(false, Relaxed);
        assert_eq!(
            done(env.reserve(&host, &mut budget, 1)),
            Err(Fault::Cancelled)
        );
    }
}

/// The live byte quota must cover both the old and the new buffers while
/// copying. Exact fits pass and one byte short fails before replacement.
#[test]
fn growth_counts_peak_bytes() {
    let host = TestHost::default();
    let width = size_of::<EnvironmentSlot>();
    for limit in [3 * width - 1, 3 * width] {
        let mut policy = Policy::permissive();
        policy.set(Resource::MemoryBytes, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        let child = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let growth = done(env.reserve(&host, &mut budget, 1));
        if limit < 3 * width {
            assert_eq!(growth, Err(Fault::Exhausted(Resource::MemoryBytes)));
            assert_eq!(budget.used(Resource::MemoryBytes), width);
        } else {
            assert_eq!(growth, Ok(()));
            assert_eq!(budget.used(Resource::MemoryBytes), 2 * width);
        }
        assert_eq!(env.outer(child), Ok(Some(GLOBAL)));
    }
}

fn single(base: EnvironmentId) -> TailScopes {
    TailScopes {
        base,
        current: base,
        depth: 0,
    }
}

fn private_scope(host: &TestHost, budget: &mut Budget) -> (Environments, EnvironmentId, BindingId) {
    let mut env = Environments::new();
    done(env.reserve(host, budget, 4)).unwrap();
    let base = env.nest_checked(host, budget, GLOBAL).unwrap();
    env.enter_private_call(host, budget, base, None, 5).unwrap();
    let cell = env
        .create(host, budget, base, X, BindingKind::Mutable)
        .unwrap();
    env.initialize(host, budget, cell, Value::Null).unwrap();
    (env, base, cell)
}

/// An older scope's reference into the proposed suffix keeps every
/// record live. A later heap allocation or a younger parent does too.
#[test]
fn retain_exposed_records() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let (mut env, base, cell) = private_scope(&host, &mut budget);
    let alias = env
        .create(&host, &mut budget, GLOBAL, Y, BindingKind::Import(cell))
        .unwrap();
    let next = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    assert_eq!(
        env.enter_private_call(&host, &mut budget, next, Some(single(base)), 5),
        Ok(next)
    );
    assert_eq!(env.get(alias), Ok(Some(Value::Null)));
    for capture in [false, true] {
        let mut budget = Budget::new(&Policy::default());
        let (mut env, base, cell) = private_scope(&host, &mut budget);
        let outer = if capture { GLOBAL } else { base };
        let next = env.nest_checked(&host, &mut budget, outer).unwrap();
        let count = if capture { 6 } else { 5 };
        assert_eq!(
            env.enter_private_call(&host, &mut budget, next, Some(single(base)), count),
            Ok(next)
        );
        assert_eq!(env.get(cell), Ok(Some(Value::Null)));
    }
}

/// Revoked views and cancellation cannot partially retire a scope or
/// refund memory for a buffer that the realm still owns.
#[test]
fn interrupted_retirement() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let (mut env, base, cell) = private_scope(&host, &mut budget);
        let next = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let reserved = budget.used(Resource::MemoryBytes);
        let capacity = reserved / size_of::<EnvironmentSlot>();
        for wrong in [capacity - 1, capacity + 1] {
            *host.exposed.lock().unwrap() = View::Length(wrong);
            assert_eq!(
                env.enter_private_call(&host, &mut budget, next, Some(single(base)), 5),
                Err(Fault::Capacity)
            );
            *host.exposed.lock().unwrap() = View::Original;
            assert_eq!(env.get(cell), Ok(Some(Value::Null)));
            assert_eq!(env.outer(next), Ok(Some(GLOBAL)));
        }
        *host.views.lock().unwrap() = Some(1);
        assert_eq!(
            env.enter_private_call(&host, &mut budget, next, Some(single(base)), 5),
            Err(Fault::Cancelled)
        );
        assert_eq!(env.get(cell), Ok(Some(Value::Null)));
        assert_eq!(env.outer(next), Ok(Some(GLOBAL)));
        assert_eq!(budget.used(Resource::MemoryBytes), reserved);
    }
}

/// A different slot at the final mutable view cannot retire a call.
/// Exposing the original call invalidates the proof for a later retry.
#[test]
fn retirement_needs_unchanged_private_records() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let (mut env, base, cell) = private_scope(&host, &mut budget);
        let next = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        assert_eq!(
            env.enter_private_call(&host, &mut budget, base, None, 5),
            Err(Fault::InvalidState)
        );
        *host.exposed.lock().unwrap() = View::ShiftWrite;
        assert_eq!(
            env.enter_private_call(&host, &mut budget, next, Some(single(base)), 5),
            Err(Fault::InvalidState)
        );
        *host.exposed.lock().unwrap() = View::Original;
        env.expose_call();
        assert_eq!(
            env.enter_private_call(&host, &mut budget, next, Some(single(base)), 5),
            Ok(next)
        );
        assert_eq!(env.get(cell), Ok(Some(Value::Null)));
        assert_eq!(env.own(&host, &mut budget, base, X), Ok(Some(cell)));
    }
}

/// Each examined record costs fuel. Only a complete check can commit
/// the incoming scope to the retiring base.
#[test]
fn retirement_fuel() {
    for fuel in [0, 1, 2] {
        let host = TestHost::default();
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(16));
        let mut budget = Budget::new(&policy);
        let (mut env, base, cell) = private_scope(&host, &mut budget);
        let next = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let reserved = budget.used(Resource::MemoryBytes);
        let charge = 16 - budget.used(Resource::Fuel) - fuel;
        budget.charge(&host, Resource::Fuel, charge).unwrap();
        let result = env.enter_private_call(&host, &mut budget, next, Some(single(base)), 5);
        if fuel == 2 {
            assert_eq!(result, Ok(base));
            assert_eq!(env.get(cell), Err(Fault::InvalidState));
            assert_eq!(env.outer(next), Err(Fault::InvalidState));
        } else {
            assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
            assert_eq!(env.get(cell), Ok(Some(Value::Null)));
            assert_eq!(env.outer(next), Ok(Some(GLOBAL)));
        }
        assert_eq!(budget.used(Resource::MemoryBytes), reserved);
    }
}

/// No private record moves until the complete scope and binding chain
/// passes its checks on the final mutable view, within the caller's fuel.
#[test]
fn nested_retirement_fuel() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(64));
        for remaining in 0..=4 {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let (mut env, base, cell) = private_scope(&host, &mut budget);
            done(env.reserve(&host, &mut budget, 3)).unwrap();
            let current = env.nest_catch(&host, &mut budget, base).unwrap();
            let caught = env
                .create(&host, &mut budget, current, Y, BindingKind::Mutable)
                .unwrap();
            env.initialize(&host, &mut budget, caught, Value::Boolean(true))
                .unwrap();
            let next = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
            let reserved = budget.used(Resource::MemoryBytes);
            let cost = 64 - budget.used(Resource::Fuel) - remaining;
            budget.charge(&host, Resource::Fuel, cost).unwrap();
            let scopes = TailScopes {
                base,
                current,
                depth: 1,
            };
            let result = env.enter_private_call(&host, &mut budget, next, Some(scopes), 5);
            if remaining == 4 {
                assert_eq!(result, Ok(base));
                assert_eq!(env.outer(current), Err(Fault::InvalidState));
                assert_eq!(env.get(caught), Err(Fault::InvalidState));
                assert_eq!(env.get(cell), Err(Fault::InvalidState));
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                assert_eq!(env.outer(current), Ok(Some(base)));
                assert_eq!(env.get(caught), Ok(Some(Value::Boolean(true))));
                assert_eq!(env.get(cell), Ok(Some(Value::Null)));
                assert_eq!(env.outer(next), Ok(Some(GLOBAL)));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), reserved);
        }
    }
}

/// Sibling records and an outgoing frame with stale depth must never
/// authorize reuse of an activation's lexical records.
#[test]
fn retirement_requires_the_live_lexical_chain() {
    for sibling in [false, true] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let (mut env, base, cell) = private_scope(&host, &mut budget);
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        let child = env.nest_checked(&host, &mut budget, base).unwrap();
        let parent = if sibling { base } else { child };
        let current = env.nest_checked(&host, &mut budget, parent).unwrap();
        let next = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let scopes = TailScopes {
            base,
            current,
            depth: 1,
        };
        assert_eq!(
            env.enter_private_call(&host, &mut budget, next, Some(scopes), 5),
            Ok(next)
        );
        assert_eq!(env.outer(current), Ok(Some(parent)));
        assert_eq!(env.get(cell), Ok(Some(Value::Null)));
    }
}

/// Lookups visit candidate declarations only. Exact IDs survive collisions,
/// large interleaved gaps, reverse-order loop cloning and snapshot replay.
#[test]
fn indexed_declarations() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1024)).unwrap();
        let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let mut cells = Vec::new();
        for index in 0..67 {
            let name = StringId::new(2000 + index);
            let value = Value::Number(f64::from(index));
            if index >= 64 {
                // Leave large gaps in the arena between adjacent names.
                for _ in 0..(index + 189) {
                    env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
                }
            }
            let id = env
                .create(&host, &mut budget, scope, name, BindingKind::Mutable)
                .unwrap();
            env.initialize(&host, &mut budget, id, value).unwrap();
            cells.push((name, id, value));
        }
        // Sizing the clone must never spend or stop an unrelated account.
        let mut limited = policy.clone();
        limited.set(Resource::Fuel, Limit::Finite(1));
        let mut peer = Budget::new(&limited);
        assert_eq!(
            done(env.clone_scope(&host, &mut peer, scope)),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.used(Resource::Fuel), 0);
        peer.status::<Infallible>().unwrap();
        let sibling = done(env.clone_scope(&host, &mut budget, scope)).unwrap();
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();

        let mut bad = tape.clone();
        // Turn the final original declaration into a nonadjacent duplicate.
        let last = bad
            .0
            .iter_mut()
            .find(|field| **field == Atom::U32(2066))
            .unwrap();
        *last = Atom::U32(2000);
        let (mut input, mut staged) =
            Decoder::new(&host, &mut bad, &checkpoint, &policy, 1).unwrap();
        let rejected = done(Environments::read_snapshot(
            &host,
            &mut staged,
            &mut input,
            |_| true,
            |_| false,
        ));
        assert_eq!(rejected.err(), Some(SnapshotError::Invalid));
        assert_eq!(staged.used(Resource::MemoryBytes), 0);

        let (mut input, mut restored) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        let copy = done(Environments::read_snapshot(
            &host,
            &mut restored,
            &mut input,
            |_| true,
            |_| false,
        ))
        .unwrap();
        input.finish().unwrap();
        for (arena, meter) in [(&env, &mut budget), (&copy, &mut restored)] {
            for &(name, id, value) in &cells {
                let before = meter.used(Resource::Fuel);
                assert_eq!(arena.own(&host, meter, scope, name), Ok(Some(id)));
                assert!(meter.used(Resource::Fuel) - before <= 24);
                let other = arena.own(&host, meter, sibling, name).unwrap().unwrap();
                assert_ne!(id, other);
                assert_eq!(arena.get(other), Ok(Some(value)));
            }
            assert_eq!(arena.own(&host, meter, scope, X), Ok(None));
        }
        for &resource in Resource::ALL {
            assert_eq!(restored.used(resource), budget.used(resource));
        }
    }
}

/// Even reverse-ordered names in one former hash bucket must have bounded
/// insertion and restore costs. Preserve IDs, encodings and fuel exactly.
#[test]
fn colliding_lexicals() {
    let measure = |n: u32| {
        let host = TestHost::default();
        let policy = Policy::permissive();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1 + n as usize)).unwrap();
        let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        // Interning other strings first can produce this adversarial order.
        let mut names = (0..u32::MAX)
            .filter(|id| id.wrapping_mul(0x9e37_79b9) >> 30 == 0)
            .take(n as usize)
            .map(StringId::new)
            .collect::<Vec<_>>();
        names.reverse();
        let mut batch = env.declarations(scope).unwrap();
        let mut cells = Vec::new();
        for name in names {
            batch
                .create(&host, &mut budget, name, BindingKind::Mutable, None)
                .unwrap()
                .unwrap();
            cells.push(name);
        }
        batch.commit(&host, &mut budget).unwrap();
        let live = budget.used(Resource::Fuel);
        let mut data = Tape::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let mut tape = data.clone();
        host.checks.store(0, Relaxed);
        let (mut input, mut staged) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        let restored = done(Environments::read_snapshot(
            &host,
            &mut staged,
            &mut input,
            |_| true,
            |_| false,
        ))
        .unwrap();
        input.reconcile(&staged).unwrap();
        input.finish().unwrap();
        let restore = host.checks.load(Relaxed);
        let mut replay = Tape::default();
        let mut out = Encoder::new(&host, &mut replay, &staged, 1).unwrap();
        restored.write_snapshot(&mut out).unwrap();
        out.finish().unwrap();
        assert_eq!(data.0, replay.0);
        assert_eq!(staged.used(Resource::Fuel), live);
        for name in cells {
            let id = env.own(&host, &mut budget, scope, name).unwrap().unwrap();
            assert_eq!(restored.own(&host, &mut staged, scope, name), Ok(Some(id)));
        }
        assert_eq!(staged.used(Resource::Fuel), budget.used(Resource::Fuel));
        (live, restore)
    };
    let [small, large] = [256, 512].map(measure);
    assert!(
        4 * large.0 <= 11 * small.0 && 4 * large.1 <= 11 * small.1,
        "small: {small:?}, large: {large:?}"
    );
}

/// A name differing from every ancestor at the next bit needs all 32
/// edges. The last node must still participate in duplicate checks.
#[test]
fn deepest_name() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 34)).unwrap();
    let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let mut batch = env.declarations(scope).unwrap();
    for bit in 0..u32::BITS {
        batch
            .create(
                &host,
                &mut budget,
                StringId::new(1 << bit),
                BindingKind::Mutable,
                None,
            )
            .unwrap()
            .unwrap();
    }
    batch
        .create(&host, &mut budget, X, BindingKind::Mutable, None)
        .unwrap()
        .unwrap();
    assert_eq!(
        batch.create(&host, &mut budget, X, BindingKind::Mutable, None),
        Ok(None)
    );
    batch.commit(&host, &mut budget).unwrap();
    assert!(env.own(&host, &mut budget, scope, X).unwrap().is_some());
}

/// A rolled-back spelling must stay absent after its ID is reused for a
/// different branch or a different scope, including after an eval deletion.
#[test]
fn discarded_name_links() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 10)).unwrap();
    let outer = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let child = env.nest_checked(&host, &mut budget, outer).unwrap();
    let eval = {
        let mut batch = env
            .eval_declarations(&host, &mut budget, child, outer)
            .unwrap();
        batch
            .create(
                &host,
                &mut budget,
                X,
                BindingKind::EvalVar,
                Some(Value::Null),
            )
            .unwrap()
            .unwrap();
        batch.commit(&host, &mut budget).unwrap();
        env.own(&host, &mut budget, outer, X).unwrap().unwrap()
    };
    assert!(env.delete(&host, &mut budget, eval).unwrap());
    {
        let mut batch = env.declarations(outer).unwrap();
        for name in [X, Y, StringId::new(2)] {
            batch
                .create(&host, &mut budget, name, BindingKind::Mutable, None)
                .unwrap()
                .unwrap();
        }
    }
    env.create(&host, &mut budget, child, X, BindingKind::Mutable)
        .unwrap();
    let live = env
        .create(
            &host,
            &mut budget,
            outer,
            StringId::new(2),
            BindingKind::Mutable,
        )
        .unwrap();
    env.create(
        &host,
        &mut budget,
        child,
        StringId::new(2),
        BindingKind::Mutable,
    )
    .unwrap();
    for name in [X, Y] {
        assert_eq!(env.own(&host, &mut budget, outer, name), Ok(None));
        let id = env
            .create(&host, &mut budget, outer, name, BindingKind::Mutable)
            .unwrap();
        assert_eq!(env.own(&host, &mut budget, outer, name), Ok(Some(id)));
    }
    assert_eq!(
        env.own(&host, &mut budget, outer, StringId::new(2)),
        Ok(Some(live))
    );
}

/// Neither a lookup nor a staged declaration may use another scope's chain
/// if a host switches to a different, equally long buffer view.
#[test]
fn changed_binding_owner() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 4)).unwrap();
    let child = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let a = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    let b = env
        .create(&host, &mut budget, child, X, BindingKind::Mutable)
        .unwrap();
    *host.exposed.lock().unwrap() = View::ShiftRead;
    assert_eq!(
        env.own(&host, &mut budget, GLOBAL, X),
        Err(Fault::InvalidState)
    );
    *host.exposed.lock().unwrap() = View::ShiftWrite;
    assert_eq!(
        env.create(&host, &mut budget, GLOBAL, Y, BindingKind::Mutable),
        Err(Fault::InvalidState)
    );
    *host.exposed.lock().unwrap() = View::Original;
    assert_eq!(env.own(&host, &mut budget, GLOBAL, Y), Ok(None));
    assert_eq!(env.own(&host, &mut budget, GLOBAL, X), Ok(Some(a)));
    assert_eq!(env.own(&host, &mut budget, child, X), Ok(Some(b)));
    let y = env
        .create(&host, &mut budget, GLOBAL, Y, BindingKind::Mutable)
        .unwrap();
    assert_eq!(y.index(), 4);
    assert_eq!(env.resolve(&host, &mut budget, child, Y), Ok(Some(y)));
}

/// Deep parent traversal and destruction use constant stack space. Every
/// visited scope costs fuel, including those without local bindings.
#[test]
fn deep_empty_scopes() {
    let host = TestHost::default();
    let depth = 100_000;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(depth + 1));
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, depth)).unwrap();
    let mut scope = GLOBAL;
    for _ in 0..depth {
        scope = env.nest_checked(&host, &mut budget, scope).unwrap();
    }
    assert_eq!(env.resolve(&host, &mut budget, scope, X), Ok(None));
    assert_eq!(budget.used(Resource::Fuel), depth + 1);
    assert_eq!(
        env.resolve(&host, &mut budget, scope, X),
        Err(Fault::Exhausted(Resource::Fuel))
    );
}

/// Unpublished declarations disappear together. Per-iteration cells
/// share a parent but preserve independently captured values.
#[test]
fn loop_scope() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 3)).unwrap();
    let first = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    {
        let mut group = env.declarations(first).unwrap();
        group
            .create(&host, &mut budget, Y, BindingKind::Immutable, None)
            .unwrap();
        assert!(group.contains(&host, &mut budget, Y).unwrap());
    }
    assert_eq!(env.own(&host, &mut budget, first, Y), Ok(None));
    let old = env
        .create(&host, &mut budget, first, X, BindingKind::Mutable)
        .unwrap();
    assert_eq!(
        done(env.clone_scope(&host, &mut budget, first)),
        Err(Fault::InvalidState)
    );
    env.initialize(&host, &mut budget, old, Value::Null)
        .unwrap();
    let next = done(env.clone_scope(&host, &mut budget, first)).unwrap();
    assert_eq!(env.outer(next), Ok(Some(GLOBAL)));
    let new = env.own(&host, &mut budget, next, X).unwrap().unwrap();
    assert_ne!(old, new);
    assert_eq!(env.get(new), Ok(Some(Value::Null)));
    assert_eq!(
        env.set(&host, &mut budget, new, Value::Undefined, true),
        Ok(Assignment::Done)
    );
    assert_eq!(env.get(old), Ok(Some(Value::Null)));
    assert_eq!(env.environment(old.index()), Err(Fault::InvalidState));
    assert_eq!(env.environment(next.index()), Ok(next));
}

/// Reject a changed view between staging a loop scope and copying its
/// bindings. A retry reuses the same index and leaves the original cell live.
#[test]
fn clone_rolls_back_scope_on_changed_view() {
    for policy in [Policy::default(), Policy::permissive()] {
        for wrong in [3, 5] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 4)).unwrap();
            let first = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
            let old = env
                .create(&host, &mut budget, first, X, BindingKind::Mutable)
                .unwrap();
            env.initialize(&host, &mut budget, old, Value::Null)
                .unwrap();
            let index = env.next_index().unwrap();
            let live = budget.used(Resource::MemoryBytes);
            *host.exposed.lock().unwrap() = View::ResizeAfterWrite(wrong);
            assert_eq!(
                done(env.clone_scope(&host, &mut budget, first)),
                Err(Fault::Capacity)
            );
            *host.exposed.lock().unwrap() = View::Original;
            assert_eq!(env.environment(index.get()), Err(Fault::InvalidState));
            assert_eq!(budget.used(Resource::MemoryBytes), live);
            let sibling = done(env.clone_scope(&host, &mut budget, first)).unwrap();
            assert_eq!(sibling.index(), index.get());
            let new = env.own(&host, &mut budget, sibling, X).unwrap().unwrap();
            assert_ne!(old, new);
            assert_eq!(env.get(old), Ok(Some(Value::Null)));
            assert_eq!(env.get(new), Ok(Some(Value::Null)));
        }
    }
}

/// Arrows inherit both this and new.target from the nearest function,
/// even when it binds this to undefined.
#[test]
fn function_scope() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 3)).unwrap();
    let target = Some(jillclimb_value::ObjectId::new(42));
    let base = env
        .nest_callee(
            &host,
            &mut budget,
            GLOBAL,
            ObjectId::new(42),
            Value::Undefined,
            target,
        )
        .unwrap();
    let arrow = env.nest_checked(&host, &mut budget, base).unwrap();
    let nested = env
        .nest_callee(
            &host,
            &mut budget,
            arrow,
            ObjectId::new(17),
            Value::Null,
            None,
        )
        .unwrap();
    assert_eq!(env.this(&host, &mut budget, GLOBAL), Ok(None));
    let inherited = env.this(&host, &mut budget, arrow).unwrap().unwrap();
    assert_eq!(inherited.receiver(), Some(Value::Undefined));
    assert_eq!(inherited.callee, Some(ObjectId::new(42)));
    assert_eq!(inherited.new_target, target);
    let bound = env.this(&host, &mut budget, nested).unwrap().unwrap();
    assert_eq!(bound.receiver(), Some(Value::Null));
    assert_eq!(bound.callee, Some(ObjectId::new(17)));
    assert_eq!(bound.new_target, None);
}

/// Arrows observe the same receiver before and after `super()`. Binding
/// stops at an intervening ordinary function, even if its callee matches.
#[test]
fn derived_receiver() {
    let callee = ObjectId::new(23);
    let target = ObjectId::new(12);
    let object = ObjectId::new(15);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 4)).unwrap();
        let base = env
            .nest_derived(&host, &mut budget, GLOBAL, callee, target)
            .unwrap();
        let arrow = env.nest_checked(&host, &mut budget, base).unwrap();
        let ordinary = env
            .nest_callee(&host, &mut budget, arrow, callee, Value::Undefined, None)
            .unwrap();
        let before = env.this(&host, &mut budget, arrow).unwrap().unwrap();
        assert_eq!(before.receiver(), None);
        assert_eq!(before.new_target, Some(target));
        assert_eq!(before.callee, Some(callee));
        for (scope, expected) in [(arrow, target), (ordinary, callee), (GLOBAL, callee)] {
            assert_eq!(
                env.bind_receiver(&host, &mut budget, scope, expected, object),
                Err(Fault::InvalidState)
            );
        }
        let mut peer = Budget::new(&policy);
        assert_eq!(
            env.bind_receiver(&host, &mut peer, arrow, callee, object),
            Err(Fault::InvalidState)
        );
        assert_eq!(env.this(&host, &mut budget, arrow), Ok(Some(before)));
        assert_eq!(
            env.bind_receiver(&host, &mut budget, arrow, callee, object),
            Ok(true)
        );
        assert_eq!(
            env.bind_receiver(&host, &mut budget, base, callee, target),
            Ok(false)
        );
        let after = env.this(&host, &mut budget, arrow).unwrap().unwrap();
        assert_eq!(after.receiver(), Some(Value::Object(object)));
        assert_eq!(after.new_target, Some(target));
    }
}

/// A vacant slot cannot replace a live call on export. On retry, restore
/// checks both the constructor and the callee link before the unbound
/// receiver can be initialized independently.
#[test]
fn restore_unbound_receiver() {
    let callee = ObjectId::new(21);
    let target = ObjectId::new(12);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 2)).unwrap();
        let base = env
            .nest_derived(&host, &mut budget, GLOBAL, callee, target)
            .unwrap();
        *host.exposed.lock().unwrap() = View::ShiftRead;
        let mut partial = Tape::default();
        let mut out = Encoder::new(&host, &mut partial, &budget, 1).unwrap();
        assert_eq!(
            env.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
        *host.exposed.lock().unwrap() = View::Original;
        let child = env.nest_checked(&host, &mut budget, base).unwrap();
        let mut data = Tape::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();

        let mut tape = data.clone();
        let (mut input, mut staged) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        let checked = AtomicBool::new(false);
        let owners = Arc::strong_count(&host.exposed);
        let unlinked = done(Environments::read_snapshot(
            &host,
            &mut staged,
            &mut input,
            |value| value == Value::Object(callee) || value == Value::Object(target),
            |id| {
                assert_eq!(id, target);
                assert!(!checked.swap(true, Relaxed));
                true
            },
        ));
        assert!(checked.load(Relaxed));
        assert_eq!(unlinked.err(), Some(SnapshotRecordError::Reference.into()));
        assert_eq!(staged.used(Resource::MemoryBytes), 0);

        assert_eq!(Arc::strong_count(&host.exposed), owners);

        for bad in [Some(callee), Some(target), None] {
            let mut tape = data.clone();
            let (mut input, mut staged) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let result = done(Environments::read_mapped_snapshot(
                &host,
                &mut staged,
                &mut input,
                |_| true,
                |_, id| Ok(id == target && Some(id) != bad),
                |_| false,
                |parent, id, binding| {
                    parent == GLOBAL
                        && id == callee
                        && Some(id) != bad
                        && binding.receiver().is_none()
                },
            ));
            if bad.is_some() {
                assert_eq!(
                    result.err(),
                    Some(SnapshotError::Record(SnapshotRecordError::Reference))
                );
                assert_eq!(staged.used(Resource::MemoryBytes), 0);
                continue;
            }
            let mut copy = result.unwrap();
            input.reconcile(&staged).unwrap();
            input.finish().unwrap();
            let binding = copy.this(&host, &mut staged, child).unwrap().unwrap();
            assert_eq!(Some(binding), env.this(&host, &mut budget, child).unwrap());
            assert_eq!(binding.callee, Some(callee));
            assert_eq!(binding.new_target, Some(target));
            assert_eq!(binding.receiver(), None);
            assert_eq!(
                copy.bind_receiver(&host, &mut staged, child, callee, target),
                Ok(true)
            );
            assert_eq!(
                env.this(&host, &mut budget, base)
                    .unwrap()
                    .unwrap()
                    .receiver(),
                None
            );
        }
    }
}

/// Restore validates the receiver and target before the callee's captured
/// scope. Refusal at any link survives simultaneous cancellation.
#[test]
fn restoring_calls_checks_links_in_order() {
    #[derive(Debug, PartialEq)]
    enum Check {
        Value(Value),
        Constructor(ObjectId),
        Callee(ObjectId),
    }

    let callee = ObjectId::new(12);
    let target = ObjectId::new(14);
    for policy in [Policy::default(), Policy::permissive()] {
        for receiver in [None, Some(Value::String(X))] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 2)).unwrap();
            let parent = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
            let mut checks = vec![Check::Value(Value::Object(callee))];
            let scope = if let Some(value) = receiver {
                checks.push(Check::Value(value));
                env.nest_callee(&host, &mut budget, parent, callee, value, Some(target))
            } else {
                env.nest_derived(&host, &mut budget, parent, callee, target)
            }
            .unwrap();
            checks.push(Check::Value(Value::Object(target)));
            checks.push(Check::Constructor(target));
            checks.push(Check::Callee(callee));
            let expected = env.this(&host, &mut budget, scope).unwrap().unwrap();
            let mut data = Tape::default();
            let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
            env.write_snapshot(&mut out).unwrap();
            let checkpoint = out.finish().unwrap();
            assert_eq!(data.0.back(), Some(&Atom::U32(target.index())));
            let remaining = 1;
            for refuse in 0..=checks.len() + 1 {
                // Fail each external link, then the final target read, then retry.
                let mut tape = Interruptible {
                    tape: data.clone(),
                    stop: (refuse == checks.len()).then_some(remaining),
                };
                let (mut input, mut staged) =
                    Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
                let seen = AtomicUsize::new(0);
                let check = |link| {
                    let index = seen.fetch_add(1, Relaxed);
                    assert_eq!(checks.get(index), Some(&link));
                    if index == refuse {
                        host.cancelled.store(true, Relaxed);
                        return Err(Fault::Host(fmt::Error));
                    }
                    Ok(true)
                };
                let result = done(Environments::read_linked_snapshot(
                    &host,
                    &mut staged,
                    &mut input,
                    |value| check(Check::Value(value)),
                    |_, id| Ok(check(Check::Constructor(id))?),
                    |_| panic!("unexpected scope link"),
                    |outer, id, binding| {
                        assert_eq!(outer, parent);
                        assert_eq!(*binding, expected);
                        check(Check::Callee(id))
                    },
                ));

                if refuse < checks.len() {
                    assert_eq!(
                        result.err(),
                        Some(SnapshotError::Fault(Fault::Host(fmt::Error)))
                    );
                    assert_eq!(seen.load(Relaxed), refuse + 1);
                    assert_eq!(staged.used(Resource::MemoryBytes), 0);
                    host.cancelled.store(false, Relaxed);
                } else if refuse == checks.len() {
                    assert_eq!(
                        result.err(),
                        Some(SnapshotError::Codec(Interrupted([remaining; 12])))
                    );
                    assert_eq!(seen.load(Relaxed), checks.len() - 3);
                    assert_eq!(staged.used(Resource::MemoryBytes), 0);
                } else {
                    let copy = result.unwrap();
                    input.finish().unwrap();
                    assert_eq!(seen.load(Relaxed), checks.len());
                    assert_eq!(copy.this(&host, &mut staged, scope), Ok(Some(expected)));
                }
            }
        }
    }
}

/// An index can still be in range when a host changes the view length.
/// No read, write or declaration commit may use the changed view.
#[test]
fn accepted_extent() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut env = Environments::new();
        let mut budget = Budget::new(&policy);
        done(env.reserve(&host, &mut budget, 6)).unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        let capacity = memory / size_of::<EnvironmentSlot>();
        let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let key = env
            .create(&host, &mut budget, scope, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, key, Value::Null)
            .unwrap();
        for size in [capacity - 1, capacity + 1] {
            let mut group = env.declarations(scope).unwrap();
            group.private(&host, &mut budget, Y).unwrap().unwrap();
            *host.exposed.lock().unwrap() = View::Length(size);
            assert_eq!(group.commit(&host, &mut budget), Err(Fault::Capacity));
            assert_eq!(env.get(key), Err(Fault::Capacity));
            assert_eq!(
                env.set(&host, &mut budget, key, Value::Undefined, false),
                Err(Fault::Capacity)
            );
            assert_eq!(env.nest_module(&host, &mut budget, 0), Err(Fault::Capacity));
            *host.exposed.lock().unwrap() = View::Original;
            assert_eq!(env.get(key), Ok(Some(Value::Null)));
            assert_eq!(env.resolve_private(&host, &mut budget, scope, Y), Ok(None));
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
        }
    }
}

/// A derived receiver cannot be installed if the writable slot has a
/// different new.target or is no longer a constructor scope.
#[test]
fn bind_receiver_rechecks_the_writable_record() {
    for policy in [Policy::default(), Policy::permissive()] {
        for constructor in [false, true] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 2)).unwrap();
            let callee = ObjectId::new(1);
            let target = ObjectId::new(2);
            let receiver = ObjectId::new(3);
            let base = env
                .nest_derived(&host, &mut budget, GLOBAL, callee, callee)
                .unwrap();
            let other = if constructor {
                env.nest_derived(&host, &mut budget, GLOBAL, callee, target)
                    .unwrap()
            } else {
                env.nest_checked(&host, &mut budget, GLOBAL).unwrap()
            };
            let before = env.this(&host, &mut budget, other).unwrap();
            *host.exposed.lock().unwrap() = View::ShiftWrite;
            assert_eq!(
                env.bind_receiver(&host, &mut budget, base, callee, receiver),
                Err(Fault::InvalidState)
            );
            *host.exposed.lock().unwrap() = View::Original;
            assert_eq!(env.this(&host, &mut budget, other).unwrap(), before);
            assert!(
                env.bind_receiver(&host, &mut budget, base, callee, receiver)
                    .unwrap()
            );
            let bound = env.this(&host, &mut budget, base).unwrap().unwrap();
            assert_eq!(bound.receiver(), Some(Value::Object(receiver)));
            assert_eq!(bound.new_target, Some(callee));
        }
    }
}

/// Reject a binding in place of a scope before publishing any related
/// heap changes. One and two declaration destinations must both roll back.
#[test]
fn declaration_commit_rejects_replaced_scope() {
    for policy in [Policy::default(), Policy::permissive()] {
        for split in [false, true] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 4)).unwrap();
            let parent = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
            let scope = env.nest_checked(&host, &mut budget, parent).unwrap();
            let variables = if split { parent } else { scope };
            for retry in [false, true] {
                let mut group = env
                    .eval_declarations(&host, &mut budget, scope, variables)
                    .unwrap();
                group
                    .create(&host, &mut budget, X, BindingKind::Mutable, None)
                    .unwrap()
                    .unwrap();
                group
                    .create(
                        &host,
                        &mut budget,
                        Y,
                        BindingKind::EvalVar,
                        Some(Value::Null),
                    )
                    .unwrap()
                    .unwrap();
                if retry {
                    group.commit(&host, &mut budget).unwrap();
                    assert!(env.own(&host, &mut budget, scope, X).unwrap().is_some());
                    assert!(env.own(&host, &mut budget, variables, Y).unwrap().is_some());
                } else {
                    *host.exposed.lock().unwrap() = View::ShiftWrite;
                    assert_eq!(
                        group.commit_with(&host, &mut budget, |_| panic!(
                            "published a changed scope"
                        )),
                        Err(Fault::InvalidState)
                    );
                    *host.exposed.lock().unwrap() = View::Original;
                    assert_eq!(env.own(&host, &mut budget, scope, X), Ok(None));
                    assert_eq!(env.own(&host, &mut budget, variables, Y), Ok(None));
                }
            }
        }
    }
}

/// A vacant slot under a shifted read cannot supply a private name or
/// a complete snapshot. Restoring the view retains the original owner.
#[test]
fn private_lookup_and_export_reject_replaced_slot() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        let outer = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let inner = env.nest_checked(&host, &mut budget, outer).unwrap();
        let mut group = env.declarations(inner).unwrap();
        group.private(&host, &mut budget, X).unwrap().unwrap();
        group.commit(&host, &mut budget).unwrap();
        let id = env
            .resolve_private(&host, &mut budget, inner, X)
            .unwrap()
            .unwrap();
        *host.exposed.lock().unwrap() = View::ShiftRead;
        assert_eq!(
            env.resolve_private(&host, &mut budget, outer, X),
            Err(Fault::InvalidState)
        );
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        assert!(matches!(
            env.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
        *host.exposed.lock().unwrap() = View::Original;
        assert_eq!(env.resolve_private(&host, &mut budget, outer, X), Ok(None));
        assert_eq!(
            env.resolve_private(&host, &mut budget, inner, X),
            Ok(Some(id))
        );
        assert_eq!(env.check_private(id), Ok((inner, X)));
    }
}

/// Neither a shifted class head nor an adjacent private record can
/// supply a private identity. A fresh view still finds both names.
#[test]
fn private_search_requires_the_original_slot_and_owner() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 4)).unwrap();
        let outer = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let inner = env.nest_checked(&host, &mut budget, outer).unwrap();
        let mut group = env.declarations(inner).unwrap();
        group.private(&host, &mut budget, Y).unwrap().unwrap();
        group.private(&host, &mut budget, X).unwrap().unwrap();
        group.commit(&host, &mut budget).unwrap();
        let y = env
            .resolve_private(&host, &mut budget, inner, Y)
            .unwrap()
            .unwrap();
        let x = env
            .resolve_private(&host, &mut budget, inner, X)
            .unwrap()
            .unwrap();
        *host.exposed.lock().unwrap() = View::ShiftReadOnce;
        assert_eq!(env.check_private(y), Err(Fault::InvalidState));
        *host.exposed.lock().unwrap() = View::ShiftReadOnce;
        assert_eq!(
            env.resolve_private(&host, &mut budget, outer, X),
            Err(Fault::InvalidState)
        );
        assert_eq!(env.resolve_private(&host, &mut budget, outer, X), Ok(None));
        assert_eq!(env.check_private(x), Ok((inner, X)));
        assert_eq!(env.check_private(y), Ok((inner, Y)));
        let mut group = env.declarations(inner).unwrap();
        assert_eq!(group.private(&host, &mut budget, Y), Ok(None));
    }
}

/// A restored private chain must reject an older duplicate even when
/// the immediately preceding name has a smaller interned ID.
#[test]
fn restore_rejects_a_nonadjacent_private_duplicate() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 4)).unwrap();
        let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let mut batch = env.declarations(scope).unwrap();
        for name in [Y, X, StringId::new(2)] {
            batch.private(&host, &mut budget, name).unwrap().unwrap();
        }
        batch.commit(&host, &mut budget).unwrap();
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let saved = out.finish().unwrap();
        assert_eq!(tape.0.pop_back(), Some(Atom::U32(2)));
        tape.0.push_back(Atom::U32(Y.index()));
        let (mut input, mut target) = Decoder::new(&host, &mut tape, &saved, &policy, 1).unwrap();
        let result = done(Environments::read_linked_snapshot(
            &host,
            &mut target,
            &mut input,
            |_| Ok(true),
            |_, _| Ok(false),
            |_| Ok(true),
            |_, _, _| Ok(false),
        ));
        assert_eq!(result.err(), Some(SnapshotError::Invalid));
        assert_eq!(target.used(Resource::MemoryBytes), 0);
    }
}

/// A related allocation cannot publish an intermediate environment growth
/// on refusal or cancellation. Spent work survives a safe retry.
#[test]
fn grouped_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        let id = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let bytes = size_of::<EnvironmentSlot>();
        assert_eq!(
            done(env.reserve_with(&host, &mut budget, 1, async |meter| {
                assert_eq!(meter.used(Resource::MemoryBytes), 3 * bytes);
                Err(Fault::Host(fmt::Error))
            })),
            Err(Fault::Host(fmt::Error))
        );
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        {
            let future = pin!(env.reserve_with(&host, &mut budget, 1, async |meter| {
                let _reservation = meter.reserve(&host, live::MemoryBytes, 8)?;
                pending().await
            }));
            assert!(
                future
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(budget.used(Resource::Fuel), 2);
        assert_eq!(
            env.nest_checked(&host, &mut budget, id),
            Err(Fault::Capacity)
        );
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), 2 * bytes);
        assert_eq!(env.outer(id), Ok(Some(GLOBAL)));
    }
}

/// Overflow in the requested count or record index precedes host allocation
/// and related work, even when all memory quotas are disabled.
#[test]
fn impossible_growth_preserves_scopes() {
    for policy in [Policy::default(), Policy::permissive()] {
        for additional in [usize::MAX, usize::MAX - 1] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 1)).unwrap();
            let child = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
            *host.response.lock().unwrap() = Response::Refused;
            let growth = done(env.reserve_with(&host, &mut budget, additional, async |_| {
                panic!("related work started after overflow")
            }));
            assert_eq!(growth, Err(Fault::Overflow));
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                size_of::<EnvironmentSlot>()
            );

            assert_eq!(env.outer(child), Ok(Some(GLOBAL)));
        }
    }
}

/// Growth admits related work only after copying every live scope. A quota
/// that covers just the first chunk preserves the old chain and spent fuel.
#[test]
fn grouped_growth_requires_the_complete_copy() {
    const COUNT: usize = 257;
    for preset in [Policy::default(), Policy::permissive()] {
        for fuel in [COUNT - 1, COUNT] {
            let mut policy = preset.clone();
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, COUNT)).unwrap();
            let mut scope = GLOBAL;
            for _ in 0..COUNT {
                scope = env.nest_checked(&host, &mut budget, scope).unwrap();
            }
            let mut prepared = false;
            let growth = done(env.reserve_with(&host, &mut budget, 1, async |meter| {
                assert_eq!(meter.used(Resource::Fuel), COUNT);
                prepared = true;
                Ok(())
            }));
            let bytes = COUNT * size_of::<EnvironmentSlot>();
            if fuel == COUNT {
                assert_eq!(growth, Ok(()));
                assert!(prepared);
                assert_eq!(budget.used(Resource::MemoryBytes), 2 * bytes);
                let child = env.nest_checked(&host, &mut budget, scope).unwrap();
                assert_eq!(env.outer(child), Ok(Some(scope)));
            } else {
                assert_eq!(growth, Err(Fault::Exhausted(Resource::Fuel)));
                assert!(!prepared);
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                host.cancelled.store(true, Relaxed);
                assert_eq!(budget.check(&host), Err(Fault::Exhausted(Resource::Fuel)));
            }

            assert_eq!(budget.used(Resource::Fuel), fuel);
            for _ in 0..COUNT {
                scope = env.outer(scope).unwrap().unwrap();
            }
            assert_eq!(scope, GLOBAL);
        }
    }
}

/// A default-parameter closure observes its original cell even after
/// an overlapping body variable changes. Simple parameters share that cell.
#[test]
fn body_parameter_overlap() {
    let host = TestHost::default();
    for copy in [true, false] {
        let mut budget = Budget::new(&Policy::default());
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 5)).unwrap();
        let params = env
            .nest_callee(
                &host,
                &mut budget,
                GLOBAL,
                ObjectId::new(1),
                Value::Null,
                None,
            )
            .unwrap();
        let param = env
            .create(&host, &mut budget, params, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, param, Value::Number(1.0))
            .unwrap();
        let body = env.nest_checked(&host, &mut budget, params).unwrap();
        let mut batch = env.declarations(body).unwrap();
        for name in [X, Y, X, Y] {
            batch.body_var(&host, &mut budget, name, copy).unwrap();
        }
        batch.commit(&host, &mut budget).unwrap();
        let x = env.resolve(&host, &mut budget, body, X).unwrap().unwrap();
        let y = env.resolve(&host, &mut budget, body, Y).unwrap().unwrap();
        assert_eq!(env.get(y).unwrap(), Some(Value::Undefined));
        assert_eq!(env.get(x).unwrap(), Some(Value::Number(1.0)));
        assert_eq!(x == param, !copy);
        assert_eq!(
            env.set(&host, &mut budget, x, Value::Null, true),
            Ok(Assignment::Done)
        );
        assert_eq!(
            env.get(param).unwrap(),
            Some(if copy {
                Value::Number(1.0)
            } else {
                Value::Null
            })
        );
    }
}

/// Failed linking restores every original cell. A successful mapping
/// forbids reinitialization and leaves unrelated scopes untouched.
#[test]
fn parameter_mapping_is_atomic() {
    use jillclimb_value::ParameterId;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 6)).unwrap();
        let base = env
            .nest_callee(
                &host,
                &mut budget,
                GLOBAL,
                ObjectId::new(1),
                Value::Null,
                None,
            )
            .unwrap();
        // An unmapped constant visited on the way to X must survive rollback.
        let z = StringId::new(2);
        let constant = env
            .create(&host, &mut budget, base, z, BindingKind::Immutable)
            .unwrap();
        let x = env
            .create(&host, &mut budget, base, X, BindingKind::Mutable)
            .unwrap();
        let child = env.nest_checked(&host, &mut budget, base).unwrap();
        let nested = env
            .create(&host, &mut budget, child, X, BindingKind::Mutable)
            .unwrap();
        let y = env
            .create(&host, &mut budget, base, Y, BindingKind::Mutable)
            .unwrap();
        for id in [x, y, nested] {
            env.initialize(&host, &mut budget, id, Value::Null).unwrap();
        }
        let param = ParameterId::new(8).unwrap();
        // A peer cannot install a parameter alias on this arena's cell.
        let mut peer = Budget::new(&Policy::default());
        let result = done(env.map_arguments(
            &host,
            &mut peer,
            base,
            |_: &mut Budget, name: StringId| Ok((name == X).then_some(param)),
        ));
        assert_eq!(env.parameter(x), Ok(None));
        assert_eq!(result, Err(Fault::InvalidState));
        assert_eq!(peer.used(Resource::Fuel), 0);
        assert_eq!(
            done(env.map_arguments(
                &host,
                &mut budget,
                base,
                |_: &mut Budget, name: StringId| {
                    if name == z {
                        Ok(None)
                    } else if name == X {
                        Ok(Some(param))
                    } else {
                        Err(Fault::Host(fmt::Error))
                    }
                }
            )),
            Err(Fault::Host(fmt::Error))
        );
        assert_eq!(env.binding_kind(constant), Ok(BindingKind::Immutable));
        for id in [x, y, nested] {
            assert_eq!(env.get(id).unwrap(), Some(Value::Null));
            assert_eq!(env.parameter(id).unwrap(), None);
        }
        done(env.map_arguments(
            &host,
            &mut budget,
            base,
            |_: &mut Budget, name: StringId| Ok((name == X).then_some(param)),
        ))
        .unwrap();
        assert_eq!(env.parameter(x).unwrap(), Some(param));
        assert_eq!(env.parameter(y).unwrap(), None);
        assert_eq!(env.parameter(nested).unwrap(), None);
        assert_eq!(env.get(x), Err(Fault::InvalidState));
        assert_eq!(
            env.initialize(&host, &mut budget, x, Value::Null),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.set(&host, &mut budget, x, Value::Null, false),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            done(env.map_arguments(&host, &mut budget, base, |_: &mut Budget, _| Ok(None))),
            Err(Fault::InvalidState)
        );
    }
}

/// An invalid mapped parameter rolls back earlier links. Retrying with
/// only the initialized mutable parameter preserves the other binding.
#[test]
fn reject_unmappable_parameter() {
    use jillclimb_value::ParameterId;

    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [BindingKind::Mutable, BindingKind::Immutable] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::default();
            done(env.reserve(&host, &mut budget, 3)).unwrap();
            let callee = ObjectId::new(1);
            let base = env
                .nest_callee(&host, &mut budget, GLOBAL, callee, Value::Null, None)
                .unwrap();
            let empty = |_: &mut Budget, _| -> Result<Option<ParameterId>, Fault<fmt::Error>> {
                panic!("empty scope called linker")
            };
            assert_eq!(
                done(env.map_arguments(&host, &mut budget, GLOBAL, empty)),
                Err(Fault::InvalidState)
            );
            done(env.map_arguments(&host, &mut budget, base, empty)).unwrap();
            let x = env
                .create(&host, &mut budget, base, X, BindingKind::Mutable)
                .unwrap();
            env.initialize(&host, &mut budget, x, Value::Null).unwrap();
            let y = env.create(&host, &mut budget, base, Y, kind).unwrap();
            if kind == BindingKind::Immutable {
                env.initialize(&host, &mut budget, y, Value::Boolean(true))
                    .unwrap();
            }
            let original = env.get(y).unwrap();
            assert!(!env.delete(&host, &mut budget, y).unwrap());
            let first = ParameterId::new(1).unwrap();
            let second = ParameterId::new(2).unwrap();
            let mut visited = Vec::new();
            let result = done(env.map_arguments(
                &host,
                &mut budget,
                base,
                |_: &mut Budget, name: StringId| {
                    visited.push(name);
                    Ok(Some(if name == X { first } else { second }))
                },
            ));
            assert_eq!(visited, [X, Y]);
            assert_eq!(result, Err(Fault::InvalidState));
            assert_eq!(env.parameter_count(), 0);
            assert_eq!(env.get(x), Ok(Some(Value::Null)));
            assert_eq!(env.get(y), Ok(original));
            done(env.map_arguments(
                &host,
                &mut budget,
                base,
                |_: &mut Budget, name: StringId| Ok((name == X).then_some(first)),
            ))
            .unwrap();
            assert_eq!(env.parameter_count(), 1);
            assert_eq!(env.parameter(x), Ok(Some(first)));
            assert_eq!(env.parameter(y), Ok(None));
            assert_eq!(env.get(y), Ok(original));
        }
    }
}

/// Fuel exhaustion or cancellation during linking must revert earlier
/// links even though the budget can no longer pay for new work.
#[test]
fn interrupted_parameter_mapping() {
    const WORK: usize = 64;
    struct Refill;
    impl jillclimb_policy::Cancellation for Refill {
        fn is_cancelled(&self) -> bool {
            false
        }
        async fn credit(
            &self,
            request: jillclimb_policy::Request,
        ) -> Result<std::num::NonZeroUsize, jillclimb_policy::PumpError> {
            Ok(request.minimum())
        }
    }
    enum Interrupted {
        Cancel,
        Exhaust,
        DropAndRetry,
        ForgetAndRetry,
        ForgetAndLeave,
    }
    use Interrupted::{Cancel, DropAndRetry, Exhaust, ForgetAndLeave, ForgetAndRetry};
    for interruption in [
        Cancel,
        DropAndRetry,
        Exhaust,
        ForgetAndRetry,
        ForgetAndLeave,
    ] {
        let cancel = matches!(interruption, Cancel);
        let host = TestHost::default();
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(WORK));
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        let base = env
            .nest_callee(
                &host,
                &mut budget,
                GLOBAL,
                ObjectId::new(1),
                Value::Null,
                None,
            )
            .unwrap();
        let mut batch = env.declarations(base).unwrap();
        batch
            .create(
                &host,
                &mut budget,
                X,
                BindingKind::Mutable,
                Some(Value::Null),
            )
            .unwrap()
            .unwrap();
        batch
            .create(
                &host,
                &mut budget,
                Y,
                BindingKind::Mutable,
                Some(Value::Undefined),
            )
            .unwrap()
            .unwrap();
        batch.commit(&host, &mut budget).unwrap();
        let x = env.own(&host, &mut budget, base, X).unwrap().unwrap();
        let y = env.own(&host, &mut budget, base, Y).unwrap().unwrap();
        let save = |env: &Environments, meter: &Budget| {
            let mut tape = Tape::default();
            let mut out = Encoder::new(&host, &mut tape, meter, 1).unwrap();
            env.write_snapshot(&mut out).unwrap();
            out.finish().unwrap();
            tape.0
        };
        let original = save(&env, &budget);
        if matches!(interruption, DropAndRetry | ForgetAndRetry | ForgetAndLeave) {
            // Leave one unit on the arena payer so the second link parks.
            let spent = budget.used(Resource::Fuel);
            budget
                .charge(&host, Resource::Fuel, WORK - spent - 1)
                .unwrap();
            budget.start_execution();
            let mut parked = Box::pin(env.map_arguments(
                &host,
                &mut budget,
                base,
                |_: &mut Budget, name: StringId| {
                    assert_eq!(name, X);
                    Ok(jillclimb_value::ParameterId::new(1))
                },
            ));
            assert!(
                parked
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            if matches!(interruption, ForgetAndRetry | ForgetAndLeave) {
                // Forgetting a suspended future must not publish a partial mapping.
                core::mem::forget(parked);
            } else {
                drop(parked);
            }
            assert_eq!(budget.used(Resource::Fuel), WORK);
            done(budget.admit_fuel(&Refill, WORK)).unwrap();
            assert_eq!(save(&env, &budget), original);
        }
        assert_eq!(env.parameter(x), Ok(None));
        assert_eq!(env.get(x), Ok(Some(Value::Null)));
        assert_eq!(env.parameter_count(), 0);
        if matches!(interruption, ForgetAndLeave) {
            env.leave_call(&host, &mut budget, base).unwrap();
            assert_eq!(env.next_index().unwrap().get(), base.index());
            continue;
        }
        if matches!(interruption, DropAndRetry | ForgetAndRetry) {
            // Recovery permits a subsequent mapping to publish exactly once.
            let mapped = jillclimb_value::ParameterId::new(2).unwrap();
            done(env.map_arguments(
                &host,
                &mut budget,
                base,
                |_: &mut Budget, name: StringId| Ok((name == X).then_some(mapped)),
            ))
            .unwrap();
            assert_eq!(env.parameter_count(), 1);
            assert_eq!(env.parameter(x), Ok(Some(mapped)));
            assert_eq!(env.parameter(y), Ok(None));
            continue;
        }
        let result = done(env.map_arguments(
            &host,
            &mut budget,
            base,
            |meter: &mut Budget, name: StringId| {
                if name == Y {
                    if cancel {
                        host.cancelled.store(true, Relaxed);
                    } else {
                        meter.charge(&host, Resource::Fuel, 10_000_000)?;
                    }
                }
                Ok(jillclimb_value::ParameterId::new(1 + name.index()))
            },
        ));
        assert_eq!(
            result,
            Err(if cancel {
                Fault::Cancelled
            } else {
                Fault::Exhausted(Resource::Fuel)
            })
        );
        assert_eq!(env.get(x).unwrap(), Some(Value::Null));
        assert_eq!(env.get(y).unwrap(), Some(Value::Undefined));
        assert_eq!(env.parameter(x).unwrap(), None);
        assert_eq!(env.parameter(y).unwrap(), None);
    }
}

/// A host may cancel when exposing the final mutable view. Neither a
/// single-cell change nor a declaration group is published after that.
#[test]
fn cancellation_at_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        for step in 0..4 {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 5)).unwrap();
            let block = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
            let id = env
                .create(&host, &mut budget, block, X, BindingKind::Mutable)
                .unwrap();
            if step == 0 {
                *host.views.lock().unwrap() = Some(1);
                assert_eq!(
                    env.initialize(&host, &mut budget, id, Value::Null),
                    Err(Fault::Cancelled)
                );
                assert_eq!(env.get(id), Ok(None));
                continue;
            }
            env.initialize(&host, &mut budget, id, Value::Null).unwrap();
            *host.views.lock().unwrap() = Some(step);
            match step {
                1 => assert_eq!(
                    env.set(&host, &mut budget, id, Value::Undefined, false),
                    Err(Fault::Cancelled)
                ),
                2 => assert_eq!(
                    env.create(&host, &mut budget, block, Y, BindingKind::Immutable),
                    Err(Fault::Cancelled)
                ),
                3 => assert_eq!(
                    done(env.clone_scope(&host, &mut budget, block)),
                    Err(Fault::Cancelled)
                ),
                _ => unreachable!(),
            }
            assert_eq!(env.get(id), Ok(Some(Value::Null)));
            assert_eq!(env.environment(3), Err(Fault::InvalidState));
            let mut probe = Budget::new(&policy);
            assert_eq!(
                env.own(&TestHost::default(), &mut probe, block, Y),
                Ok(None)
            );
        }
    }
}

/// Eval can target an enclosing variable scope, but can't cross a
/// function boundary. Cancellation publishes neither scope.
#[test]
fn grouped_eval_scopes() {
    for policy in [Policy::default(), Policy::permissive()] {
        for cancel in [true, false] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 6)).unwrap();
            let caller = env
                .nest_callee(
                    &host,
                    &mut budget,
                    GLOBAL,
                    ObjectId::new(1),
                    Value::Null,
                    None,
                )
                .unwrap();
            let block = env.nest_checked(&host, &mut budget, caller).unwrap();
            let nested = env.nest_checked(&host, &mut budget, block).unwrap();
            assert!(matches!(
                env.eval_declarations(&host, &mut budget, nested, GLOBAL),
                Err(Fault::InvalidState)
            ));
            env.create(&host, &mut budget, block, X, BindingKind::Immutable)
                .unwrap();
            let mut group = env
                .eval_declarations(&host, &mut budget, nested, caller)
                .unwrap();
            assert!(group.variable_conflict(&host, &mut budget, X).unwrap());
            assert!(!group.variable_conflict(&host, &mut budget, Y).unwrap());
            group
                .create(&host, &mut budget, X, BindingKind::Mutable, None)
                .unwrap()
                .unwrap();
            group
                .create(
                    &host,
                    &mut budget,
                    Y,
                    BindingKind::EvalVar,
                    Some(Value::Undefined),
                )
                .unwrap()
                .unwrap();
            if cancel {
                *host.views.lock().unwrap() = Some(1);
                assert_eq!(group.commit(&host, &mut budget), Err(Fault::Cancelled));
                *host.views.lock().unwrap() = None;
            } else {
                group.commit(&host, &mut budget).unwrap();
            }
            let mut probe = Budget::new(&policy);
            assert_eq!(
                env.own(&host, &mut probe, caller, Y).unwrap().is_none(),
                cancel
            );
            assert_eq!(
                env.own(&host, &mut probe, nested, X).unwrap().is_none(),
                cancel
            );
            assert!(env.own(&host, &mut probe, nested, Y).unwrap().is_none());
        }
    }
}

/// Eval cannot install a local variable across an activation or create an
/// uninitialized or global deletable cell. Refusal leaves both chains usable.
#[test]
fn eval_variable_destinations() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::default();
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        let callee = ObjectId::new(1);
        let base = env
            .nest_callee(&host, &mut budget, GLOBAL, callee, Value::Null, None)
            .unwrap();
        let nested = env.nest_checked(&host, &mut budget, base).unwrap();
        for lexical in [GLOBAL, base, nested] {
            assert!(matches!(
                env.eval_declarations(&host, &mut budget, lexical, GLOBAL),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(
            env.eval_conflict(&host, &mut budget, nested, GLOBAL, X),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.declarations(GLOBAL).unwrap().create(
                &host,
                &mut budget,
                X,
                BindingKind::EvalVar,
                Some(Value::Null)
            ),
            Err(Fault::InvalidState)
        );
        let mut group = env
            .eval_declarations(&host, &mut budget, nested, nested)
            .unwrap();
        assert_eq!(
            group.create(&host, &mut budget, X, BindingKind::EvalVar, None),
            Err(Fault::InvalidState)
        );
        group
            .create(
                &host,
                &mut budget,
                X,
                BindingKind::EvalVar,
                Some(Value::Null),
            )
            .unwrap()
            .unwrap();
        assert!(group.variable_conflict(&host, &mut budget, X).unwrap());
        assert!(!group.variable_conflict(&host, &mut budget, Y).unwrap());
        group.commit(&host, &mut budget).unwrap();
        let id = env.own(&host, &mut budget, nested, X).unwrap().unwrap();
        assert_eq!(env.own(&host, &mut budget, GLOBAL, X), Ok(None));
        assert_eq!(env.own(&host, &mut budget, nested, X), Ok(Some(id)));
        assert_eq!(env.own(&host, &mut budget, base, X), Ok(None));
        assert_eq!(env.binding_kind(id), Ok(BindingKind::EvalVar));
        assert!(env.delete(&host, &mut budget, id).unwrap());
        assert_eq!(env.own(&host, &mut budget, nested, X), Ok(None));
        assert!(env.known_binding(&host, &mut budget, nested, X).unwrap());
    }
}

/// Ordered declaration runs support bounded lookup across gaps,
/// scope changes and out-of-order additions, without reviving deleted names.
#[test]
fn ordered_names() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 69)).unwrap();
    let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let child = env.nest_checked(&host, &mut budget, scope).unwrap();
    let mut group = env
        .eval_declarations(&host, &mut budget, child, scope)
        .unwrap();
    let mut ids = Vec::new();
    for index in 0..64 {
        let name = StringId::new(2 * index);
        group
            .create(
                &host,
                &mut budget,
                name,
                BindingKind::EvalVar,
                Some(Value::Null),
            )
            .unwrap()
            .unwrap();
    }
    group.commit(&host, &mut budget).unwrap();
    for index in 0..64 {
        let name = StringId::new(2 * index);
        let fuel = budget.used(Resource::Fuel);
        let id = env.own(&host, &mut budget, scope, name).unwrap().unwrap();
        assert!(!ids.contains(&id));
        ids.push(id);
        assert!(budget.used(Resource::Fuel) - fuel <= 9);
        let gap = StringId::new(name.index() + 1);
        assert_eq!(env.own(&host, &mut budget, scope, gap), Ok(None));
    }
    let middle = StringId::new(64);
    assert!(env.delete(&host, &mut budget, ids[32]).unwrap());
    assert_eq!(env.own(&host, &mut budget, scope, middle), Ok(None));
    assert!(
        env.known_binding(&host, &mut budget, scope, middle)
            .unwrap()
    );
    env.create(&host, &mut budget, child, X, BindingKind::Mutable)
        .unwrap();
    env.create(
        &host,
        &mut budget,
        scope,
        StringId::new(128),
        BindingKind::Mutable,
    )
    .unwrap();
    let replacement = env
        .create(&host, &mut budget, scope, middle, BindingKind::Mutable)
        .unwrap();
    assert_ne!(replacement, ids[32]);
    assert_eq!(
        env.own(&host, &mut budget, scope, middle),
        Ok(Some(replacement))
    );
    assert_eq!(env.own(&host, &mut budget, scope, X), Ok(Some(ids[0])));
}

/// Deleting and recreating a captured eval variable preserves all later
/// IDs in a snapshot. Deleted cells cannot be aliased or revived.
#[test]
fn snapshot_of_deleted_eval_bindings() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 6)).unwrap();
    let outer = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let child = env.nest_checked(&host, &mut budget, outer).unwrap();
    let create = |env: &mut Environments, meter: &mut Budget| {
        let mut group = env.eval_declarations(&host, meter, child, outer).unwrap();
        group
            .create(&host, meter, X, BindingKind::EvalVar, Some(Value::Null))
            .unwrap()
            .unwrap();
        group.commit(&host, meter).unwrap();
        env.own(&host, meter, outer, X).unwrap().unwrap()
    };
    let deleted = create(&mut env, &mut budget);
    assert_eq!(
        env.create(&host, &mut budget, child, Y, BindingKind::Import(deleted)),
        Err(Fault::InvalidState)
    );
    assert!(env.delete(&host, &mut budget, deleted).unwrap());
    assert_eq!(env.own(&host, &mut budget, outer, X), Ok(None));
    // The replacement reuses an abandoned child's ID and bit prefix.
    // A failed transaction must not change lookup costs across a restore.
    let missing = StringId::new(2);
    {
        let mut batch = env.declarations(outer).unwrap();
        batch
            .create(&host, &mut budget, missing, BindingKind::Mutable, None)
            .unwrap()
            .unwrap();
    }
    let active = create(&mut env, &mut budget);
    assert_ne!(active, deleted);
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut restored) =
        Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let mut copy = done(Environments::read_snapshot(
        &host,
        &mut restored,
        &mut input,
        |_| true,
        |_| false,
    ))
    .unwrap();
    input.finish().unwrap();
    assert_eq!(
        copy.resolve(&host, &mut restored, child, X),
        Ok(Some(active))
    );
    let cost = |arena: &Environments, meter: &mut Budget| {
        let before = meter.used(Resource::Fuel);
        assert_eq!(arena.own(&host, meter, outer, missing), Ok(None));
        meter.used(Resource::Fuel) - before
    };
    assert_eq!(cost(&env, &mut budget), cost(&copy, &mut restored));
    assert_eq!(copy.get(active), Ok(Some(Value::Null)));
    assert!(copy.delete(&host, &mut restored, active).unwrap());
    assert_eq!(copy.resolve(&host, &mut restored, child, X), Ok(None));
    assert_eq!(
        copy.initialize(&host, &mut restored, deleted, Value::Null),
        Err(Fault::InvalidState)
    );
    assert_eq!(copy.get(deleted), Err(Fault::InvalidState));
    assert_eq!(env.resolve(&host, &mut budget, child, X), Ok(Some(active)));
}

/// Links survive a captured with environment and parameter ID reordering.
/// A duplicate, a wrong brand or an invalid owner rejects the entire restore.
#[test]
fn mapped_scope_snapshot() {
    use jillclimb_value::ParameterId;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 6)).unwrap();
        let callee = ObjectId::new(31);
        let target = ObjectId::new(32);
        let object = ObjectId::new(33);
        let base = env
            .nest_callee(
                &host,
                &mut budget,
                GLOBAL,
                callee,
                Value::Null,
                Some(target),
            )
            .unwrap();
        let mut group = env.declarations(base).unwrap();
        for name in [X, Y] {
            group
                .create(
                    &host,
                    &mut budget,
                    name,
                    BindingKind::Mutable,
                    Some(Value::Null),
                )
                .unwrap()
                .unwrap();
        }
        group.commit(&host, &mut budget).unwrap();
        done(
            env.map_arguments(&host, &mut budget, base, |_: &mut Budget, key| {
                Ok(ParameterId::new(if key == X { 20 } else { 10 }))
            }),
        )
        .unwrap();
        assert_eq!(env.parameter_count(), 2);
        let with = env.nest_with(&host, &mut budget, base, object).unwrap();
        assert!(env.declarations(with).is_err());
        let closure = env.nest_checked(&host, &mut budget, with).unwrap();
        let mut data = Tape::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let valid = |v| {
            v == Value::Null
                || matches!(v,Value::Object(o) if [callee,target,object].contains(&o))
                || matches!(v,Value::String(n) if [X,Y].contains(&n))
        };
        for mutation in [
            Some((5, 32)),
            Some((8, 31)),
            Some((10, 0)),
            Some((12, 0)),
            Some((12, 21)),
            Some((15, 0)),
            Some((16, 20)),
            Some((19, 34)),
            None,
        ] {
            let mut tape = data.clone();
            if let Some((i, n)) = mutation {
                tape.0[i] = Atom::U32(n);
            }
            let (mut input, mut staged) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let result = done(Environments::read_mapped_snapshot(
                &host,
                &mut staged,
                &mut input,
                valid,
                |meter, id| {
                    meter.check()?;
                    Ok(id == target)
                },
                |id| [10, 20].contains(&id.index()),
                |_, id, _| id == callee,
            ));
            if let Some((field, value)) = mutation {
                let expected = match (field, value) {
                    (5 | 8 | 19, _) | (12, 21) => {
                        SnapshotError::Record(SnapshotRecordError::Reference)
                    }
                    _ => SnapshotError::Invalid,
                };
                assert_eq!(result.err(), Some(expected), "{mutation:?}");
                assert_eq!(staged.used(Resource::MemoryBytes), 0);
                continue;
            }
            let copy = result.unwrap();
            input.finish().unwrap();
            assert_eq!(copy.with_object(with), Ok(Some(object)));
            let receiver = copy.this(&host, &mut staged, closure).unwrap().unwrap();
            assert_eq!(receiver.callee, Some(callee));
            assert_eq!(receiver.new_target, Some(target));
            assert_eq!(copy.parameter_count(), 2);
            let id = copy.own(&host, &mut staged, base, Y).unwrap().unwrap();
            assert_eq!(copy.parameter(id).unwrap(), ParameterId::new(10));
        }
    }
}

/// Two invocations of the same function have separate arguments objects.
/// Owner validation shares each result only with links of that invocation.
#[test]
fn mapped_owners_are_per_invocation() {
    use jillclimb_value::ParameterId;

    let policy = Policy::default();
    let host = TestHost::default();
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 6)).unwrap();
    let callee = ObjectId::new(1);
    let mut expected = Vec::new();
    for first in [1, 3] {
        let scope = env
            .nest_callee(&host, &mut budget, GLOBAL, callee, Value::Null, None)
            .unwrap();
        for name in [X, Y] {
            let cell = env
                .create(&host, &mut budget, scope, name, BindingKind::Mutable)
                .unwrap();
            env.initialize(&host, &mut budget, cell, Value::Null)
                .unwrap();
        }
        done(env.map_arguments(
            &host,
            &mut budget,
            scope,
            |_: &mut Budget, name: StringId| Ok(ParameterId::new(first + name.index())),
        ))
        .unwrap();
        let arguments = ObjectId::new(first + 1);
        expected.push((scope, Y, first + 1, None, arguments));
        expected.push((scope, X, first, Some(arguments), arguments));
    }
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let cp = out.finish().unwrap();
    let (mut input, mut staged) = Decoder::new(&host, &mut tape, &cp, &policy, 1).unwrap();
    let copy = done(Environments::read_mapped_snapshot(
        &host,
        &mut staged,
        &mut input,
        |v| {
            [
                Value::Null,
                Value::Object(callee),
                Value::String(X),
                Value::String(Y),
            ]
            .contains(&v)
        },
        |_, _| Ok(false),
        |id| (1..=4).contains(&id.index()),
        |parent, id, _| parent == GLOBAL && id == callee,
    ))
    .unwrap();
    let mut records = expected.into_iter();
    copy.check_parameters(&mut input, |_, binding, owner| {
        let (scope, name, id, previous, arguments) = records.next().unwrap();
        assert_eq!(binding.callee, callee);
        assert_eq!(
            (binding.scope, binding.name, binding.id.index()),
            (scope, name, id)
        );
        assert_eq!(owner, previous);
        Ok(arguments)
    })
    .unwrap();
    assert!(records.next().is_none());
    input.finish().unwrap();
}

/// Scope creation checks cancellation after obtaining the mutable view.
/// A cancelled call cannot leak a new scope, receiver or with-object ID.
#[test]
fn cancelled_scope_creation() {
    let callee = ObjectId::new(1);
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in 0..5 {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 1)).unwrap();
            *host.views.lock().unwrap() = Some(1);
            let result = match kind {
                0 => env.nest_checked(&host, &mut budget, GLOBAL),
                1 => env.nest_callee(&host, &mut budget, GLOBAL, callee, Value::Null, None),
                2 => env.nest_module(&host, &mut budget, 0),
                3 => env.nest_catch(&host, &mut budget, GLOBAL),
                _ => env.nest_with(&host, &mut budget, GLOBAL, callee),
            };
            assert_eq!(result, Err(Fault::Cancelled));
            assert_eq!(env.environment(1), Err(Fault::InvalidState));
        }
    }
}

/// Restored catch scopes keep their conflict exemption and contain only
/// ordinary mutable bindings. Bad flags, links and binding roles fail closed.
#[test]
fn catch_scope_snapshot() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 2)).unwrap();
    let scope = env.nest_catch(&host, &mut budget, GLOBAL).unwrap();
    env.create(&host, &mut budget, scope, X, BindingKind::Mutable)
        .unwrap();
    let mut data = Tape::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let at = data.0.iter().position(|a| *a == Atom::U8(17)).unwrap();
    for mutation in [
        Some((at + 1, Atom::U32(scope.index()))),
        Some((at + 2, Atom::U8(1))),
        Some((at + 3, Atom::U8(2))),
        Some((at + 3, Atom::U8(9))),
        None,
    ] {
        let mut tape = data.clone();
        if let Some((i, atom)) = mutation {
            tape.0[i] = atom;
        }
        let (mut input, mut staged) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        let result = done(Environments::read_snapshot(
            &host,
            &mut staged,
            &mut input,
            |_| true,
            |_| true,
        ));
        if let Some((index, atom)) = mutation {
            let expected = if index == at + 1 || atom == Atom::U8(9) {
                SnapshotError::Record(SnapshotRecordError::Reference)
            } else {
                SnapshotError::Invalid
            };
            assert_eq!(result.err(), Some(expected), "field {index}");
            assert_eq!(staged.used(Resource::MemoryBytes), 0);
        } else {
            let restored = result.unwrap();
            input.finish().unwrap();
            assert!(
                restored
                    .own(&host, &mut staged, scope, X)
                    .unwrap()
                    .is_some()
            );
            let before = staged.used(Resource::Fuel);
            assert!(
                !restored
                    .eval_conflict(&host, &mut staged, scope, GLOBAL, X)
                    .unwrap()
            );
            assert!(staged.used(Resource::Fuel) > before);
        }
    }
}

/// A module scope has no callee and a fixed undefined receiver.
#[test]
fn reject_impossible_module_scope() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut env = Environments::new();
    let mut budget = Budget::new(&policy);
    done(env.reserve(&host, &mut budget, 2)).unwrap();
    env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let module = env.nest_module(&host, &mut budget, 0).unwrap();
    let mut data = Tape::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    for change in [Some((7, Atom::U32(1))), Some((9, Atom::U32(1))), None] {
        let mut tape = data.clone();
        if let Some((pos, atom)) = change {
            tape.0[pos] = atom;
        }
        let (mut input, mut staged) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        let result = done(Environments::read_linked_snapshot(
            &host,
            &mut staged,
            &mut input,
            |_| Ok(true),
            |_, _| Ok(true),
            |link| {
                Ok(matches!(
                    link,
                    jillclimb_environment::SnapshotLink::Module(module) if module.program() == 0 && module.evaluation().is_none()
                ))
            },
            |_, _, _| Ok(false),
        ));
        if let Some((index, _)) = change {
            let expected = if index == 9 {
                SnapshotError::Record(SnapshotRecordError::Reference)
            } else {
                SnapshotError::Invalid
            };
            assert_eq!(result.err(), Some(expected), "field {index}");
            assert_eq!(staged.used(Resource::MemoryBytes), 0);
        } else {
            let restored = result.unwrap();
            input.finish().unwrap();
            let receiver = restored.this(&host, &mut staged, module).unwrap().unwrap();
            assert_eq!(receiver.callee, None);
            assert_eq!(receiver.receiver(), Some(Value::Undefined));
        }
    }
}

/// Sparse programs with long matching low bits must find the same module
/// in bounded work before and after rebuilding the environment from a snapshot.
#[test]
fn indexed_module_scopes() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 512)).unwrap();
    let mut modules = Vec::new();
    for i in 0..256 {
        env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let code = i << 24;
        let scope = env.nest_module(&host, &mut budget, code).unwrap();
        // Evaluation numbers may arrive in reverse order, with equal low bits.
        env.start_module(&host, &mut budget, scope, code, ObjectId::new(!code))
            .unwrap();
        modules.push((code, scope));
    }
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut staged) = Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let restored = done(Environments::read_linked_snapshot(
        &host,
        &mut staged,
        &mut input,
        |_| Ok(false),
        |_, _| Ok(false),
        |_| Ok(true),
        |_, _, _| Ok(false),
    ))
    .unwrap();
    input.finish().unwrap();
    for arena in [&restored, &env] {
        for &(code, expected) in &modules {
            let mut visits = 0;
            let (scope, binding) = arena
                .module_scope(code, || {
                    visits += 1;
                    Ok::<_, Fault<fmt::Error>>(())
                })
                .unwrap();
            assert_eq!(scope, expected);
            assert_eq!(binding.program(), code);
            assert_eq!(binding.evaluation(), Some(ObjectId::new(!code)));
            assert!(visits <= u32::BITS + 1, "code: {code}, visits: {visits}");
        }
    }
}

/// Retained modules own distinct result promises even when evaluation
/// starts out of order. A failed lookup or registration cannot replace one.
#[test]
fn unique_module_results() {
    let host = TestHost::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut env = Environments::new();
        let mut budget = Budget::new(&policy);
        done(env.reserve(&host, &mut budget, 2)).unwrap();
        let a = env.nest_module(&host, &mut budget, 12).unwrap();
        let mut peer = Budget::new(&policy);
        assert_eq!(
            env.nest_module(&host, &mut peer, 23),
            Err(Fault::InvalidState)
        );
        let b = env.nest_module(&host, &mut budget, 23).unwrap();
        let one = ObjectId::new(71);
        let two = ObjectId::new(72);
        let work = || Ok::<_, Fault<<TestHost as Host>::Error>>(());
        assert_eq!(env.module_evaluation(99, work), Err(Fault::InvalidState));
        assert_eq!(env.module_evaluation(12, work), Ok(None));
        assert_eq!(
            env.start_module(&host, &mut budget, a, 23, one),
            Err(Fault::InvalidState)
        );
        env.start_module(&host, &mut budget, b, 23, one).unwrap();
        // Collision and a foreign payer leave both destinations vacant.
        assert_eq!(
            env.start_module(&host, &mut budget, a, 12, one),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.start_module(&host, &mut peer, a, 12, two),
            Err(Fault::InvalidState)
        );
        assert!(matches!(
            env.evaluation_target(&mut peer, a, CodeId(12)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            env.evaluation_target(&mut budget, b, CodeId(12)),
            Err(Fault::InvalidState)
        ));
        // A detached index has no heap on which to issue callbacks.
        assert!(matches!(
            env.evaluation_target(&mut budget, b, CodeId(23)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(env.module_evaluation(12, work), Ok(None));
        env.start_module(&host, &mut budget, a, 12, two).unwrap();
        assert_eq!(
            env.start_module(&host, &mut budget, a, 12, one),
            Err(Fault::InvalidState)
        );
        assert_eq!(env.module_evaluation(12, work), Ok(Some(two)));
        assert_eq!(
            env.module_evaluation(23, || Err::<(), Fault<<TestHost as Host>::Error>>(
                Fault::Cancelled
            )),
            Err(Fault::Cancelled)
        );
        let mut data = Tape::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        for (change, refuse_second) in [
            (Some((23, 12)), false),
            (Some((72, 71)), false),
            (None, true),
            (None, false),
        ] {
            let mut tape = data.clone();
            if let Some((value, replacement)) = change {
                let old = tape
                    .0
                    .iter_mut()
                    .find(|atom| **atom == Atom::U32(value))
                    .unwrap();
                *old = Atom::U32(replacement);
            }
            let (mut input, mut staged) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let mut seen = Vec::new();
            let result = done(Environments::read_linked_snapshot(
                &host,
                &mut staged,
                &mut input,
                |_| Ok(true),
                |_, _| Ok(false),
                |link| {
                    let jillclimb_environment::SnapshotLink::Module(module) = link else {
                        return Ok(false);
                    };
                    seen.push(module.program());
                    if refuse_second && module.program() == 23 {
                        return Err(Fault::Capacity);
                    }
                    Ok(true)
                },
                |_, _, _| Ok(false),
            ));

            if change.is_some() {
                // Reject a duplicate before sending it to the external validator.
                assert_eq!(seen, [12]);
                assert!(matches!(result, Err(SnapshotError::Invalid)));
                assert_eq!(staged.used(Resource::MemoryBytes), 0);
            } else if refuse_second {
                assert_eq!(seen, [12, 23]);
                assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
                assert_eq!(staged.used(Resource::MemoryBytes), 0);
            } else {
                assert_eq!(seen, [12, 23]);
                let mut restored = result.unwrap();
                input.finish().unwrap();
                assert_eq!(restored.module_evaluation(12, work), Ok(Some(two)));
                assert_eq!(restored.module_evaluation(23, work), Ok(Some(one)));
                // A rebuilt index rejects even a non-root owner and accepts
                // a vacant older number without charging additional guest work.
                done(restored.reserve(&host, &mut staged, 1)).unwrap();
                let c = restored.nest_module(&host, &mut staged, 24).unwrap();
                let fuel = staged.used(Resource::Fuel);
                assert_eq!(
                    restored.start_module(&host, &mut staged, c, 24, one),
                    Err(Fault::InvalidState)
                );
                restored
                    .start_module(&host, &mut staged, c, 24, ObjectId::new(10))
                    .unwrap();
                assert_eq!(staged.used(Resource::Fuel), fuel);
            }
        }
    }
}

/// Retained results still need validation once the job queue is empty.
/// Every scope costs work, and cancellation or a short budget must stop
/// the scan before the next module and prevent decoder completion.
#[test]
fn revalidate_retained_modules_without_jobs() {
    use jillclimb_environment::SnapshotLink;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        budget.spend(&host, Resource::Modules, 2).unwrap();
        let first = env.nest_module(&host, &mut budget, 0).unwrap();
        let block = env.nest_checked(&host, &mut budget, first).unwrap();
        let second = env.nest_module(&host, &mut budget, 1).unwrap();
        let result = ObjectId::new(4);
        assert_eq!(
            env.start_module(&host, &mut budget, block, 0, result),
            Err(Fault::InvalidState)
        );
        env.start_module(&host, &mut budget, first, 0, result)
            .unwrap();
        let expected = [(0, Some(result)), (1, None)];
        let mut data = Tape::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();

        // A scan can be cancelled between records without charging guest fuel.
        for cancel in [true, false] {
            let mut ceiling = policy.clone();
            ceiling.set(
                Resource::Fuel,
                Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
            );
            let mut tape = data.clone();
            let (mut input, mut staged) =
                Decoder::new(&host, &mut tape, &checkpoint, &ceiling, 1).unwrap();
            assert_eq!(input.expected(Resource::Jobs), 0);
            staged.spend(&host, Resource::Modules, 2).unwrap();
            let mut links = expected.into_iter();
            let restored = done(Environments::read_linked_snapshot(
                &host,
                &mut staged,
                &mut input,
                |_| Ok(false),
                |_, _| Ok(false),
                |link| {
                    let SnapshotLink::Module(module) = link else {
                        return Ok(false);
                    };
                    Ok(links.next() == Some((module.program(), module.evaluation())))
                },
                |_, _, _| Ok(false),
            ))
            .unwrap();
            assert_eq!(links.next(), None);
            input.reconcile(&staged).unwrap();
            let mut checked = Vec::new();
            let scan = restored.check_realm_scopes(&mut input, |_, module| {
                checked.push((module.program(), module.evaluation()));
                host.cancelled.store(cancel, Relaxed);
                Ok(())
            });
            if cancel {
                assert_eq!(checked, expected[..1]);
                host.cancelled.store(false, Relaxed);
                assert_eq!(scan, Err(SnapshotError::Fault(Fault::Cancelled)));
                assert_eq!(input.finish(), scan);
            } else {
                scan.unwrap();
                assert_eq!(checked, expected);
                input.finish().unwrap();
                assert_eq!(restored.outer(block), Ok(Some(first)));
                assert_eq!(restored.outer(second), Ok(Some(GLOBAL)));
            }
        }
    }
}

/// Failed promotion retains the original local value. Successful
/// promotion revokes all local writes and cannot run twice.
#[test]
fn link_module_export() {
    let cell = jillclimb_value::ExportId::new(100).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 5)).unwrap();
        let module = env.nest_module(&host, &mut budget, 0).unwrap();
        let inner = env.nest_checked(&host, &mut budget, module).unwrap();
        for scope in [GLOBAL, inner] {
            let id = env
                .create(&host, &mut budget, scope, X, BindingKind::Mutable)
                .unwrap();
            assert_eq!(
                env.link_export(&host, &mut budget, id, cell),
                Err(Fault::InvalidState)
            );
        }
        let id = env
            .create(&host, &mut budget, module, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, id, Value::Null).unwrap();
        let mut peer = Budget::new(&policy);
        assert_eq!(
            env.link_export(&host, &mut peer, id, cell),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.used(Resource::Fuel), 0);
        assert_eq!(env.get(id), Ok(Some(Value::Null)));
        env.link_export(&host, &mut budget, id, cell).unwrap();
        assert_eq!(env.get(id), Err(Fault::InvalidState));
        assert_eq!(
            env.initialize(&host, &mut budget, id, Value::Undefined),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.set(&host, &mut budget, id, Value::Undefined, true),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.link_export(&host, &mut budget, id, cell),
            Err(Fault::InvalidState)
        );
        assert_eq!(env.parameter(id), Ok(None));
        assert_eq!(env.export(id), Ok(Some(cell)));
    }
}

/// Cancellation while lending the export's live view leaves the local cell intact.
#[test]
fn cancelled_module_export() {
    let cell = jillclimb_value::ExportId::new(100).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 2)).unwrap();
        let module = env.nest_module(&host, &mut budget, 0).unwrap();
        let id = env
            .create(&host, &mut budget, module, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, &mut budget, id, Value::Null).unwrap();
        *host.views.lock().unwrap() = Some(1);
        assert_eq!(
            env.link_export(&host, &mut budget, id, cell),
            Err(Fault::Cancelled)
        );
        *host.views.lock().unwrap() = None;
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        assert_eq!(env.export(id), Ok(None));
        assert_eq!(env.get(id), Ok(Some(Value::Null)));
    }
}

/// Export links retain their binding kind and import aliases.
/// Wrong owners and host failures must discard the provisional environment.
#[test]
fn restore_module_links() {
    use jillclimb_environment::SnapshotLink;
    use jillclimb_value::ExportId;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 4)).unwrap();
        let module = env.nest_module(&host, &mut budget, 0).unwrap();
        let x = env
            .create(&host, &mut budget, module, X, BindingKind::Mutable)
            .unwrap();
        let y = env
            .create(&host, &mut budget, module, Y, BindingKind::Immutable)
            .unwrap();
        let alias = env
            .create(&host, &mut budget, GLOBAL, Y, BindingKind::Import(x))
            .unwrap();
        let first = ExportId::new(101).unwrap();
        let second = ExportId::new(102).unwrap();
        env.link_export(&host, &mut budget, x, first).unwrap();
        env.link_export(&host, &mut budget, y, second).unwrap();
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let pos = tape
            .0
            .iter()
            .position(|atom| *atom == Atom::U32(102))
            .unwrap();
        for (mutation, fault) in [
            (Some((pos - 2, 0)), false),
            (Some((pos, 0)), false),
            (Some((pos, 101)), false),
            (Some((pos, u32::MAX)), false),
            (None, true),
            (None, false),
        ] {
            let mut data = tape.clone();
            if let Some((at, value)) = mutation {
                data.0[at] = Atom::U32(value);
            }
            let (mut input, mut staged) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let result = done(Environments::read_linked_snapshot(
                &host,
                &mut staged,
                &mut input,
                |_| Ok(true),
                |_, _| Ok(false),
                |link| match link {
                    SnapshotLink::Module(module) => {
                        Ok(module.program() == 0 && module.evaluation().is_none())
                    }
                    SnapshotLink::Export { owner, id } if id == first => Ok(owner == x),
                    SnapshotLink::Export { owner, id } if id == second => {
                        if fault {
                            return Err(Fault::Capacity);
                        }
                        Ok(owner == y)
                    }
                    SnapshotLink::Global { .. }
                    | SnapshotLink::Export { .. }
                    | SnapshotLink::PrivateName(_)
                    | SnapshotLink::Parameter { .. } => Err(Fault::InvalidState),
                },
                |_, _, _| Ok(false),
            ));
            if fault {
                assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
            } else if let Some((index, value)) = mutation {
                let expected = if index == pos && value != 0 {
                    SnapshotError::Record(SnapshotRecordError::Reference)
                } else {
                    SnapshotError::Invalid
                };
                assert_eq!(result.err(), Some(expected), "field {index}");
            } else {
                let copy = result.unwrap();
                input.finish().unwrap();
                for &resource in Resource::ALL {
                    assert_eq!(staged.used(resource), budget.used(resource));
                }
                assert_eq!(copy.owns_export(x.index(), first), Ok(true));
                assert_eq!(copy.owns_export(y.index(), first), Ok(false));
                assert_eq!(copy.owns_export(alias.index(), first), Ok(false));
                assert_eq!(copy.owns_export(y.index(), second), Ok(true));
                assert_eq!(copy.binding_kind(alias), Ok(BindingKind::Import(x)));
                assert_eq!(copy.binding_kind(x), Ok(BindingKind::Mutable));
                assert_eq!(copy.binding_kind(y), Ok(BindingKind::Immutable));
                continue;
            }
            assert_eq!(staged.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Only a fresh, unexposed lexical scope can be rolled back. Retry
/// reuses its slot while retaining the capacity and its live charge.
#[test]
fn discard_empty_lexical() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 5)).unwrap();
        let capacity = budget.used(Resource::MemoryBytes);
        let base = env.nest_module(&host, &mut budget, 0).unwrap();
        assert!(
            env.discard_empty_lexical(&host, &mut budget, GLOBAL)
                .is_err()
        );
        assert!(env.discard_empty_lexical(&host, &mut budget, base).is_err());
        let scope = env.nest_checked(&host, &mut budget, base).unwrap();
        for _ in 0..16 {
            let child = env.nest_checked(&host, &mut budget, scope).unwrap();
            assert!(
                env.discard_empty_lexical(&host, &mut budget, scope)
                    .is_err()
            );
            {
                let mut attempt = env
                    .eval_declarations(&host, &mut budget, child, scope)
                    .unwrap();
                attempt
                    .create(
                        &host,
                        &mut budget,
                        X,
                        BindingKind::EvalVar,
                        Some(Value::Undefined),
                    )
                    .unwrap();
            }
            env.discard_empty_lexical(&host, &mut budget, child)
                .unwrap();
            assert!(matches!(
                env.environment(child.index()),
                Err(Fault::InvalidState)
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), capacity);
        }
        let key = env
            .create(&host, &mut budget, scope, Y, BindingKind::Mutable)
            .unwrap();
        assert!(
            env.discard_empty_lexical(&host, &mut budget, scope)
                .is_err()
        );
        assert_eq!(env.own(&host, &mut budget, scope, Y).unwrap(), Some(key));
        let chain = env
            .nest_with(&host, &mut budget, scope, ObjectId::new(0))
            .unwrap();
        assert!(
            env.discard_empty_lexical(&host, &mut budget, chain)
                .is_err()
        );
    }
}

/// Each class evaluation has fresh identities. Named captures shadow
/// earlier classes without changing a closure created in the heritage.
#[test]
fn lexical_private_identity() {
    let host = TestHost::default();
    let mut env = Environments::new();
    let mut budget = Budget::new(&Policy::default());
    done(env.reserve(&host, &mut budget, 12)).unwrap();
    let outer = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let mut batch = env.declarations(outer).unwrap();
    batch.private(&host, &mut budget, X).unwrap().unwrap();
    assert_eq!(batch.private(&host, &mut budget, X), Ok(None));
    batch.commit(&host, &mut budget).unwrap();
    let first = env
        .resolve_private(&host, &mut budget, outer, X)
        .unwrap()
        .unwrap();
    assert_eq!(env.resolve(&host, &mut budget, outer, X), Ok(None));
    assert_eq!(env.environment(first.index()), Err(Fault::InvalidState));
    let heritage = env.nest_checked(&host, &mut budget, outer).unwrap();
    let body = env.nest_checked(&host, &mut budget, heritage).unwrap();
    let mut batch = env.declarations(body).unwrap();
    batch.private(&host, &mut budget, X).unwrap().unwrap();
    batch
        .create(
            &host,
            &mut budget,
            X,
            BindingKind::Mutable,
            Some(Value::Undefined),
        )
        .unwrap()
        .unwrap();
    batch.commit(&host, &mut budget).unwrap();
    let second = env
        .resolve_private(&host, &mut budget, body, X)
        .unwrap()
        .unwrap();
    let public = env.own(&host, &mut budget, body, X).unwrap().unwrap();
    let function = env
        .nest_callee(
            &host,
            &mut budget,
            body,
            ObjectId::new(42),
            Value::Null,
            None,
        )
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(
        env.resolve(&host, &mut budget, function, X),
        Ok(Some(public))
    );
    assert_eq!(env.resolve_private(&host, &mut budget, GLOBAL, X), Ok(None));
    assert_eq!(
        env.resolve_private(&host, &mut budget, heritage, X),
        Ok(Some(first))
    );
    assert_eq!(
        env.resolve_private(&host, &mut budget, function, X),
        Ok(Some(second))
    );
    for scope in [GLOBAL, function] {
        let mut batch = env.declarations(scope).unwrap();
        assert_eq!(
            batch.private(&host, &mut budget, X),
            Err(Fault::InvalidState)
        );
    }
    assert_eq!(
        done(env.clone_scope(&host, &mut budget, body)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        env.check_private(jillclimb_value::PrivateId::new(public.index()).unwrap()),
        Err(Fault::InvalidState)
    );
    let provisional = jillclimb_value::PrivateId::new(env.next_index().unwrap().get()).unwrap();
    let mut batch = env.declarations(body).unwrap();
    batch.private(&host, &mut budget, Y).unwrap().unwrap();
    *host.views.lock().unwrap() = Some(1);
    assert_eq!(batch.commit(&host, &mut budget), Err(Fault::Cancelled));
    assert_eq!(env.check_private(provisional), Err(Fault::InvalidState));
    assert_eq!(env.check_private(second), Ok((body, X)));
}

/// Restoring derives private links from prior class scopes and consults
/// typed external validators for descriptions and callee captures.
#[test]
fn private_scope_restore() {
    use jillclimb_environment::SnapshotLink;
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut env = Environments::new();
        let mut budget = Budget::new(&policy);
        done(env.reserve(&host, &mut budget, 6)).unwrap();
        let class = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let mut batch = env.declarations(class).unwrap();
        batch.private(&host, &mut budget, X).unwrap().unwrap();
        batch.private(&host, &mut budget, Y).unwrap().unwrap();
        batch.commit(&host, &mut budget).unwrap();
        let outer = env
            .resolve_private(&host, &mut budget, class, X)
            .unwrap()
            .unwrap();
        let inner = env.nest_checked(&host, &mut budget, class).unwrap();
        let mut batch = env.declarations(inner).unwrap();
        batch.private(&host, &mut budget, X).unwrap().unwrap();
        batch.commit(&host, &mut budget).unwrap();
        let captured = env
            .resolve_private(&host, &mut budget, inner, X)
            .unwrap()
            .unwrap();
        let function = ObjectId::new(42);
        let activation = env
            .nest_callee(&host, &mut budget, inner, function, Value::Null, None)
            .unwrap();
        let mut data = Tape::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        env.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let valid = |link| match link {
            SnapshotLink::PrivateName(id) => [X, Y].contains(&id),
            SnapshotLink::Global { .. }
            | SnapshotLink::Export { .. }
            | SnapshotLink::Parameter { .. }
            | SnapshotLink::Module(_) => false,
        };
        // A failed read of any external link drops provisional bindings
        // and retains its storage error in both policies.
        for fail in 0..3 {
            let mut tape = data.clone();
            let (mut input, mut staged) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let check = |index| {
                if index == fail {
                    Err(Fault::Capacity)
                } else {
                    Ok(true)
                }
            };
            let result = done(Environments::read_linked_snapshot(
                &host,
                &mut staged,
                &mut input,
                |_| check(0),
                |_, _| Ok(false),
                |_| check(1),
                |_, _, _| check(2),
            ));
            assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
            assert_eq!(staged.used(Resource::MemoryBytes), 0);
        }
        // Global/impossible owners, a non-private spelling, duplicates,
        // and a valid callee with the wrong captured environment.
        for mutation in [
            Some((7, 0)),
            Some((7, 2)),
            Some((8, 4)),
            Some((11, 0)),
            Some((16, 1)),
            Some((19, 1)),
            None,
        ] {
            let mut tape = data.clone();
            if let Some((pos, value)) = mutation {
                tape.0[pos] = Atom::U32(value);
            }
            let (mut input, mut staged) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let result = done(Environments::read_linked_snapshot(
                &host,
                &mut staged,
                &mut input,
                |_| Ok(true),
                |_, _| Ok(false),
                |link| Ok(valid(link)),
                |outer, callee, _| Ok(callee == function && outer == inner),
            ));
            if let Some((field, value)) = mutation {
                let expected = match (field, value) {
                    (7, 2) | (8 | 19, _) => SnapshotError::Record(SnapshotRecordError::Reference),
                    _ => SnapshotError::Invalid,
                };
                assert_eq!(result.err(), Some(expected), "{mutation:?}");
                assert_eq!(staged.used(Resource::MemoryBytes), 0);
                continue;
            }
            let copy = result.unwrap();
            input.finish().unwrap();
            assert_eq!(
                copy.resolve_private(&host, &mut staged, class, X),
                Ok(Some(outer))
            );
            assert_eq!(
                copy.resolve_private(&host, &mut staged, activation, X),
                Ok(Some(captured))
            );
            assert_eq!(copy.resolve(&host, &mut staged, activation, X), Ok(None));
        }
        let (mut input, mut staged) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let rejected = done(Environments::read_mapped_snapshot(
            &host,
            &mut staged,
            &mut input,
            |_| true,
            |_, _| Ok(true),
            |_| true,
            |_, _, _| true,
        ));
        assert_eq!(
            rejected.err(),
            Some(SnapshotError::Record(SnapshotRecordError::Reference))
        );
        assert_eq!(staged.used(Resource::MemoryBytes), 0);
    }
}

/// Forgetting a declaration group cannot extend the published arena prefix.
#[test]
fn forgotten_declarations_leave_only_published_records() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 5)).unwrap();
    let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    env.create(&host, &mut budget, scope, X, BindingKind::Mutable)
        .unwrap();
    let next = env.next_index().unwrap();
    let mut batch = env.declarations(scope).unwrap();
    batch
        .create(&host, &mut budget, Y, BindingKind::Immutable, None)
        .unwrap()
        .unwrap();
    batch.private(&host, &mut budget, X).unwrap().unwrap();
    let _ = core::mem::ManuallyDrop::new(batch);
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut restored_budget) =
        Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let restored = done(Environments::read_snapshot(
        &host,
        &mut restored_budget,
        &mut input,
        |_| true,
        |_| false,
    ))
    .unwrap();
    input.reconcile(&restored_budget).unwrap();
    input.finish().unwrap();
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        assert_eq!(restored_budget.used(resource), budget.used(resource));
    }
    assert_eq!(
        restored.own(&host, &mut restored_budget, scope, Y),
        Ok(None)
    );
    assert_eq!(
        restored.resolve_private(&host, &mut restored_budget, scope, X),
        Ok(None)
    );
    assert_eq!(env.next_index(), Ok(next));
    assert_eq!(env.own(&host, &mut budget, scope, Y), Ok(None));
    assert_eq!(env.resolve_private(&host, &mut budget, scope, X), Ok(None));
    let id = env
        .create(&host, &mut budget, scope, Y, BindingKind::Mutable)
        .unwrap();
    assert_eq!(env.own(&host, &mut budget, scope, Y), Ok(Some(id)));
}

/// A shifted writable host view cannot redirect a binding update or
/// publish staged names on an adjacent lexical scope.
#[test]
fn shifted_view_cannot_choose_another_live_record() {
    const SLOT_BYTES: usize = 56;
    assert_eq!(size_of::<EnvironmentSlot>(), SLOT_BYTES);
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 8)).unwrap();
    let scope = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let peer = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    let x = env
        .create(&host, &mut budget, scope, X, BindingKind::Mutable)
        .unwrap();
    let y = env
        .create(&host, &mut budget, scope, Y, BindingKind::Mutable)
        .unwrap();
    *host.exposed.lock().unwrap() = View::ShiftBoth;
    let result = env.initialize(&host, &mut budget, x, Value::Null);
    *host.exposed.lock().unwrap() = View::Original;
    assert_eq!(env.get(y), Ok(None));
    assert_eq!(result, Err(Fault::InvalidState));
    env.initialize(&host, &mut budget, x, Value::Null).unwrap();
    let mut group = env.declarations(scope).unwrap();
    group.private(&host, &mut budget, X).unwrap().unwrap();
    *host.exposed.lock().unwrap() = View::ShiftBoth;
    assert_eq!(
        group.commit_with(&host, &mut budget, |_| panic!("published a shifted scope")),
        Err(Fault::InvalidState)
    );
    *host.exposed.lock().unwrap() = View::Original;
    assert_eq!(env.resolve_private(&host, &mut budget, peer, X), Ok(None));
    let mut group = env.declarations(scope).unwrap();
    group.private(&host, &mut budget, X).unwrap().unwrap();
    group.commit(&host, &mut budget).unwrap();
    assert!(
        env.resolve_private(&host, &mut budget, scope, X)
            .unwrap()
            .is_some()
    );
}

/// A matching live balance cannot pay for replacing another arena's scopes.
#[test]
fn growth_keeps_the_original_account() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let [mut owner, mut other] = [(), ()].map(|()| Budget::new(&policy));
        let mut env = Environments::new();
        let mut second = Environments::new();
        done(env.reserve(&host, &mut owner, 1)).unwrap();
        done(second.reserve(&host, &mut other, 1)).unwrap();
        let child = env.nest_checked(&host, &mut owner, GLOBAL).unwrap();
        let bytes = owner.used(Resource::MemoryBytes);
        let fuel = other.used(Resource::Fuel);
        assert_eq!(other.used(Resource::MemoryBytes), bytes);
        let result = done(env.reserve(&host, &mut other, 1));
        assert_eq!(result, Err(Fault::InvalidState));
        assert_eq!(other.used(Resource::MemoryBytes), bytes);
        assert_eq!(other.used(Resource::Fuel), fuel);
        assert_eq!(owner.used(Resource::MemoryBytes), bytes);
        done(env.reserve(&host, &mut owner, 1)).unwrap();
        assert_eq!(owner.used(Resource::MemoryBytes), 2 * bytes);
        assert_eq!(env.outer(child), Ok(Some(GLOBAL)));
    }
}

/// A live module index must accept only sequences that restore can rebuild.
#[test]
fn module_index_order() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 4)).unwrap();
    env.nest_module(&host, &mut budget, 1).unwrap();
    let lower = env.nest_module(&host, &mut budget, 0);
    env.nest_module(&host, &mut budget, 2).unwrap();

    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    env.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut staged) = Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let mut restored = done(Environments::read_linked_snapshot(
        &host,
        &mut staged,
        &mut input,
        |_| Ok(false),
        |_, _| Ok(false),
        |_| Ok(true),
        |_, _, _| Ok(false),
    ))
    .unwrap();
    input.finish().unwrap();
    assert_eq!(lower, Err(Fault::InvalidState));

    // Restored scopes keep their last index even across rejected writes.
    done(restored.reserve(&host, &mut staged, 1)).unwrap();
    for invalid in [0, 1, 2] {
        assert_eq!(
            restored.nest_module(&host, &mut staged, invalid),
            Err(Fault::InvalidState)
        );
    }
    restored.nest_module(&host, &mut staged, u32::MAX).unwrap();
}

/// A stopped lexical arena cannot publish staged names under a new task.
#[test]
fn a_peer_cannot_publish_cancelled_declarations() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let [mut owner, mut peer] = [(), ()].map(|()| Budget::new(&policy));
        let mut env = Environments::new();
        done(env.reserve(&host, &mut owner, 2)).unwrap();
        let child = env.nest_checked(&host, &mut owner, GLOBAL).unwrap();
        let mut group = env.declarations(child).unwrap();
        group.private(&host, &mut owner, X).unwrap().unwrap();
        host.cancelled.store(true, Relaxed);
        assert_eq!(owner.check(&host), Err(Fault::Cancelled));
        host.cancelled.store(false, Relaxed);
        let result = group.commit(&host, &mut peer);
        assert_eq!(env.resolve_private(&host, &mut peer, child, X), Ok(None));
        assert_eq!(result, Err(Fault::InvalidState));
    }
}

/// Refusing foreign staging spends no peer fuel and leaves room to retry.
#[test]
fn staged_declarations_keep_the_arena_payer() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let [mut owner, mut peer] = [(), ()].map(|()| Budget::new(&policy));
        let mut env = Environments::new();
        done(env.reserve(&host, &mut owner, 2)).unwrap();
        let child = env.nest_checked(&host, &mut owner, GLOBAL).unwrap();
        let mut group = env.declarations(child).unwrap();
        assert_eq!(group.private(&host, &mut peer, X), Err(Fault::InvalidState));
        assert_eq!(
            group.create(&host, &mut peer, X, BindingKind::Mutable, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            group.body_var(&host, &mut peer, X, false),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.used(Resource::Fuel), 0);
        group.private(&host, &mut owner, X).unwrap().unwrap();
        group.commit(&host, &mut owner).unwrap();
        assert!(
            env.resolve_private(&host, &mut owner, child, X)
                .unwrap()
                .is_some()
        );
    }
}

/// Cancellation while lending the scope must precede any related publication.
#[test]
fn a_cancelled_view_cannot_run_the_publisher() {
    // Check both the single lexical view and the split declaration view.
    for split in [false, true] {
        // A write callback can erase a stop raised by the preceding read.
        for view in [View::Original, View::Pulse, View::ShiftWrite] {
            let host = TestHost::default();
            let mut owner = Budget::new(&Policy::default());
            let mut env = Environments::new();
            done(env.reserve(&host, &mut owner, 3)).unwrap();
            let parent = env.nest_checked(&host, &mut owner, GLOBAL).unwrap();
            let child = env.nest_checked(&host, &mut owner, parent).unwrap();
            let mut group = if split {
                env.eval_declarations(&host, &mut owner, child, parent)
                    .unwrap()
            } else {
                env.declarations(child).unwrap()
            };
            if split {
                group
                    .create(&host, &mut owner, X, BindingKind::Mutable, None)
                    .unwrap()
                    .unwrap();
            } else {
                group.private(&host, &mut owner, X).unwrap().unwrap();
            }
            *host.exposed.lock().unwrap() = view;
            *host.views.lock().unwrap() = Some(1);
            let result = group.commit_with(&host, &mut owner, |_| {
                panic!("published after cancellation")
            });
            assert_eq!(result, Err(Fault::Cancelled));
            *host.views.lock().unwrap() = None;
            *host.exposed.lock().unwrap() = View::Original;
            assert_eq!(owner.check(&host), Err(Fault::Cancelled));
            let mut probe = Budget::new(&Policy::default());
            assert_eq!(env.own(&host, &mut probe, child, X), Ok(None));
            assert_eq!(env.resolve_private(&host, &mut probe, child, X), Ok(None));
        }
    }
}

/// A peer cannot write a live lexical cell even when both arenas use the same id.
#[test]
fn binding_writes_require_the_issuing_payer() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let [mut owner, mut peer] = [(), ()].map(|()| Budget::new(&policy));
        let mut env = Environments::new();
        let mut other = Environments::new();
        done(env.reserve(&host, &mut owner, 1)).unwrap();
        done(other.reserve(&host, &mut peer, 1)).unwrap();
        let x = env
            .create(&host, &mut owner, GLOBAL, X, BindingKind::Mutable)
            .unwrap();
        let y = other
            .create(&host, &mut peer, GLOBAL, Y, BindingKind::Mutable)
            .unwrap();
        assert_eq!(x, y);
        let result = env.initialize(&host, &mut peer, y, Value::Undefined);
        assert_eq!(env.get(x), Ok(None));
        assert_eq!(result, Err(Fault::InvalidState));
        env.initialize(&host, &mut owner, x, Value::Null).unwrap();
        assert_eq!(
            env.set(&host, &mut peer, y, Value::Undefined, false),
            Err(Fault::InvalidState)
        );
        assert_eq!(env.get(x), Ok(Some(Value::Null)));
        assert_eq!(
            env.set(&host, &mut owner, x, Value::Undefined, false),
            Ok(Assignment::Done)
        );
    }
}

/// Cancellation on the receiver view cannot bind the first super result.
#[test]
fn cancelled_receiver() {
    for policy in [Policy::default(), Policy::permissive()] {
        // Neither a refused write nor a write that clears the stop permits retry.
        for view in [View::Original, View::Pulse, View::ShiftWrite] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut env = Environments::new();
            done(env.reserve(&host, &mut budget, 2)).unwrap();
            let callee = ObjectId::new(23);
            let base = env
                .nest_derived(&host, &mut budget, GLOBAL, callee, ObjectId::new(12))
                .unwrap();
            // A direct receiver makes the last read immediately precede the write.
            let arrow = if matches!(view, View::Pulse) {
                base
            } else {
                env.nest_checked(&host, &mut budget, base).unwrap()
            };
            let before = env.this(&host, &mut budget, arrow).unwrap();
            *host.views.lock().unwrap() = Some(1);
            *host.exposed.lock().unwrap() = view;
            let bind = |env: &mut Environments, budget: &mut Budget| {
                env.bind_receiver(&host, budget, arrow, callee, ObjectId::new(15))
            };
            let first = bind(&mut env, &mut budget);
            *host.views.lock().unwrap() = None;
            *host.exposed.lock().unwrap() = View::Original;
            let retry = bind(&mut env, &mut budget);
            assert_eq!(
                (first, retry),
                (Err(Fault::Cancelled), Err(Fault::Cancelled))
            );
            let mut probe = Budget::new(&policy);
            assert_eq!(env.this(&host, &mut probe, arrow), Ok(before));
        }
    }
}

/// Lending a result claim may cancel without publishing it or changing a prior claim.
#[test]
fn cancelled_module_result() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut env = Environments::new();
        done(env.reserve(&host, &mut budget, 2)).unwrap();
        let a = env.nest_module(&host, &mut budget, 12).unwrap();
        let b = env.nest_module(&host, &mut budget, 23).unwrap();
        let one = ObjectId::new(71);
        env.start_module(&host, &mut budget, b, 23, one).unwrap();
        *host.views.lock().unwrap() = Some(1);
        assert_eq!(
            env.start_module(&host, &mut budget, a, 12, ObjectId::new(72)),
            Err(Fault::Cancelled)
        );
        *host.views.lock().unwrap() = None;
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        let work = || Ok::<_, Fault<fmt::Error>>(());
        assert_eq!(env.module_evaluation(12, work), Ok(None));
        assert_eq!(env.module_evaluation(23, work), Ok(Some(one)));
    }
}

/// Only the account funding the arena may extend or retire its live prefix.
#[test]
fn a_peer_cannot_recycle_a_live_call() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let [mut owner, mut peer] = [(), ()].map(|()| Budget::new(&policy));
        let mut env = Environments::new();
        done(env.reserve(&host, &mut owner, 3)).unwrap();
        let base = env
            .nest_callee(
                &host,
                &mut owner,
                GLOBAL,
                ObjectId::new(1),
                Value::Null,
                None,
            )
            .unwrap();
        let result = env.leave_call(&host, &mut peer, base);
        assert_eq!(env.outer(base), Ok(Some(GLOBAL)));
        assert_eq!(result, Err(Fault::InvalidState));
        assert_eq!(
            env.enter_private_call(&host, &mut peer, base, None, 0),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.nest_module(&host, &mut peer, 12),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            env.nest_checked(&host, &mut peer, base),
            Err(Fault::InvalidState)
        );
        let child = env.nest_checked(&host, &mut owner, base).unwrap();
        assert_eq!(
            env.discard_empty_lexical(&host, &mut peer, child),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.used(Resource::Fuel), 0);
        env.discard_empty_lexical(&host, &mut owner, child).unwrap();
        env.leave_call(&host, &mut owner, base).unwrap();
        assert_eq!(env.next_index().unwrap().get(), base.index());
    }
}

/// Retiring the original scope storage cannot leave growth underfunded.
#[test]
fn retiring_storage_keeps_lexical_growth_funded() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 1)).unwrap();
    let outer = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    env.initialize(&host, &mut budget, outer, Value::Null)
        .unwrap();
    host.panic_on_drop.store(true, Relaxed);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        done(env.reserve(&host, &mut budget, 1))
    }))
    .unwrap_err();
    let nested = env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
    assert_eq!(env.resolve(&host, &mut budget, nested, X), Ok(Some(outer)));
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        2 * size_of::<EnvironmentSlot>()
    );
    done(env.reserve(&host, &mut budget, 2)).unwrap();
    assert_eq!(env.get(outer), Ok(Some(Value::Null)));
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        4 * size_of::<EnvironmentSlot>()
    );
}

#[test]
fn collection_reindexes_both_module_tries_without_changing_their_owner() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let host = TestHost::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut env = Environments::new();
        let mut budget = Budget::new(&policy);
        done(env.reserve(&host, &mut budget, 3)).unwrap();
        env.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let a = env.nest_module(&host, &mut budget, 5).unwrap();
        let b = env.nest_module(&host, &mut budget, 8).unwrap();
        env.start_module(&host, &mut budget, b, 8, ObjectId::new(3))
            .unwrap();
        env.start_module(&host, &mut budget, a, 5, ObjectId::new(7))
            .unwrap();
        let owner = env.module_scopes(&budget).unwrap();
        let paid = budget.used(Resource::MemoryBytes);

        let lengths = [8, env.gc_len().unwrap(), 9, 0, 0, 0, 0, 0];
        let mut slots = vec![GcSlot::default(); lengths.iter().sum()];
        let mut gc = Gc::new(&mut slots, lengths, &|| false).unwrap();
        let trace = env.gc_roots(&mut gc).unwrap();
        assert_eq!(
            trace.compact(&mut gc, &mut budget),
            Err(Fault::InvalidState)
        );
        assert_eq!(env.gc_len(), Ok(4));
        let work = || Ok::<_, Fault<<TestHost as Host>::Error>>(());
        for paid in [false, true] {
            let mut gc = Gc::new(&mut slots, lengths, &|| false).unwrap();
            let trace = env.gc_roots(&mut gc).unwrap();
            while let Some((space, id)) = gc.pop().unwrap() {
                if space == Space::Environment {
                    trace.visit(id, &mut gc).unwrap();
                }
            }
            gc.plan().unwrap();
            assert_eq!(trace.visit(a.index(), &mut gc), Err(Fault::InvalidState));
            if paid {
                trace.compact(&mut gc, &mut budget).unwrap();
            } else {
                let mut peer = Budget::new(&policy);
                assert_eq!(trace.compact(&mut gc, &mut peer), Err(Fault::InvalidState));
                assert!(matches!(env.gc_roots(&mut gc), Err(Fault::InvalidState)));
                assert_eq!(env.module_evaluation(5, work), Ok(Some(ObjectId::new(7))));
            }
        }
        assert_eq!(env.gc_len(), Ok(3));
        assert!(env.module_scopes(&budget).unwrap() == owner);
        assert_eq!(budget.used(Resource::MemoryBytes), paid);
        assert_eq!(env.module_evaluation(0, work), Ok(Some(ObjectId::new(1))));
        assert_eq!(env.module_evaluation(1, work), Ok(Some(ObjectId::new(0))));
        let c = env.nest_module(&host, &mut budget, 2).unwrap();
        for index in 0..2 {
            assert_eq!(
                env.start_module(&host, &mut budget, c, 2, ObjectId::new(index)),
                Err(Fault::InvalidState)
            );
        }
        env.start_module(&host, &mut budget, c, 2, ObjectId::new(2))
            .unwrap();
    }
}

#[test]
fn equally_sized_arenas_cannot_exchange_relocation_plans() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let host = TestHost::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut live = Environments::new();
        let mut peer = Environments::new();
        done(live.reserve(&host, &mut budget, 1)).unwrap();
        live.nest_module(&host, &mut budget, 3).unwrap();
        done(peer.reserve(&host, &mut budget, 1)).unwrap();
        peer.nest_checked(&host, &mut budget, GLOBAL).unwrap();
        let lengths = [0, live.gc_len().unwrap(), 4, 0, 0, 0, 0, 0];
        let mut buf = vec![GcSlot::default(); lengths.iter().sum()];
        let mut gc = Gc::new(&mut buf, lengths, &|| false).unwrap();
        let other = peer.gc_roots(&mut gc).unwrap();
        let mut local = vec![GcSlot::default(); lengths.iter().sum()];
        let mut own = Gc::new(&mut local, lengths, &|| false).unwrap();
        let trace = live.gc_roots(&mut own).unwrap();
        assert_eq!(trace.visit(0, &mut gc), Err(Fault::InvalidState));
        while let Some((space, id)) = gc.pop().unwrap() {
            if space == Space::Environment {
                other.visit(id, &mut gc).unwrap();
            }
        }
        gc.plan().unwrap();
        let paid = budget.used(Resource::MemoryBytes);
        assert_eq!(
            trace.compact(&mut gc, &mut budget),
            Err(Fault::InvalidState)
        );
        assert_eq!(live.gc_len(), Ok(2));
        assert_eq!(budget.used(Resource::MemoryBytes), paid);
        other.compact(&mut gc, &mut budget).unwrap();
        assert_eq!(peer.gc_len(), Ok(1));
    }
}

/// Matching read and write views of an old bank cannot initialize a const twice.
#[test]
fn immutable_binding_rejects_an_older_bank() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 1)).unwrap();
    let binding = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Immutable)
        .unwrap();
    *host.exposed.lock().unwrap() = View::Capture;
    env.initialize(&host, &mut budget, binding, Value::Boolean(true))
        .unwrap();
    *host.exposed.lock().unwrap() = View::Stale;
    assert_eq!(
        env.initialize(&host, &mut budget, binding, Value::Boolean(false)),
        Err(Fault::InvalidState)
    );
    assert_eq!(env.get(binding), Err(Fault::InvalidState));
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    assert_eq!(
        env.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    );
    *host.exposed.lock().unwrap() = View::Original;
    assert_eq!(env.get(binding), Ok(Some(Value::Boolean(true))));
    done(env.reserve(&host, &mut budget, 8)).unwrap();
    assert_eq!(env.get(binding), Ok(Some(Value::Boolean(true))));
}

/// A mutable view cannot clear cancellation raised by its readable counterpart.
#[test]
fn assigning_a_binding_observes_both_provider_views() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 1)).unwrap();
    let binding = env
        .create(&host, &mut budget, GLOBAL, X, BindingKind::Mutable)
        .unwrap();
    env.initialize(&host, &mut budget, binding, Value::Boolean(true))
        .unwrap();
    *host.exposed.lock().unwrap() = View::Pulse;
    assert_eq!(
        env.set(&host, &mut budget, binding, Value::Null, false),
        Err(Fault::Cancelled)
    );
    *host.exposed.lock().unwrap() = View::Original;
    *host.views.lock().unwrap() = None;
    assert_eq!(env.get(binding), Ok(Some(Value::Boolean(true))));
    assert_eq!(
        env.set(&host, &mut budget, binding, Value::Null, false),
        Err(Fault::Cancelled)
    );
}

/// Only a complete relocation can publish a new evaluation promise identity.
#[test]
fn interrupted_environment_rebuild() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    let host = TestHost::default();
    let work = || Ok::<_, Fault<<TestHost as Host>::Error>>(());
    let mut revoked = false;
    for stop in 1.. {
        let mut env = Environments::new();
        let mut budget = Budget::new(&Policy::default());
        done(env.reserve(&host, &mut budget, 1)).unwrap();
        let a = env.nest_module(&host, &mut budget, 0).unwrap();
        env.start_module(&host, &mut budget, a, 0, ObjectId::new(3))
            .unwrap();
        let lengths = [4, env.gc_len().unwrap(), 1, 0, 0, 0, 0, 0];
        let mut slots = vec![GcSlot::default(); lengths.iter().sum()];
        let polls = std::sync::atomic::AtomicUsize::new(stop);
        let cancel = || polls.fetch_add(1, Relaxed) == stop - 1;
        let mut gc = Gc::new(&mut slots, lengths, &cancel).unwrap();
        let trace = env.gc_roots(&mut gc).unwrap();
        while let Some((space, id)) = gc.pop().unwrap() {
            if space == Space::Environment {
                trace.visit(id, &mut gc).unwrap();
            }
        }
        gc.plan().unwrap();
        let paid = budget.used(Resource::MemoryBytes);
        polls.store(0, Relaxed);
        let result = trace.compact(&mut gc, &mut budget);
        let read = env.module_evaluation(0, work);
        assert_eq!(budget.used(Resource::MemoryBytes), paid);
        if polls.load(Relaxed) < stop {
            result.unwrap();
            assert_eq!(read, Ok(Some(ObjectId::new(0))));
            break;
        }
        assert_eq!(result, Err(Fault::Cancelled));
        if matches!(read, Err(Fault::InvalidState)) {
            assert_ne!(stop, 1);
            revoked = true;
            assert_eq!(env.gc_len(), Err(Fault::InvalidState));
            assert_eq!(env.next_index(), Err(Fault::InvalidState));
            assert_eq!(env.check_payer(&budget), Err(Fault::InvalidState));
        } else {
            assert!(!revoked);
            assert_eq!(read, Ok(Some(ObjectId::new(3))), "poll {stop}");
        }
    }
    assert!(revoked);
}

/// A cancelled module claim cannot publish a promise or consume its slot.
#[test]
fn claiming_a_promise_observes_both_provider_views() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut env = Environments::new();
    done(env.reserve(&host, &mut budget, 1)).unwrap();
    let scope = env.nest_module(&host, &mut budget, 0).unwrap();
    *host.exposed.lock().unwrap() = View::Pulse;
    assert_eq!(
        env.start_module(&host, &mut budget, scope, 0, ObjectId::new(3)),
        Err(Fault::Cancelled)
    );
    *host.exposed.lock().unwrap() = View::Original;
    *host.views.lock().unwrap() = None;
    let work = || Ok::<_, Fault<fmt::Error>>(());
    assert_eq!(env.module_evaluation(0, work), Ok(None));
    assert_eq!(
        env.start_module(&host, &mut budget, scope, 0, ObjectId::new(3)),
        Err(Fault::Cancelled)
    );
}

/// A saved lexical binding must come from the table funded by the encoder.
#[test]
fn saved_bindings_keep_their_payer() {
    let host = TestHost::default();
    let policy = Policy::default();
    let [mut owner, mut peer] = [(), ()].map(|()| Budget::new(&policy));
    let mut target = Environments::new();
    let mut other = Environments::new();
    let bind = |env: &mut Environments, payer: &mut Budget, value| {
        done(env.reserve(&host, payer, 1)).unwrap();
        let cell = env
            .create(&host, payer, GLOBAL, X, BindingKind::Mutable)
            .unwrap();
        env.initialize(&host, payer, cell, value).unwrap();
        cell
    };
    let cell = bind(&mut target, &mut owner, Value::Null);
    assert_eq!(bind(&mut other, &mut peer, Value::Undefined), cell);
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &owner, 1).unwrap();
    assert!(matches!(
        other.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    target.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut resumed) = Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let restored = done(Environments::read_snapshot(
        &host,
        &mut resumed,
        &mut input,
        |_| true,
        |_| false,
    ))
    .unwrap();
    input.finish().unwrap();
    assert_eq!(restored.get(cell), Ok(Some(Value::Null)));
}
