#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{TryReserveError, VecDeque};
use std::convert::Infallible;
use std::future::{Future, pending};
use std::num::NonZeroU32;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bootstrap::{additional_capacity, initialize, populate};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::ErrorKind;
use jillclimb_collection::{CollectionAccess, Collections};
use jillclimb_extension::HostInput::{Argument, Receiver};
use jillclimb_extension::Installation::Binding;
use jillclimb_extension::{
    ArgumentSlots, Completion, ExtensionHost, ExtensionId, HostBinding, HostDispatch, HostFrame,
    HostResult, HostStores, OwnValue, RealmSetup, Target, bind, inspect_ordinary, install, invoke,
};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, HostCallable, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_host_roots::{RootHost, RootSlot, Roots};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Capability, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::{Atom, Decoder, Encoder, Reader, Writer};
use jillclimb_value::{ObjectId, PropertyKey, Value};

static PAIR_UNLOCK: std::sync::Barrier = std::sync::Barrier::new(2);

const WRITE_BUFFER: u32 = 10;
const CANCEL_WRITE: u32 = 11;
const CANCEL_MIRROR: u32 = 12;
const TRANSIENT_MIRROR: u32 = 152;
const TRANSIENT_BOUND_MIRROR: u32 = 153;
const READ_MIRROR: u32 = 154;
const WRITE_MIRROR: u32 = 155;
const KEEP_REFUSE: u32 = 13;
const KEEP_PENDING: u32 = 14;
const KEEP_CANCEL: u32 = 15;
const CALLBACK: u32 = 37;
const STOP_PROMISE: u32 = 41;
const STOP_INPUT: u32 = 43;
const STOP_BEFORE_INPUT: u32 = 44;
const STOP_ON_REFUSAL: u32 = 45;
const STOP_DURING_PROMISE: u32 = 46;
const STOP_NATIVE_GRANT: u32 = 47;

const REFUSE_BUILTIN: u32 = 42;
const REPLACEMENT: u32 = 38;
const PRIVATE_MAP: u32 = 16;
const RETURN_ROOT: u32 = 51;
const PRIVATE_ROOT: u32 = 40;
const UTF16: u32 = 17;
const ARRAY_OUTPUT: u32 = 18;

thread_local! {
    static DECODE_CANCEL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

type Services = TestHost<'static>;

#[derive(Default)]
struct TestHost<'a> {
    bound: std::sync::OnceLock<jillclimb_snapshot::RootKey>,
    peer_buffer: Option<ObjectId>,
    peer_array: Option<&'a jillclimb_extension::OutputArray<'a>>,
    stop_decode: bool,
    stop_producer: Option<Stop>,
    disable_native: AtomicBool,
    reply_with_promise: AtomicBool,
    refuse_roots: AtomicBool,
    cancel_on_refusal: Option<Arc<AtomicBool>>,
    park: AtomicBool,
    calls: AtomicUsize,
    cancel: Arc<AtomicBool>,
    cancel_on_lend: Arc<AtomicBool>,
}

impl Host for TestHost<'_> {
    type Error = TryReserveError;

    async fn refill(
        &self,
        request: jillclimb_policy::Request,
    ) -> Result<std::num::NonZeroUsize, jillclimb_policy::PumpError> {
        std::future::poll_fn(|_| {
            if self.park.load(Relaxed) {
                Poll::Pending
            } else {
                Poll::Ready(Ok(request.minimum()))
            }
        })
        .await
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed) || (self.stop_decode && DECODE_CANCEL.get())
    }
}

impl CollectionAccess for TestHost<'_> {
    type CollectionError = TryReserveError;
    type Tables = Local;

    fn collection_provider(&self) -> &Local {
        &Local
    }
}

impl HeapHost for TestHost<'_> {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

impl BigIntHost for TestHost<'_> {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, count: usize) -> Result<Self::BigIntBuffer, Self::Error> {
        Local.bigint_buffer(count).await
    }
}

type Slot = jillclimb_buffers::BufferSlot<<Local as BufferHost>::BufferBytes>;

struct Slots {
    rows: <Local as BufferHost>::BufferSlots,
    cancel: Arc<AtomicBool>,
    cancel_on_lend: Arc<AtomicBool>,
}

impl AsRef<[Slot]> for Slots {
    fn as_ref(&self) -> &[Slot] {
        self.rows.as_ref()
    }
}

impl AsMut<[Slot]> for Slots {
    fn as_mut(&mut self) -> &mut [Slot] {
        if self.cancel_on_lend.swap(false, Relaxed) {
            self.cancel.store(true, Relaxed);
        }
        self.rows.as_mut()
    }
}

impl BufferHost for TestHost<'_> {
    type BufferBytes = <Local as BufferHost>::BufferBytes;
    type BufferSlots = Slots;

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Self::Error> {
        Ok(Slots {
            rows: Local.buffer_slots(count).await?,
            cancel: Arc::clone(&self.cancel),
            cancel_on_lend: Arc::clone(&self.cancel_on_lend),
        })
    }

    async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Self::Error> {
        Local.buffer_bytes(count).await
    }
}

thread_local! {
    static PAUSE_UNLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FIRST_ROOT_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CANCEL_UNLOCK: std::cell::Cell<Option<Arc<AtomicBool>>> = const { std::cell::Cell::new(None) };
    static SKIP_UNLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_UNLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct Lock<T>(std::sync::Mutex<T>);

impl<T> jillclimb_realm_lease::Lock<T> for Lock<T> {
    fn occupied(value: T) -> Self {
        Self(std::sync::Mutex::new(value))
    }

    fn with(&self, edit: impl FnOnce(&mut T)) {
        edit(&mut self.0.lock().unwrap());
        if !SKIP_UNLOCK.replace(false)
            && let Some(flag) = CANCEL_UNLOCK.take()
        {
            flag.store(true, Relaxed);
        }
        if PAUSE_UNLOCK.replace(false) {
            PAIR_UNLOCK.wait();
            PAIR_UNLOCK.wait();
        }
        assert!(!FAIL_UNLOCK.replace(false), "after unlock");
    }
}

struct RootStorage {
    slots: Vec<RootSlot>,
    reversed: bool,
}

impl AsMut<[RootSlot]> for RootStorage {
    fn as_mut(&mut self) -> &mut [RootSlot] {
        let reversed = std::thread::panicking();
        if self.reversed != reversed {
            self.slots.reverse();
            self.reversed = reversed;
        }
        if FIRST_ROOT_ONLY.get() {
            return &mut self.slots[..1];
        }
        &mut self.slots
    }
}

impl RootHost for TestHost<'_> {
    type Lock<T: Send> = Lock<T>;
    type RootSlots = RootStorage;

    fn root_slots(&self, len: usize) -> Result<Self::RootSlots, Fault<Self::Error>> {
        if self.refuse_roots.swap(false, Relaxed) {
            if let Some(signal) = &self.cancel_on_refusal {
                signal.store(true, Relaxed);
            }
            return Err(Fault::Capacity);
        }
        Ok(RootStorage {
            slots: (0..len).map(|_| RootSlot::default()).collect(),
            reversed: false,
        })
    }
}

#[derive(Clone, Copy)]
enum Stop {
    UnknownSize,
    Refusal,
    Exhaustion,
    Drop,
}

struct StoppingUnits<'a> {
    flag: &'a AtomicBool,
    refuse: bool,
    stop: Stop,
}

impl Iterator for StoppingUnits<'_> {
    type Item = Result<u16, u32>;

    fn next(&mut self) -> Option<Self::Item> {
        self.flag.store(!matches!(self.stop, Stop::Drop), Relaxed);
        std::mem::take(&mut self.refuse).then_some(Err(17))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if matches!(self.stop, Stop::UnknownSize) {
            return (0, None);
        }
        let left = usize::from(self.refuse);
        (left, Some(left))
    }
}

impl ExactSizeIterator for StoppingUnits<'_> {}

impl Drop for StoppingUnits<'_> {
    fn drop(&mut self) {
        self.flag.store(matches!(self.stop, Stop::Drop), Relaxed);
    }
}

impl ExtensionHost for TestHost<'_> {
    fn native_service(&self, service: ExtensionId) -> bool {
        if self.disable_native.load(Relaxed) {
            return false;
        }
        matches!(
            service.index(),
            PRIVATE_MAP
                | PRIVATE_ROOT
                | STOP_NATIVE_GRANT
                | CALLBACK
                | REPLACEMENT
                | UTF16
                | ARRAY_OUTPUT
        )
    }

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, id, call) = request.into_parts();
        host.calls.fetch_add(1, Relaxed);
        match id.index() {
            ARRAY_OUTPUT => {
                let mut call = call.native().unwrap();
                let array = call.array().await.unwrap();
                let current = call.array_buffer(&[7]).await.unwrap();
                if host.stop_decode {
                    let result = call
                        .indexed_buffer(current, 1, |_| {
                            DECODE_CANCEL.set(true);
                            Err(17u32)
                        })
                        .await;
                    assert_eq!(result, Err(jillclimb_extension::OutputError));
                    assert!(DECODE_CANCEL.replace(false));
                    return Ok(Some(
                        call.finish(jillclimb_extension::NativeResult::Return(Value::Null)),
                    ));
                }
                if let Some(peer) = host.peer_array {
                    // A guessed slot may alias an input in this heap.
                    // Conversion creates a fresh, distinct destination.
                    let foreign = host.peer_buffer.unwrap();
                    assert_eq!(current, foreign);
                    let refused = call.indexed_buffer(foreign, 1, |_| Err(17u32)).await;
                    assert_eq!(refused, Ok(Err(17)));
                    let result = call
                        .indexed_buffer(foreign, 1, |_| {
                            Ok::<_, jillclimb_extension::OutputError>(42)
                        })
                        .await
                        .unwrap()
                        .unwrap();
                    let actual = call.bytes_by_id(current).unwrap().unwrap()[0];
                    assert_ne!(result, current);
                    assert_eq!(actual, 7);
                    assert_eq!(call.bytes_by_id(result).unwrap().unwrap(), &[42]);

                    assert_eq!(
                        call.push(peer, Value::Null).await,
                        Err(jillclimb_extension::OutputError)
                    );
                    return Ok(None);
                }
                let peer = TestHost {
                    peer_buffer: Some(current),
                    peer_array: Some(&array),
                    ..TestHost::default()
                };
                assert!(matches!(array_output(&peer), Err(Fault::InvalidState)));
                assert_eq!(call.bytes_by_id(current).unwrap().unwrap(), &[7]);
                call.push(&array, Value::Boolean(true)).await.unwrap();
                let id = array.finish(&mut call).unwrap();
                let first = call.own_data(id, 0u32).await.unwrap();
                Ok(Some(
                    call.finish(jillclimb_extension::NativeResult::Return(first)),
                ))
            }
            UTF16 => {
                let mut call = call.native().unwrap();
                if let Some(stop) = host.stop_producer {
                    let units = StoppingUnits {
                        flag: &host.cancel,
                        refuse: !matches!(stop, Stop::Exhaustion),
                        stop,
                    };
                    let _ = call.utf16(units).await;
                    if matches!(stop, Stop::Drop) {
                        assert!(host.cancel.swap(false, Relaxed));
                    }
                    return Ok(Some(
                        call.finish(jillclimb_extension::NativeResult::Return(Value::Null)),
                    ));
                }
                let units = [Ok(42), Err(17u32)];
                assert_eq!(call.utf16(units.into_iter()).await.unwrap(), Err(17));
                let retry = [Ok::<_, u32>(0xd800), Ok(43)];
                let id = call.utf16(retry.into_iter()).await.unwrap().unwrap();
                assert_eq!(call.string(id).unwrap(), &[0xd800, 43]);
                Ok(Some(call.finish(
                    jillclimb_extension::NativeResult::Return(Value::String(id)),
                )))
            }
            STOP_NATIVE_GRANT => {
                let mut call = call.native().unwrap();
                // Skip the loan that duplicates the existing reference.
                SKIP_UNLOCK.set(true);
                CANCEL_UNLOCK.set(Some(Arc::clone(&host.cancel)));
                let pending = call.prepare_callee();
                assert!(host.cancel.swap(false, Relaxed));
                assert!(matches!(pending, Err(Fault::Cancelled)));
                Ok(None)
            }
            PRIVATE_ROOT => {
                let mut call = call.native().unwrap();
                // Owning this callee does not authorize a new native catalog.
                assert!(call.installation().is_none());
                let bound = *host
                    .bound
                    .get_or_init(|| call.prepare_callee().unwrap().commit().key());
                let grant = call.resolve(bound).unwrap();
                assert_eq!(grant, Value::Object(call.binding().unwrap()));
                Ok(Some(
                    call.finish(jillclimb_extension::NativeResult::Return(grant)),
                ))
            }
            PRIVATE_MAP => {
                let mut call = call.native().unwrap();
                let result = if let Some(map) = call.context() {
                    call.map_get(map, Value::Null).unwrap()
                } else {
                    let map = call.private_map(false).await.unwrap();
                    let value = call.receiver();
                    call.map_set(map, Value::Null, value).await.unwrap();
                    let method = call.method("read", 0, map, 0, false).await.unwrap();
                    Value::Object(method)
                };
                Ok(Some(
                    call.finish(jillclimb_extension::NativeResult::Return(result)),
                ))
            }
            1 => {
                let Value::String(_) = call.arguments()[0] else {
                    panic!("missing argument")
                };
                assert_eq!(call.string(Argument(0)).unwrap(), &[0xd800, 42]);
                assert!(matches!(call.bigint(Argument(0)), Err(Fault::InvalidState)));
                assert!(matches!(
                    call.string(Argument(usize::MAX)),
                    Err(Fault::InvalidState)
                ));
                assert!(matches!(call.string(Receiver), Err(Fault::InvalidState)));
                Ok(call.return_argument(0))
            }
            2 => Ok(Some(call.throw_receiver())),
            3 => Ok(call.return_argument(usize::MAX)),
            4 => Ok(call.throw_argument(usize::MAX)),
            5 => Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err()),
            6 => pending().await,
            REFUSE_BUILTIN => {
                let _ = call
                    .call_builtin(
                        jillclimb_extension::HostBuiltin::JsonStringify,
                        Argument(0),
                        0,
                        Receiver,
                    )
                    .unwrap();
                Ok(Some(HostResult::Error(ErrorKind::Type)))
            }
            STOP_BEFORE_INPUT | STOP_ON_REFUSAL => {
                let mut call = call;
                if id.index() == STOP_BEFORE_INPUT {
                    host.cancel.store(true, Relaxed);
                }
                let publication = call.persist(Receiver);
                assert!(host.cancel.swap(false, Relaxed));
                assert!(
                    matches!(publication, Err(Fault::Cancelled)),
                    "{publication:?}"
                );
                Ok(Some(HostResult::Error(ErrorKind::Type)))
            }
            STOP_DURING_PROMISE => {
                assert!(call.pending_promise().await.is_err());
                assert!(host.cancel.swap(false, Relaxed));
                Ok(None)
            }
            STOP_INPUT => {
                let mut call = call;
                let held = call.retain(Receiver).unwrap();
                assert_eq!(held.get().unwrap(), Value::Undefined);
                host.cancel.store(true, Relaxed);
                let publication = held.persist();
                host.cancel.store(false, Relaxed);
                assert!(matches!(publication, Err(Fault::Cancelled)));
                Ok(Some(HostResult::Error(ErrorKind::Type)))
            }
            STOP_PROMISE => {
                let pending = call.pending_promise().await.unwrap();
                host.cancel.store(true, Relaxed);
                let publication = pending.persist();
                host.cancel.store(false, Relaxed);
                assert!(matches!(publication, Err(Fault::Cancelled)));
                Ok(Some(HostResult::Error(ErrorKind::Type)))
            }
            CALLBACK if host.reply_with_promise.load(Relaxed) => {
                assert!(call.pending_promise().await.is_err());
                Ok(None)
            }
            CALLBACK | REPLACEMENT => {
                use jillclimb_extension::{HostArguments, HostResume, NativeResult};
                let call = call.native().unwrap();
                let result = match call.resumed() {
                    Some((saved, Ok(_))) => NativeResult::Return(saved.state),
                    Some((_, Err(reason))) => NativeResult::Throw(reason),
                    None => {
                        let Value::Object(callee) = call.receiver() else {
                            panic!("missing guest callback")
                        };
                        NativeResult::Call {
                            callee,
                            receiver: Value::Undefined,
                            new_target: None,
                            args: HostArguments::None,
                            resume: HostResume {
                                step: 1,
                                state: call.arguments()[0],
                            },
                        }
                    }
                };
                Ok(Some(call.finish(result)))
            }
            CANCEL_WRITE | CANCEL_MIRROR => {
                let mut call = call;
                host.cancel_on_lend.store(true, Relaxed);
                if id.index() == CANCEL_WRITE {
                    if let Ok(Some(bytes)) = call.prepare_write(0) {
                        bytes.into_mut().fill(42);
                    }
                } else if let Ok(mirror) = call.mirror(0, None, 1) {
                    mirror.write(&[42]).unwrap();
                }
                Ok(Some(call.return_receiver()))
            }
            TRANSIENT_MIRROR | TRANSIENT_BOUND_MIRROR => {
                let mut call = call;
                host.cancel_on_lend.store(true, Relaxed);
                let result = if id.index() == TRANSIENT_BOUND_MIRROR {
                    call.bound_mirror(0, false, 1).map(drop)
                } else {
                    call.mirror(0, None, 1).map(drop)
                };
                assert!(matches!(result, Err(Fault::Cancelled)));
                assert!(host.cancel.swap(false, Relaxed));
                Ok(Some(call.return_receiver()))
            }
            READ_MIRROR | WRITE_MIRROR => {
                let mut call = call;
                let len = call.bytes(0).unwrap().unwrap().len();
                let reopen = call.arguments()[1] == Value::Boolean(true);
                let cancel = call.arguments()[2] == Value::Boolean(true);
                let short = call.arguments()[3] == Value::Boolean(true);
                let size = if short { 0 } else { len };
                let previous = reopen.then(|| {
                    call.mirror(0, None, len)
                        .unwrap()
                        .write(&[31][..len])
                        .unwrap()
                });
                let mirror = call.mirror(0, previous, len).unwrap();
                let mut target = [71];
                host.cancel.store(cancel, Relaxed);
                let result = if id.index() == READ_MIRROR {
                    mirror.read(&mut target[..size])
                } else {
                    mirror.write(&[97][..size])
                };
                host.cancel.store(false, Relaxed);
                if cancel {
                    assert!(matches!(result, Err(Fault::Cancelled)));
                } else if short {
                    assert!(matches!(result, Err(Fault::Capacity)));
                    // Refusal leaves the original authority intact.
                    call.mirror(0, previous, len).unwrap();
                } else {
                    let key = result.unwrap();
                    if let Some(previous) = previous {
                        assert!(key == previous);
                    }
                }
                if id.index() == READ_MIRROR && !cancel && size != 0 {
                    assert_eq!(target, [if reopen { 31 } else { 0 }]);
                } else {
                    assert_eq!(target, [71]);
                }
                Ok(Some(call.return_receiver()))
            }
            KEEP_REFUSE | KEEP_PENDING | KEEP_CANCEL => {
                let mut call = call;
                let key = call.persist(Receiver).unwrap();
                let actual = call.resolve(key).unwrap();
                match (actual, call.receiver()) {
                    (Value::Number(a), Value::Number(b)) => assert_eq!(a.to_bits(), b.to_bits()),
                    (a, b) => assert_eq!(a, b),
                }
                match id.index() {
                    KEEP_REFUSE => Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err()),
                    KEEP_CANCEL => {
                        host.cancel.store(true, Relaxed);
                        Ok(Some(call.return_receiver()))
                    }
                    _ => pending().await,
                }
            }
            RETURN_ROOT => {
                let result = call.return_root(*host.bound.get().unwrap()).unwrap();
                std::future::poll_fn(|_| {
                    if host.park.load(Relaxed) {
                        Poll::Pending
                    } else {
                        Poll::Ready(())
                    }
                })
                .await;
                Ok(Some(result))
            }
            WRITE_BUFFER => {
                let mut call = call;
                call.prepare_write(0).unwrap().unwrap().into_mut().fill(42);
                Ok(Some(call.return_receiver()))
            }
            _ => Ok(None),
        }
    }
}

#[derive(Default)]
struct Stream(VecDeque<Atom>);

impl Writer for Stream {
    type Error = Infallible;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Stream {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        Ok(self.0.pop_front())
    }
}

fn stores<'a>(
    integers: &'a mut BigInts<Services>,
    buffers: &'a mut Buffers<Services>,
    collections: &'a mut Collections<Services>,
) -> HostStores<'a, Services> {
    HostStores {
        integers,
        buffers,
        collections,
        epoch: jillclimb_extension::Epoch::issue().unwrap(),
        roots: None,
    }
}

/// Read-only inspection spends fuel on the original budget. Looking up
/// an absent property cannot allocate or replenish the allowance.
#[test]
fn inspection_quota() {
    let host = Services::default();
    let mut reference = Budget::new(&Policy::permissive());
    let heap = ready(initialize(&host, reference.host_setup().budget())).unwrap();
    let integers = BigInts::new();
    let read = |budget: &mut Budget, heap: &Heap<Services>| {
        inspect_ordinary(
            &host,
            budget,
            heap,
            &integers,
            heap.intrinsic(Intrinsic::Global).unwrap(),
            &b"absent".map(u16::from),
            jillclimb_extension::Epoch::issue().unwrap(),
        )
    };
    assert_eq!(
        read(&mut reference, &heap).unwrap().unwrap().value(),
        OwnValue::Absent
    );
    let used = reference.used(Resource::Fuel);
    let memory = reference.used(Resource::MemoryBytes);
    assert!(used > 0);
    for limit in [0, used - 1, used] {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(limit));
        policy.set(Resource::MemoryBytes, Limit::Finite(memory));
        let mut budget = Budget::new(&policy);
        assert!(matches!(read(&mut budget, &heap), Err(Fault::InvalidState)));
        let heap = ready(initialize(&host, budget.host_setup().budget())).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        if limit == used {
            assert_eq!(
                read(&mut budget, &heap).unwrap().unwrap().value(),
                OwnValue::Absent
            );
        }
        assert!(matches!(
            read(&mut budget, &heap),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        assert!(matches!(
            budget.check(&host),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
    }
}

/// An equal property slot in a second heap must not acquire that heap's issuer.
#[test]
fn inspection_keeps_the_original_issuer() {
    let host = Services::default();
    let integers = BigInts::new();
    let create = |name: &str| {
        let mut payer = Budget::new(&Policy::permissive());
        let mut heap = ready(initialize(&host, &mut payer)).unwrap();
        let id = ready(install(
            &host,
            &mut payer,
            &mut heap,
            None,
            name,
            Binding(HostBinding::Object),
        ))
        .unwrap();
        (payer, heap, id)
    };
    let (mut payer, heap, public) = create("public");
    let (mut other, foreign, secret) = create("secret");
    assert_eq!(public, secret);
    let read = |budget: &mut Budget, heap: &Heap<Services>, key: &[u16]| {
        inspect_ordinary(
            &host,
            budget,
            heap,
            &integers,
            heap.intrinsic(Intrinsic::Global).unwrap(),
            key,
            jillclimb_extension::Epoch::issue().unwrap(),
        )
    };
    let key = b"public".map(u16::from);
    let fuel = other.used(Resource::Fuel);
    assert!(matches!(
        read(&mut other, &heap, &key),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), fuel);
    let OwnValue::Data(a) = read(&mut payer, &heap, &key).unwrap().unwrap().value() else {
        panic!("missing public object")
    };
    let OwnValue::Data(b) = read(&mut other, &foreign, &b"secret".map(u16::from))
        .unwrap()
        .unwrap()
        .value()
    else {
        panic!("missing private object")
    };
    assert_eq!(a.raw(), b.raw());
    assert_ne!(a, b);
}

/// Installation creates fresh properties atomically. Only host function
/// objects can acquire a service, and revocation affects all aliases.
#[test]
fn installation_and_binding() {
    const SERVICE: ExtensionId = ExtensionId::new(1);
    const GRANT: HostBinding = HostBinding::Function {
        arity: 2,
        service: SERVICE,
    };
    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let namespace = ready(install(
        &host,
        &mut budget,
        &mut heap,
        None,
        "services",
        Binding(HostBinding::Object),
    ))
    .unwrap();
    let global = ready(install(
        &host,
        &mut budget,
        &mut heap,
        Some(namespace),
        "global",
        Binding(HostBinding::Global),
    ))
    .unwrap();
    assert_eq!(global, heap.intrinsic(Intrinsic::Global).unwrap());
    let service = SERVICE;
    let f = GRANT;
    // Spare capacity cannot grant authority to an unrelated meter.
    let (slots, units) = RealmSetup::new(None, &[("foreign", GRANT)])
        .capacity(&host, &mut budget)
        .unwrap();
    ready(heap.reserve(&host, &mut budget, slots, units)).unwrap();
    let before = heap.slot_count().unwrap();
    let mut stranger = Budget::new(&Policy::permissive());
    assert!(matches!(
        ready(install(
            &host,
            &mut stranger,
            &mut heap,
            None,
            "foreign",
            Binding(f)
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.create_host_function(&host, &mut stranger, HostCallable::Function, service),
        Err(Fault::InvalidState)
    ));
    assert_eq!(stranger.used(Resource::Fuel), 0);
    assert_eq!(heap.slot_count().unwrap(), before);
    let id = ready(install(
        &host,
        &mut budget,
        &mut heap,
        Some(namespace),
        "call",
        Binding(f),
    ))
    .unwrap();
    assert!(matches!(
        ready(install(
            &host,
            &mut budget,
            &mut heap,
            Some(namespace),
            "call",
            Binding(HostBinding::Global),
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        bind(&host, &mut budget, &mut heap, global, Some(service)),
        Err(Fault::InvalidState)
    ));
    for (object, key, writable, expected) in [
        (namespace, "call", true, Value::Object(id)),
        (id, "length", false, Value::Number(2.0)),
        (
            id,
            "name",
            false,
            Value::String(
                heap.find(&host, &mut budget, &[99, 97, 108, 108])
                    .unwrap()
                    .unwrap(),
            ),
        ),
    ] {
        let key: Vec<_> = key.encode_utf16().collect();
        let key = heap.find(&host, &mut budget, &key).unwrap().unwrap();
        let d = heap
            .own(&host, &mut budget, object, PropertyKey::String(key))
            .unwrap()
            .unwrap();
        assert!(d.configurable && !d.enumerable);
        assert!(matches!(d.kind,Kind::Data{value, writable:w} if value==expected && w==writable));
    }
    assert!(heap.kind(id).unwrap().is_callable());
    assert_eq!(
        heap.kind(id).unwrap(),
        ObjectKind::host_function(HostCallable::Function)
    );
    assert_eq!(heap.service(id).unwrap(), Some(service));
    for next in [None, Some(ExtensionId::new(2))] {
        bind(&host, &mut budget, &mut heap, id, next).unwrap();
        assert_eq!(heap.service(id).unwrap(), next);
    }
    assert_eq!(host.calls.load(Relaxed), 0);
}

fn install_service(
    host: &Services,
    budget: &mut Budget,
    heap: &mut Heap<Services>,
    index: u32,
) -> ObjectId {
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(index),
    };
    ready(install(
        host,
        budget,
        heap,
        None,
        "service",
        Binding(binding),
    ))
    .unwrap()
}

/// Unlocking without delivering a clone must not leave a phantom reference.
#[test]
fn interrupted_root_clone() {
    use jillclimb_host_roots::Retain;

    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let held = roots.own(&mut budget, Value::Null).unwrap();
    let id = held.key();
    FAIL_UNLOCK.set(true);
    let clone = std::panic::AssertUnwindSafe(|| held.try_clone());
    let panic = std::panic::catch_unwind(clone).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));
    assert_eq!(held.get().unwrap(), Value::Null);
    drop(held);
    assert!(matches!(roots.resolve(id), Err(Fault::InvalidState)));
}

/// An interrupted claim returns its transfer so the same key works once.
#[test]
fn interrupted_root_claim() {
    use jillclimb_host_roots::Retain;

    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let value = Value::Object(ObjectId::new(0));
    let held = roots.own(&mut budget, value).unwrap();
    // Reversing four rows on unwind moves the first claim into spare capacity.
    let _second = roots.own(&mut budget, Value::Null).unwrap();
    let _third = roots.own(&mut budget, Value::Undefined).unwrap();
    let id = jillclimb_host_roots::persist(held).unwrap();
    FAIL_UNLOCK.set(true);
    let claim = std::panic::AssertUnwindSafe(|| roots.claim_object(id));
    let panic = std::panic::catch_unwind(claim).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));
    assert_eq!(roots.claim(id).unwrap().get().unwrap(), value);
    assert!(matches!(roots.resolve(id), Err(Fault::InvalidState)));
}

/// After conversion, unwinding on unlock must not consume a peer's reference.
#[test]
fn interrupted_root_transfer() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let held = roots.own(&mut budget, Value::Null).unwrap();
    let peer = held.try_clone().unwrap();
    FAIL_UNLOCK.set(true);
    let transfer = std::panic::AssertUnwindSafe(|| jillclimb_host_roots::persist(peer));
    let panic = std::panic::catch_unwind(transfer).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));
    drop(roots.claim(held.key()).unwrap());
    assert_eq!(held.get().unwrap(), Value::Null);
}

/// A callback cannot retrieve the new input key if the host unlocks and
/// unwinds. Its earlier transfers and owned peers must all remain valid.
#[test]
fn interrupted_input_delivery() {
    use jillclimb_host_roots::{Publication, Retain, persist};

    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let held = roots.own(&mut budget, Value::Null).unwrap();
    let old = persist(held.try_clone().unwrap()).unwrap();
    let peer = held.try_clone().unwrap();
    FAIL_UNLOCK.set(true);
    let transfer =
        std::panic::AssertUnwindSafe(|| Publication::new(&host, &mut budget).input(peer));
    let panic = std::panic::catch_unwind(transfer).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));
    roots.release(old).unwrap();
    assert!(matches!(roots.claim(old), Err(Fault::InvalidState)));
    let retry = Publication::new(&host, &mut budget).input(held).unwrap();
    assert_eq!(roots.claim(retry).unwrap().get().unwrap(), Value::Null);
    assert!(matches!(roots.resolve(retry), Err(Fault::InvalidState)));
}

/// Pending promises do not expose callback keys before the host lock returns.
/// Roll back precisely the undelivered pair, including on reordered storage.
#[test]
fn interrupted_callback_delivery() {
    use jillclimb_host_roots::{Publication, Retain, persist};

    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let first = roots
        .own(&mut budget, Value::Object(ObjectId::new(0)))
        .unwrap();
    let second = roots
        .own(&mut budget, Value::Object(ObjectId::new(1)))
        .unwrap();
    let _spare = roots.own(&mut budget, Value::Null).unwrap();
    let old = persist(first.try_clone().unwrap()).unwrap();
    let left = first.try_clone().unwrap();
    let right = second.try_clone().unwrap();
    std::thread::scope(|peers| {
        peers.spawn(|| {
            PAIR_UNLOCK.wait();
            // The host has released the lock. A key holder must not take
            // and republish the transfer before its delivery completes.
            let claim = roots.claim(old);
            let release = roots.release(old);
            PAIR_UNLOCK.wait();
            assert!(matches!(claim, Err(Fault::InvalidState)));
            assert!(matches!(release, Err(Fault::InvalidState)));
        });
        PAUSE_UNLOCK.set(true);
        FAIL_UNLOCK.set(true);
        let transfer =
            std::panic::AssertUnwindSafe(|| Publication::new(&host, &mut budget).pair(left, right));
        let panic = std::panic::catch_unwind(transfer).unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));
    });
    drop(roots.claim(old).unwrap());
    assert!(matches!(roots.claim(first.key()), Err(Fault::InvalidState)));
    assert!(matches!(
        roots.claim(second.key()),
        Err(Fault::InvalidState)
    ));
    // A peer uses the same budget and even the same number. Neither
    // claim may be published by a partially authenticated pair.
    let peer = Roots::new(&host, &mut budget);
    let foreign = peer.own(&mut budget, Value::Null).unwrap();
    assert_eq!(foreign.key().id(), first.key().id());
    assert!(matches!(
        Publication::new(&host, &mut budget)
            .pair(second.try_clone().unwrap(), foreign.try_clone().unwrap()),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        roots.claim(second.key()),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        peer.claim(foreign.key()),
        Err(Fault::InvalidState)
    ));
    assert_eq!(foreign.get().unwrap(), Value::Null);
    let (left, right) = Publication::new(&host, &mut budget)
        .pair(first, second)
        .unwrap();
    drop(roots.claim(left).unwrap());
    drop(roots.claim(right).unwrap());
}

/// A reservation whose key was never delivered must not consume a service grant.
#[test]
fn interrupted_service_can_retry() {
    use jillclimb_host_roots::service;

    const VERSION: u32 = 1;
    let host = Services::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let roots = Roots::new(&host, &mut budget);
    let callee = ObjectId::new(1);
    let held = roots.own(&mut budget, Value::Object(callee)).unwrap();
    let peer = held.try_clone().unwrap();
    FAIL_UNLOCK.set(true);
    let pin = std::panic::AssertUnwindSafe(|| service(peer, callee).map(|root| root.key().id()));
    let panic = std::panic::catch_unwind(pin).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));
    assert_eq!(held.get().unwrap(), Value::Object(callee));
    let id = service(held, callee).unwrap().key().id();

    // Reversing four rows on unwind moves the first claim into spare capacity.
    let _second = roots.own(&mut budget, Value::Null).unwrap();
    let _third = roots.own(&mut budget, Value::Undefined).unwrap();
    // A restored service must return its one pending transfer on unwind.
    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
    roots.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut paid) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
    let restored = Roots::restore(&host, &mut input, &mut paid, |_| Ok(())).unwrap();
    input.reconcile(&paid).unwrap();
    input.finish().unwrap();
    // On interrupted delivery the claim returns to the checkpoint.
    FAIL_UNLOCK.set(true);
    let claim = std::panic::AssertUnwindSafe(|| restored.claim_restored_object(id));
    let panic = std::panic::catch_unwind(claim).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));

    FAIL_UNLOCK.set(true);
    let restore = std::panic::AssertUnwindSafe(|| {
        restored
            .restored_service(id, callee)
            .map(|root| root.commit().key().id())
    });
    let panic = std::panic::catch_unwind(restore).unwrap_err();
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"after unlock"));
    assert_eq!(restored.pending_service(id).unwrap(), callee);
    // Peer refusal can leave just the grant's row available for rollback.
    let pending = restored.restored_service(id, callee).unwrap();
    FIRST_ROOT_ONLY.set(true);
    drop(pending);
    assert!(matches!(restored.pending_service(id), Err(Fault::Capacity)));
    FIRST_ROOT_ONLY.set(false);
    assert_eq!(restored.pending_service(id).unwrap(), callee);
    let grant = restored.restored_service(id, callee).unwrap().commit();
    assert_eq!(restored.local_id(grant.key()), Some(id));
    assert!(matches!(
        restored.claim_restored(id),
        Err(Fault::InvalidState)
    ));
}

/// A callback cannot retain the callee in another account's root table.
#[test]
fn foreign_service_roots_are_refused_before_dispatch() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let callee = install_service(&host, &mut budget, &mut heap, KEEP_REFUSE);
    let mut other = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut other);
    let before = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    let reply = ready(invoke(
        &host,
        &mut budget,
        &mut heap,
        HostStores {
            roots: Some(&roots),
            ..stores(
                &mut BigInts::new(),
                &mut Buffers::new(),
                &mut Collections::<Services>::new(),
            )
        },
        Target::Start(callee),
        HostFrame {
            receiver: Value::Object(callee),
            args: ArgumentSlots::borrow(&[]).unwrap(),
            new_target: None,
        },
    ));
    assert!(roots.is_empty());
    assert!(matches!(reply, Err(Fault::InvalidState)));
    assert_eq!(host.calls.load(Relaxed), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), before);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(other.used(Resource::MemoryBytes), 0);
}

/// A persisted root occupies storage even if the callback never returns a reply.
#[test]
fn interrupted_root_charge() {
    interrupted_root(None);
}

/// Refused, pending and cancelled transfers retain the supplied NaN bits.
#[test]
fn number_root_interruption() {
    interrupted_root(Some(f64::NAN.to_bits() | 3));
}

fn interrupted_root(bits: Option<u64>) {
    for index in [KEEP_REFUSE, KEEP_PENDING, KEEP_CANCEL] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        let callee = install_service(&host, &mut budget, &mut heap, index);
        let roots = Roots::new(&host, &mut budget);
        let mut buffers = Buffers::new();
        let mut integers = BigInts::new();
        let mut collections = Collections::<Services>::new();
        let _prior = bits.map(|_| roots.own(&mut budget, Value::Number(f64::NAN)).unwrap());
        let receiver = bits.map_or(Value::Object(callee), |n| Value::Number(f64::from_bits(n)));
        let before = budget.used(Resource::MemoryBytes);
        // Refusal and abandonment permit retry. Reusing the same root
        // must not pay for its row twice.
        for _ in 0..2 {
            {
                let call = HostFrame {
                    receiver,
                    args: ArgumentSlots::borrow(&[]).unwrap(),
                    new_target: None,
                };
                let invoke = pin!(invoke(
                    &host,
                    &mut budget,
                    &mut heap,
                    HostStores {
                        roots: Some(&roots),
                        ..stores(&mut integers, &mut buffers, &mut collections)
                    },
                    Target::Start(callee),
                    call,
                ));
                let result = invoke.poll(&mut Context::from_waker(Waker::noop()));
                match index {
                    KEEP_REFUSE => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
                    KEEP_CANCEL => assert!(matches!(result, Poll::Ready(Err(Fault::Cancelled)))),
                    _ => assert!(result.is_pending()),
                }
            }
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                before + size_of::<RootSlot>()
            );
            if index == KEEP_CANCEL {
                break;
            }
            budget.status::<Infallible>().unwrap();
        }
    }
}

/// Rebinding changes the next call, but it cannot disclose a suspended
/// service's private state. Reinstalling that service permits a retry.
#[test]
fn suspended_service() {
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let mut collections = Collections::<Services>::new();
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let callee = install_service(&host, &mut budget, &mut heap, CALLBACK);
    let callback = heap.intrinsic(Intrinsic::Object).unwrap();
    let state = Value::Number(42.0);
    let values = [state];
    let call = HostFrame {
        receiver: Value::Object(callback),
        new_target: None,
        args: ArgumentSlots::borrow(&values).unwrap(),
    };
    let mut dispatch =
        |heap: &mut Heap<Services>, budget: &mut Budget, target, call: HostFrame<'_>| {
            ready(invoke(
                &host,
                budget,
                heap,
                stores(&mut integers, &mut buffers, &mut collections),
                target,
                call,
            ))
            .map(jillclimb_extension::Response::into_completion)
        };
    let Completion::Call { resume, .. } =
        dispatch(&mut heap, &mut budget, Target::Start(callee), call).unwrap()
    else {
        panic!("missing guest callback");
    };
    for grant in [Some(ExtensionId::new(REPLACEMENT)), None] {
        bind(&host, &mut budget, &mut heap, callee, grant).unwrap();
        let spent = budget.used(Resource::Fuel);
        let result = dispatch(
            &mut heap,
            &mut budget,
            Target::Resume(resume, Ok(Value::Null)),
            call,
        );
        assert_eq!(host.calls.load(Relaxed), 1, "{result:?}");
        assert!(matches!(
            result,
            Err(Fault::MissingCapability(Capability::Extension))
        ));
        assert_eq!(budget.used(Resource::Fuel), spent);
    }

    // Matching IDs in a peer and a changed argument window on the issuing
    // heap cannot acknowledge even an exceptional guest completion.
    bind(
        &host,
        &mut budget,
        &mut heap,
        callee,
        Some(ExtensionId::new(CALLBACK)),
    )
    .unwrap();
    let mut peer = ready(initialize(&host, &mut budget)).unwrap();
    assert_eq!(
        install_service(&host, &mut budget, &mut peer, CALLBACK),
        callee
    );
    let spent = budget.used(Resource::Fuel);
    let result = dispatch(
        &mut peer,
        &mut budget,
        Target::Resume(resume, Err(Value::Null)),
        call,
    );
    assert!(matches!(result, Err(Fault::InvalidState)));
    for changed in [
        // A different frame of equal arity must not replace the suspended inputs.
        HostFrame {
            args: ArgumentSlots::borrow(&[Value::Number(96.0)]).unwrap(),
            ..call
        },
        HostFrame {
            args: ArgumentSlots::borrow(&[]).unwrap(),
            ..call
        },
        HostFrame {
            receiver: Value::Null,
            ..call
        },
        HostFrame {
            new_target: Some(callback),
            ..call
        },
    ] {
        let result = dispatch(
            &mut heap,
            &mut budget,
            Target::Resume(resume, Err(Value::Null)),
            changed,
        );
        assert!(matches!(result, Err(Fault::InvalidState)));
    }
    assert_eq!(budget.used(Resource::Fuel), spent);
    assert_eq!(host.calls.load(Relaxed), 1);
    let result = dispatch(
        &mut heap,
        &mut budget,
        Target::Resume(resume, Ok(Value::Null)),
        call,
    )
    .unwrap();
    assert!(matches!(result, Completion::Return(value) if value == state));
    assert_eq!(host.calls.load(Relaxed), 2);
}

/// Releasing the last reference while a reply is pending invalidates it.
/// Cancellation on the final lookup must still latch, even for a stale key.
#[test]
fn revalidate_returned_root() {
    for (release, stop) in [(false, false), (true, false), (false, true), (true, true)] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        let callee = install_service(&host, &mut budget, &mut heap, RETURN_ROOT);
        let roots = Roots::new(&host, &mut budget);
        let held = roots.own(&mut budget, Value::Boolean(true)).unwrap();
        host.bound.set(held.key()).unwrap();
        let mut integers = BigInts::new();
        let mut buffers = Buffers::new();
        let mut collections = Collections::<Services>::new();
        host.park.store(true, Relaxed);
        let result = {
            let mut request = pin!(invoke(
                &host,
                &mut budget,
                &mut heap,
                HostStores {
                    roots: Some(&roots),
                    ..stores(&mut integers, &mut buffers, &mut collections)
                },
                Target::Start(callee),
                HostFrame {
                    receiver: Value::Undefined,
                    new_target: None,
                    args: ArgumentSlots::borrow(&[]).unwrap(),
                },
            ));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(request.as_mut().poll(&mut cx).is_pending());
            assert_eq!(host.calls.load(Relaxed), 1);
            if release {
                drop(held);
            }
            if stop {
                CANCEL_UNLOCK.set(Some(Arc::clone(&host.cancel)));
            }
            host.park.store(false, Relaxed);
            ready(request)
        };
        if stop {
            assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
            host.cancel.store(false, Relaxed);
            assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        } else if release {
            assert!(matches!(result, Err(Fault::InvalidState)));
        } else {
            assert!(matches!(
                result.unwrap().into_completion(),
                Completion::Return(Value::Boolean(true))
            ));
        }
    }
}

/// Only valid guest values can return or throw. The host can refuse a
/// missing operand before producing a reply.
#[test]
fn explicit_completions() {
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let mut collections = Collections::<Services>::new();
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    ready(heap.reserve(&host, &mut budget, 1, 2)).unwrap();
    let text = Value::String(heap.intern(&host, &mut budget, &[0xd800, 42]).unwrap());
    let id = heap.intrinsic(Intrinsic::Global).unwrap();
    let values = [text];
    let call = HostFrame {
        receiver: Value::Object(id),
        args: ArgumentSlots::borrow(&values).unwrap(),
        new_target: None,
    };
    // A real object without a host-function slot cannot invoke a service.
    assert!(matches!(
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(id),
            call
        )),
        Err(Fault::InvalidState)
    ));
    let callee = install_service(&host, &mut budget, &mut heap, 1);
    let construct = HostFrame {
        new_target: Some(id),
        ..call
    };
    assert!(matches!(
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
            construct
        ))
        .unwrap()
        .into_completion(),
        Completion::Error(ErrorKind::Type)
    ));
    // A copied kind can neither transfer a grant nor undo revocation.
    let record = heap.kind(callee).unwrap();
    ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let copy = heap
        .create_object(&host, &mut budget, record, None)
        .unwrap();
    assert_eq!(heap.service(copy).unwrap(), None);
    bind(&host, &mut budget, &mut heap, callee, None).unwrap();
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, callee, record),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
            call
        )),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(host.calls.load(Relaxed), 0);
    let mut method = |i| {
        bind(
            &host,
            &mut budget,
            &mut heap,
            callee,
            Some(ExtensionId::new(i)),
        )
        .unwrap();
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
            call,
        ))
    };
    assert!(matches!(
        method(0),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert!(matches!(
        method(1).unwrap().into_completion(),
        Completion::Return(value) if value == text
    ));
    assert!(matches!(
        method(2).unwrap().into_completion(),
        Completion::Throw(Value::Object(value)) if value == id
    ));
    for i in [3, 4] {
        assert!(matches!(
            method(i),
            Err(Fault::MissingCapability(Capability::Extension))
        ));
    }
    // Selecting an intrinsic cannot execute guest code if the ordinary
    // binding ultimately refuses the request.
    assert!(matches!(
        method(REFUSE_BUILTIN).unwrap().into_completion(),
        Completion::Error(ErrorKind::Type)
    ));
    assert!(matches!(method(5), Err(Fault::Host(_))));
    assert_eq!(host.calls.load(Relaxed), 7);
}

/// Cancellation stops a pending extension call under both policies.
#[test]
fn suspended_call() {
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let mut collections = Collections::<Services>::new();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        let call = HostFrame {
            receiver: Value::Undefined,
            args: ArgumentSlots::borrow(&[]).unwrap(),
            new_target: None,
        };
        let callee = install_service(&host, &mut budget, &mut heap, 6);
        {
            let mut cx = Context::from_waker(Waker::noop());
            let mut future = pin!(invoke(
                &host,
                &mut budget,
                &mut heap,
                stores(&mut integers, &mut buffers, &mut collections),
                Target::Start(callee),
                call
            ));
            assert!(future.as_mut().poll(&mut cx).is_pending());
            host.cancel.store(true, Relaxed);
            assert!(matches!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        assert_eq!(host.calls.load(Relaxed), 1);
    }
}

/// Invalid arguments and receivers cannot reach a host callback.
#[test]
fn validate_before_effects() {
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let mut collections = Collections::<Services>::new();
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let callee = install_service(&host, &mut budget, &mut heap, 2);
    let invalid = Value::Object(ObjectId::new(u32::MAX));
    let missing = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    for (receiver, arg) in [
        (Value::Null, invalid),
        (invalid, Value::Null),
        (Value::Null, missing),
        (missing, Value::Null),
    ] {
        let values = [arg];
        let call = HostFrame {
            receiver,
            args: ArgumentSlots::borrow(&values).unwrap(),
            new_target: None,
        };
        let error = ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(callee),
            call,
        ))
        .unwrap_err();
        assert!(matches!(error, Fault::InvalidState));
    }
    assert_eq!(host.calls.load(Relaxed), 0);
}

/// A snapshot preserves aliases but contains no service selector.
/// Each restored identity needs an explicit grant from the new host.
#[test]
fn snapshot_omits_authority() {
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let mut collections = Collections::<Services>::new();
    let old = Services::default();
    let limits = Policy::default();
    let mut budget = Budget::new(&limits);
    let mut heap = ready(initialize(&old, &mut budget)).unwrap();
    let service = ExtensionId::new(0xf751_9ea3);
    let binding = HostBinding::Function { arity: 1, service };
    let id = ready(install(
        &old,
        &mut budget,
        &mut heap,
        None,
        "notify",
        Binding(binding),
    ))
    .unwrap();
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    ready(heap.reserve(&old, &mut budget, 2, 5)).unwrap();
    let key = heap.intern_str(&old, &mut budget, "alias").unwrap();
    let alias = PropertyKey::String(key);
    assert!(
        heap.define(
            &old,
            &mut budget,
            global,
            alias,
            Descriptor::data(Value::Object(id)).into()
        )
        .unwrap()
    );
    let capture = |heap: &Heap<Services>, budget: &Budget| {
        let mut stream = Stream::default();
        let mut out = Encoder::realm(&old, &mut stream, budget, 0).unwrap();
        heap.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        (stream, checkpoint)
    };
    let (mut data, checkpoint) = capture(&heap, &budget);
    assert!(!data.0.contains(&Atom::U32(service.index())));
    bind(&old, &mut budget, &mut heap, id, None).unwrap();
    let (revoked, _) = capture(&heap, &budget);
    assert_eq!(data.0, revoked.0);

    let host = Services::default();
    let (mut input, mut resumed) = Decoder::realm(&host, &mut data, &checkpoint, &limits).unwrap();
    let mut restored = ready(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    let Kind::Data {
        value: Value::Object(saved),
        ..
    } = restored
        .own(&host, &mut resumed, global, alias)
        .unwrap()
        .unwrap()
        .kind
    else {
        panic!("lost alias")
    };
    assert_eq!(saved, id);
    let call = HostFrame {
        receiver: Value::Null,
        new_target: None,
        args: ArgumentSlots::borrow(&[]).unwrap(),
    };
    let Some(HostCallable::Function) = restored.kind(saved).unwrap().host_brand() else {
        panic!("lost function")
    };
    assert_eq!(restored.service(saved).unwrap(), None);
    assert!(matches!(
        ready(invoke(
            &host,
            &mut resumed,
            &mut restored,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(saved),
            call
        )),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(host.calls.load(Relaxed), 0);
    bind(
        &host,
        &mut resumed,
        &mut restored,
        id,
        Some(ExtensionId::new(2)),
    )
    .unwrap();
    let Some(HostCallable::Function) = restored.kind(saved).unwrap().host_brand() else {
        panic!("lost alias")
    };
    assert_eq!(restored.service(saved).unwrap(), Some(ExtensionId::new(2)));
    assert!(matches!(
        ready(invoke(
            &host,
            &mut resumed,
            &mut restored,
            stores(&mut integers, &mut buffers, &mut collections),
            Target::Start(saved),
            call
        ))
        .unwrap()
        .into_completion(),
        Completion::Throw(Value::Null)
    ));
    assert_eq!(host.calls.load(Relaxed), 1);
    assert_eq!(old.calls.load(Relaxed), 0);
}

fn install_child(
    host: &Services,
    budget: &mut Budget,
    heap: &mut Heap<Services>,
    setup: &RealmSetup,
) -> Result<ObjectId, Fault<TryReserveError>> {
    let previous = heap.realm();
    let (slots, units) = additional_capacity().unwrap();
    let (extra_slots, extra_units) = setup.capacity(host, budget)?;
    ready(heap.reserve(host, budget, slots + extra_slots, units + extra_units))?;
    let batch = populate(host, budget, heap.batch(), NonZeroU32::MIN)?;
    let (mut batch, result) = setup.install(host, budget, batch)?;
    batch.enter_realm(previous)?;
    budget.check(host)?;
    batch.commit();
    Ok(result)
}

fn grant(
    host: &Services,
    budget: &mut Budget,
    heap: &Heap<Services>,
    target: ObjectId,
    name: &str,
) -> ObjectId {
    let units: Vec<_> = name.encode_utf16().collect();
    let Some(Descriptor {
        enumerable: false,
        configurable: true,
        kind:
            Kind::Data {
                writable: true,
                value: Value::Object(value),
            },
    }) = heap.own_units(host, budget, target, &units).unwrap()
    else {
        panic!("missing binding {name}");
    };
    value
}

/// Child methods and aliases use the new realm's intrinsics. The
/// parent's grants remain absent and child grants can be revoked by ID.
#[test]
fn explicit_child_bindings() {
    const SERVICE: ExtensionId = ExtensionId::new(1);
    const BINDINGS: &[(&str, HostBinding)] = &[
        ("here", HostBinding::Global),
        (
            "send",
            HostBinding::Function {
                arity: 1,
                service: SERVICE,
            },
        ),
        (
            "keyed",
            HostBinding::KeyedFunction {
                service: SERVICE,
                arity: 0,
                key: jillclimb_extension::HostFunctionKey(1),
            },
        ),
        ("legacy", HostBinding::HtmlDda { service: SERVICE }),
        ("\u{1f310}", HostBinding::Object),
        ("source", HostBinding::AbstractModuleSource),
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        for group in [Some("tools"), None] {
            let host = Services::default();
            let mut budget = Budget::new(&policy);
            let mut heap = ready(initialize(&host, &mut budget)).unwrap();
            let parent = heap.realm();
            let global = heap.intrinsic(Intrinsic::Global).unwrap();
            let source = heap.intrinsic(Intrinsic::AbstractModuleSource).unwrap();
            ready(install(
                &host,
                &mut budget,
                &mut heap,
                None,
                "only",
                Binding(BINDINGS[1].1),
            ))
            .unwrap();
            let setup = RealmSetup::new(group, BINDINGS);
            let target = install_child(&host, &mut budget, &mut heap, &setup).unwrap();
            let child = heap.realm_of(target).unwrap();
            assert_ne!(child, parent);
            assert_eq!(heap.realm(), parent);
            assert!(matches!(
                ready(install(
                    &host,
                    &mut budget,
                    &mut heap,
                    Some(target),
                    "denied",
                    Binding(HostBinding::Object),
                )),
                Err(Fault::InvalidState)
            ));
            heap.enter_realm(child).unwrap();
            let child_global = heap.intrinsic(Intrinsic::Global).unwrap();
            assert_ne!(child_global, global);
            if let Some(name) = group {
                assert_eq!(grant(&host, &mut budget, &heap, child_global, name), target);
            } else {
                assert_eq!(target, child_global);
            }
            assert!(
                heap.own_units(&host, &mut budget, child_global, &b"only".map(u16::from))
                    .unwrap()
                    .is_none()
            );
            for &(name, binding) in BINDINGS {
                let id = grant(&host, &mut budget, &heap, target, name);
                assert_eq!(heap.realm_of(id).unwrap(), child);
                let expected = match binding {
                    HostBinding::Function { service, .. } => {
                        assert_eq!(heap.service(id).unwrap(), Some(service));
                        ObjectKind::host_function(HostCallable::Function)
                    }
                    HostBinding::KeyedFunction { service, key, .. } => {
                        assert_eq!(heap.service(id).unwrap(), Some(service));
                        ObjectKind::host_function(HostCallable::Keyed(key))
                    }
                    HostBinding::HtmlDda { service } => {
                        assert_eq!(heap.service(id).unwrap(), Some(service));
                        ObjectKind::host_function(HostCallable::HtmlDda)
                    }
                    HostBinding::Object => ObjectKind::Ordinary,
                    HostBinding::Global => {
                        assert_eq!(id, child_global);
                        continue;
                    }
                    HostBinding::AbstractModuleSource => {
                        assert_ne!(id, source);
                        assert_eq!(id, heap.intrinsic(Intrinsic::AbstractModuleSource).unwrap());
                        continue;
                    }
                };
                let proto = if matches!(
                    binding,
                    HostBinding::Function { .. } | HostBinding::KeyedFunction { .. }
                ) {
                    Intrinsic::FunctionPrototype
                } else {
                    Intrinsic::ObjectPrototype
                };
                assert_eq!(heap.kind(id).unwrap(), expected);
                assert_eq!(
                    heap.prototype(id).unwrap(),
                    Some(heap.intrinsic(proto).unwrap())
                );
            }
            let callback = grant(&host, &mut budget, &heap, target, "send");
            heap.enter_realm(parent).unwrap();
            bind(&host, &mut budget, &mut heap, callback, None).unwrap();
            assert_eq!(heap.service(callback).unwrap(), None);
        }
    }
}

/// A failed grant drops the entire staged realm and resets the active
/// intrinsic table. A fresh attempt can reuse the reserved storage.
#[test]
fn child_binding_rollback() {
    // A later name collision must also revoke an earlier callable grant.
    const SERVICE: HostBinding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(2),
    };
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let parent = heap.realm();
    let before = heap.slot_count().unwrap();
    let duplicate = RealmSetup::new(
        Some("group"),
        &[("name", HostBinding::Global), ("name", HostBinding::Object)],
    );
    let reserved = RealmSetup::new(
        None,
        &[
            ("first", HostBinding::Object),
            ("Object", HostBinding::Global),
        ],
    );
    for setup in [
        duplicate,
        reserved,
        RealmSetup::new(None, &[("first", SERVICE), ("first", HostBinding::Object)]),
        RealmSetup::new(Some("group"), &[]).with_globals(&[("group", HostBinding::Object)]),
        RealmSetup::new(None, &[("key", HostBinding::Object)])
            .with_globals(&[("key", HostBinding::Global)]),
        RealmSetup::new(Some("group"), &[("child", HostBinding::Object)])
            .with_children(&[("child", &[])]),
        RealmSetup::new(None, &[]).with_children(&[("child", &[]), ("child", &[])]),
        RealmSetup::new(Some("group"), &[]).with_children(&[(
            "child",
            &[("key", HostBinding::Global), ("key", HostBinding::Object)],
        )]),
    ] {
        assert!(matches!(
            install_child(&host, &mut budget, &mut heap, &setup),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), before);
        assert_eq!(heap.realm(), parent);
    }
    let empty = RealmSetup::new(None, &[]);
    assert_eq!(empty.capacity(&host, &mut budget).unwrap(), (0, 0));
    let child = install_child(&host, &mut budget, &mut heap, &empty).unwrap();
    assert_ne!(heap.realm_of(child).unwrap(), parent);
    assert!(
        heap.own_units(&host, &mut budget, child, &b"first".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// Refusing an unreserved child must leave a collectible, restorable parent.
#[test]
fn snapshot_after_bootstrap_refusal() {
    let host = Services::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let parent = heap.realm();
    let slots = heap.slot_count().unwrap();
    let live = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        populate(&host, &mut budget, heap.batch(), NonZeroU32::MIN),
        Err(Fault::Capacity)
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), live);
    ready(heap.collect(&host, &mut budget)).unwrap();

    let mut stream = Stream::default();
    let mut out = Encoder::realm(&host, &mut stream, &budget, 0).unwrap();
    heap.write_snapshot(&mut out).unwrap();
    let saved = out.finish().unwrap();
    let (mut input, mut resumed) = Decoder::realm(&host, &mut stream, &saved, &policy).unwrap();
    let mut restored = ready(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.realm(), parent);
    assert_eq!(restored.slot_count().unwrap(), slots);
    let child = install_child(
        &host,
        &mut resumed,
        &mut restored,
        &RealmSetup::new(None, &[]),
    )
    .unwrap();
    assert_ne!(restored.realm_of(child).unwrap(), parent);
}

/// A native method's private map belongs to one heap, even when another
/// heap shares its payer and issued the same method and table indices.
#[test]
fn private_map_rejects_same_payer_substitution() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut integers = BigInts::new();
    let mut buffers = Buffers::new();
    let [(mut heap, mut tables, read), (mut peer, mut other, second)] =
        [Value::Null, Value::Boolean(true)].map(|receiver| {
            let mut heap = ready(initialize(&host, &mut budget)).unwrap();
            let mut tables = Collections::<Services>::new();
            let callee = install_service(&host, &mut budget, &mut heap, PRIVATE_MAP);
            let response = ready(invoke(
                &host,
                &mut budget,
                &mut heap,
                stores(&mut integers, &mut buffers, &mut tables),
                Target::Start(callee),
                HostFrame {
                    receiver,
                    args: ArgumentSlots::borrow(&[]).unwrap(),
                    new_target: None,
                },
            ))
            .unwrap();
            let Completion::Return(Value::Object(read)) = response.into_completion() else {
                panic!("missing private reader");
            };
            (heap, tables, read)
        });
    assert_eq!(read, second);
    let fuel = budget.used(Resource::Fuel);
    let live = budget.used(Resource::MemoryBytes);
    let call = HostFrame {
        receiver: Value::Undefined,
        args: ArgumentSlots::borrow(&[]).unwrap(),
        new_target: None,
    };
    let wrong = ready(invoke(
        &host,
        &mut budget,
        &mut heap,
        stores(&mut integers, &mut buffers, &mut other),
        Target::Start(read),
        call,
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(host.calls.load(Relaxed), 2);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), live);
    for (heap, bank, expected) in [
        (&mut heap, &mut tables, Value::Null),
        (&mut peer, &mut other, Value::Boolean(true)),
    ] {
        let response = ready(invoke(
            &host,
            &mut budget,
            heap,
            stores(&mut integers, &mut buffers, bank),
            Target::Start(read),
            call,
        ))
        .unwrap();
        assert!(
            matches!(response.into_completion(), Completion::Return(value) if value == expected)
        );
    }
}

/// The same fuel allowance covers bootstrap and every grant. Exhaustion
/// on the last charge discards the child. Cancellation still stops planning.
#[test]
fn child_grants_are_metered() {
    let host = Services::default();
    let setup = RealmSetup::new(Some("group"), &[("home", HostBinding::Global)])
        .with_globals(&[("alias", HostBinding::Global)])
        .with_children(&[("child", &[("here", HostBinding::Global)])]);
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    install_child(&host, &mut budget, &mut heap, &setup).unwrap();
    let required = budget.used(Resource::Fuel);
    for limit in [required - 1, required] {
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        let before = heap.slot_count().unwrap();
        let parent = heap.realm();
        let result = install_child(&host, &mut budget, &mut heap, &setup);
        if limit == required {
            assert_ne!(heap.realm_of(result.unwrap()).unwrap(), parent);
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(heap.slot_count().unwrap(), before);
        }
        assert_eq!(heap.realm(), parent);
    }
    host.cancel.store(true, Relaxed);
    assert!(matches!(
        setup.capacity(&host, &mut budget),
        Err(Fault::Cancelled)
    ));
}

/// Planning counts every property, including empty objects. Equal method
/// names on distinct targets produce independently revocable identities.
#[test]
fn named_children_and_global_methods() {
    const SERVICE: ExtensionId = ExtensionId::new(4);
    const EMIT: HostBinding = HostBinding::Function {
        arity: 1,
        service: SERVICE,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        for (group, slots, units, fuel) in [(Some("group"), 27, 49, 7), (None, 24, 44, 6)] {
            let host = Services::default();
            let setup = RealmSetup::new(group, &[("home", HostBinding::Global)])
                .with_globals(&[("emit", EMIT)])
                .with_children(&[
                    ("sink", &[("emit", EMIT), ("home", HostBinding::Global)]),
                    ("\u{1f310}", &[]),
                ]);
            let mut budget = Budget::new(&policy);
            assert_eq!(setup.capacity(&host, &mut budget).unwrap(), (slots, units));
            assert_eq!(budget.used(Resource::Fuel), fuel);
            let mut heap = ready(initialize(&host, &mut budget)).unwrap();
            let target = install_child(&host, &mut budget, &mut heap, &setup).unwrap();
            let realm = heap.realm_of(target).unwrap();
            heap.enter_realm(realm).unwrap();
            let global = heap.intrinsic(Intrinsic::Global).unwrap();
            assert_eq!(grant(&host, &mut budget, &heap, target, "home"), global);
            let sink = grant(&host, &mut budget, &heap, target, "sink");
            let empty = grant(&host, &mut budget, &heap, target, "\u{1f310}");
            assert_ne!(empty, sink);
            let prototype = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
            for object in [sink, empty] {
                assert_eq!(heap.prototype(object).unwrap(), Some(prototype));
            }
            assert_eq!(grant(&host, &mut budget, &heap, sink, "home"), global);
            let top = grant(&host, &mut budget, &heap, global, "emit");
            let nested = grant(&host, &mut budget, &heap, sink, "emit");
            assert_ne!(top, nested);
            bind(&host, &mut budget, &mut heap, nested, None).unwrap();
            assert_eq!(heap.service(nested).unwrap(), None);
            assert_eq!(heap.service(top).unwrap(), Some(SERVICE));
        }
    }
}

/// Independent issuers with identical initial counters still distinguish
/// heaps. An occupied heap cannot change issuers or discard its identity.
#[test]
fn distinct_extension_issuers() {
    use jillclimb_extension::ExtensionOwners;
    static FIRST: ExtensionOwners = ExtensionOwners::new();
    static SECOND: ExtensionOwners = ExtensionOwners::new();

    let mut a = jillclimb_heap::OwnedHeap::<Services>::new();
    let mut b = jillclimb_heap::OwnedHeap::<Services>::new();
    a.identify(&FIRST).unwrap();
    b.identify(&SECOND).unwrap();
    let owner = a.extension_owner().unwrap();
    assert!(owner != b.extension_owner().unwrap());
    assert!(matches!(a.identify(&SECOND), Err(Fault::InvalidState)));
    assert!(owner == a.extension_owner().unwrap());
}

/// An equal buffer ID in another heap cannot redirect a host service's write.
#[test]
fn reject_foreign_buffers_before_dispatch() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut integers = BigInts::new();
    let mut collections = Collections::<Services>::new();
    let mut create = || {
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        let mut buffers = Buffers::new();
        let shape = jillclimb_typed_array::Buffer::new(1, None).unwrap();
        let prepared = ready(buffers.prepare(&host, &mut budget, shape)).unwrap();
        let object = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
        (heap, buffers, object)
    };
    let (mut heap, mut paired, object) = create();
    let (_other, mut foreign, same) = create();
    assert_eq!(object, same);
    let callee = install_service(&host, &mut budget, &mut heap, WRITE_BUFFER);
    let values = [Value::Object(object)];
    let call = HostFrame {
        receiver: Value::Undefined,
        args: ArgumentSlots::borrow(&values).unwrap(),
        new_target: None,
    };
    let live = budget.used(Resource::MemoryBytes);
    let id = paired.id_at(0).unwrap();
    // The right storage cannot authorize spending another realm's fuel.
    let mut stranger = Budget::new(&Policy::permissive());
    let wrong = ready(invoke(
        &host,
        &mut stranger,
        &mut heap,
        stores(&mut integers, &mut paired, &mut collections),
        Target::Start(callee),
        call,
    ));
    assert_eq!(paired.get(id).unwrap().1, [0]);
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(stranger.used(Resource::Fuel), 0);
    // A substituted integer table cannot lend a local-looking slot either.
    let mut other = BigInts::new();
    ready(other.intern64(&host, &mut stranger, 1, false)).unwrap();
    let fuel = budget.used(Resource::Fuel);
    let wrong = ready(invoke(
        &host,
        &mut budget,
        &mut heap,
        stores(&mut other, &mut paired, &mut collections),
        Target::Start(callee),
        call,
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    // No collection has been published, but another payer funded the
    // empty table. Reject it even when this callback only writes a buffer.
    let mut prepaid = Collections::<Services>::new();
    ready(prepaid.reserve(&host, &mut stranger, 1)).unwrap();
    heap.check_collections(&prepaid).unwrap();
    let wrong = ready(invoke(
        &host,
        &mut budget,
        &mut heap,
        stores(&mut integers, &mut paired, &mut prepaid),
        Target::Start(callee),
        call,
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(paired.get(id).unwrap().1, [0]);
    let mut dispatch = |buffers: &mut Buffers<Services>| {
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut integers, buffers, &mut collections),
            Target::Start(callee),
            call,
        ))
    };
    let wrong = dispatch(&mut foreign);
    assert_eq!(foreign.get(id).unwrap().1, [0]);
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(host.calls.load(Relaxed), 0);
    dispatch(&mut paired).unwrap();
    assert_eq!(paired.get(id).unwrap().1, [42]);
    assert_eq!(budget.used(Resource::MemoryBytes), live);
}

/// A cancellation observed while lending storage must precede local edits.
#[test]
fn cancelled_extension_cannot_acquire_bytes() {
    cancelled_write(CANCEL_WRITE);
}

/// A cancelled service cannot publish a mirror or its detach key.
#[test]
fn cancelled_extension_cannot_acquire_mirror() {
    cancelled_write(CANCEL_MIRROR);
}

/// Handling a refused mirror loan cannot clear the active task's cancellation.
#[test]
fn transient_mirror_cancellation() {
    cancelled_write(TRANSIENT_MIRROR);
}

/// A bound mirror must retain cancellation after the host signal clears.
#[test]
fn transient_bound_mirror_cancellation() {
    cancelled_write(TRANSIENT_BOUND_MIRROR);
}

fn cancelled_write(service: u32) {
    let mut collections = Collections::<Services>::new();
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut buffers = Buffers::new();
    let shape = jillclimb_typed_array::Buffer::new(1, None).unwrap();
    let prepared = ready(buffers.prepare(&host, &mut budget, shape)).unwrap();
    let object = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let callee = install_service(&host, &mut budget, &mut heap, service);
    let values = [Value::Object(object)];
    let call = HostFrame {
        receiver: Value::Undefined,
        args: ArgumentSlots::borrow(&values).unwrap(),
        new_target: None,
    };
    let live = budget.used(Resource::MemoryBytes);
    // A fresh dispatch must repeat the stop without reentering the service.
    for _ in 0..2 {
        let result = ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores(&mut BigInts::new(), &mut buffers, &mut collections),
            Target::Start(callee),
            call,
        ));
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(host.calls.load(Relaxed), 1);
    }
    let id = buffers.id_at(0).unwrap();
    let (after, bytes) = buffers.get(id).unwrap();
    assert_eq!((after, bytes), (shape, [0].as_slice()));
    assert_eq!(budget.used(Resource::MemoryBytes), live);
}

/// Cancellation after lending must prevent a read, protection and key issuance.
#[test]
fn mirror_read_checks_cancellation_at_transfer() {
    check_mirror_transfer(READ_MIRROR);
}

/// Cancellation after lending must prevent a write, protection and key issuance.
#[test]
fn mirror_write_checks_cancellation_at_transfer() {
    check_mirror_transfer(WRITE_MIRROR);
}

fn check_mirror_transfer(service: u32) {
    use jillclimb_extension::ExtensionOwners;
    static OWNERS: ExtensionOwners = ExtensionOwners::new();

    for cancel in [false, true] {
        for (len, reopen, short) in [
            (1, false, false),
            (1, true, false),
            (0, false, false),
            (0, true, false),
            (1, false, true),
            (1, true, true),
        ] {
            let host = Services::default();
            let mut budget = Budget::new(&Policy::permissive());
            let mut heap = ready(initialize(&host, &mut budget)).unwrap();
            heap.identify(&OWNERS).unwrap();
            let mut buffers = Buffers::new();
            let mut collections = Collections::<Services>::new();
            let shape = jillclimb_typed_array::Buffer::new(len, None).unwrap();
            let prepared = ready(buffers.prepare(&host, &mut budget, shape)).unwrap();
            let object = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
            let callee = install_service(&host, &mut budget, &mut heap, service);
            let values = [
                Value::Object(object),
                Value::Boolean(reopen),
                Value::Boolean(cancel),
                Value::Boolean(short),
            ];
            let call = HostFrame {
                receiver: Value::Undefined,
                args: ArgumentSlots::borrow(&values).unwrap(),
                new_target: None,
            };
            let live = budget.used(Resource::MemoryBytes);
            let mut dispatch = || {
                ready(invoke(
                    &host,
                    &mut budget,
                    &mut heap,
                    stores(&mut BigInts::new(), &mut buffers, &mut collections),
                    Target::Start(callee),
                    call,
                ))
            };
            if cancel {
                assert!(matches!(dispatch(), Err(Fault::Cancelled)));
                // Clearing the signal in the callback cannot allow another dispatch.
                assert!(matches!(dispatch(), Err(Fault::Cancelled)));
            } else {
                dispatch().unwrap();
            }
            assert_eq!(host.calls.load(Relaxed), 1);
            assert_eq!(budget.used(Resource::MemoryBytes), live);
            let (shape, bytes) = buffers.get(buffers.id_at(0).unwrap()).unwrap();
            let complete = !cancel && !short;
            assert_eq!(shape.is_protected(), reopen || complete);
            let initial = if reopen { 31 } else { 0 };
            let value = if service == WRITE_MIRROR && complete {
                97
            } else {
                initial
            };
            assert_eq!(bytes, &[value][..len]);
        }
    }
}

// Input admission must bind both stores before charging for the receiver.
#[test]
fn input_admission_rejects_substituted_stores() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut integers = BigInts::new();
    let local = ready(integers.intern64(&host, &mut budget, 1, false)).unwrap();
    let mut stranger = Budget::new(&Policy::permissive());
    let mut foreign = BigInts::new();
    let same = ready(foreign.intern64(&host, &mut stranger, 2, false)).unwrap();
    assert_eq!(local.index(), same.index());
    assert_ne!(local, same);
    let receiver = Value::Object(heap.intrinsic(Intrinsic::Global).unwrap());
    let args = [Value::BigInt(local)];
    for payer in [&mut budget, &mut stranger] {
        let fuel = payer.used(Resource::Fuel);
        let result =
            jillclimb_extension::check_inputs(&host, payer, &heap, &foreign, receiver, args);
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(payer.used(Resource::Fuel), fuel);
    }
    let fuel = budget.used(Resource::Fuel);
    jillclimb_extension::check_inputs(&host, &mut budget, &heap, &integers, receiver, args)
        .unwrap();
    assert_eq!(budget.used(Resource::Fuel), fuel + 2);
}

// Ending the host iterator can stop the payer after the last value charge.
#[test]
fn cancelled_input_iterator_cannot_complete_admission() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let heap = ready(initialize(&host, &mut budget)).unwrap();
    let integers = BigInts::new();
    let args = std::iter::from_fn(|| {
        host.cancel.store(true, Relaxed);
        None
    });
    let fuel = budget.used(Resource::Fuel);
    let result = jillclimb_extension::check_inputs(
        &host,
        &mut budget,
        &heap,
        &integers,
        Value::Undefined,
        args,
    );
    assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
    assert_eq!(budget.used(Resource::Fuel), fuel + 1);
}

/// Sharing a payer must not let one callback resolve another table's callee.
#[test]
fn same_payer_service_keys_are_distinct() {
    use jillclimb_host_roots::{Retain, service};

    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let a = Roots::new(&host, &mut budget);
    let b = Roots::new(&host, &mut budget);
    let first = ObjectId::new(1);
    let second = ObjectId::new(2);
    let x = a.own(&mut budget, Value::Object(first)).unwrap();
    let y = b.own(&mut budget, Value::Object(second)).unwrap();
    let x = service(x, first).unwrap().key();
    let y = service(y, second).unwrap().key();
    assert_eq!(x.id(), y.id());
    assert_ne!(x, y);
    assert!(matches!(b.resolve(x), Err(Fault::InvalidState)));
    assert_eq!(b.resolve(y).unwrap(), Value::Object(second));
    let target = b.own(&mut budget, Value::Object(second)).unwrap();
    assert_eq!(jillclimb_host_roots::persist(target).unwrap(), y);
    assert!(matches!(b.claim_object(x), Err(Fault::InvalidState)));
    assert_eq!(
        b.claim_object(y).unwrap().get().unwrap(),
        Value::Object(second)
    );

    // A capture may save only roots from the table that wrote the section.
    let mut stream = Stream::default();
    let out = Encoder::new(&host, &mut stream, &budget, 1).unwrap();
    let saved = b.finish_realm(out).unwrap();
    assert!(saved.object(x).is_none());
    assert!(saved.object(y).is_some());
}

/// Saved transfers, live transfers and aliases can share one root on 32-bit hosts.
#[test]
fn several_kinds_of_root_claim_share_one_slot() {
    use jillclimb_host_roots::persist;

    const VERSION: u32 = 1;
    const COUNT: usize = 2048;
    let host = Services::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let roots = Roots::new(&host, &mut budget);
    let seed = roots.own(&mut budget, Value::Null).unwrap();
    for _ in 1..COUNT {
        persist(seed.try_clone().unwrap()).unwrap();
    }
    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
    roots.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut paid) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
    let restored = Roots::restore(&host, &mut input, &mut paid, |_| Ok(())).unwrap();
    input.reconcile(&paid).unwrap();
    input.finish().unwrap();
    let held = restored.own(&mut paid, Value::Null).unwrap();
    let mut aliases = Vec::new();
    for _ in 0..COUNT {
        persist(held.try_clone().unwrap()).unwrap();
        aliases.push(held.try_clone().unwrap());
    }
    for _ in aliases {
        drop(restored.claim_restored(seed.id()).unwrap());
        drop(restored.claim(held.key()).unwrap());
    }
    assert!(matches!(
        restored.claim_restored(seed.id()),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        restored.claim(held.key()),
        Err(Fault::InvalidState)
    ));
    assert_eq!(held.get().unwrap(), Value::Null);
    assert_eq!(
        paid.used(Resource::MemoryBytes),
        budget.used(Resource::MemoryBytes)
    );
}

/// Releasing a local transfer frees exactly one claim at the snapshot count limit.
#[test]
fn maximum_saved_claims_leave_one_owner_recoverable() {
    use jillclimb_host_roots::{Retain, persist};

    const VERSION: u32 = 1;
    let host = Services::default();
    let policy = Policy::permissive();
    let mut paid = Budget::new(&policy);
    let roots = Roots::new(&host, &mut paid);
    let object = Value::Object(ObjectId::new(0));
    let first = roots.own(&mut paid, object).unwrap();
    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &paid, VERSION).unwrap();
    roots.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let mut reader = stream;
    // The final object value follows the count as a tag and index.
    let idx = reader.0.len() - 3;
    assert!(matches!(reader.0[idx], Atom::U64(1)));
    reader.0[idx] = Atom::U64(usize::MAX.try_into().unwrap());
    let (mut input, mut budget) =
        Decoder::new(&host, &mut reader, &checkpoint, &policy, VERSION).unwrap();
    let copy = Roots::restore(&host, &mut input, &mut budget, |_| Ok(())).unwrap();
    input.reconcile(&budget).unwrap();
    input.finish().unwrap();
    let a = copy.claim_restored(first.id()).unwrap();
    assert!(matches!(
        persist(a.try_clone().unwrap()),
        Err(Fault::Overflow)
    ));
    assert!(matches!(copy.claim(a.key()), Err(Fault::InvalidState)));
    assert_eq!(a.get().unwrap(), object);
    let local = persist(a).unwrap();
    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
    copy.write(&mut out).unwrap();
    out.finish().unwrap();

    assert!(matches!(
        copy.release(first.key()),
        Err(Fault::InvalidState)
    ));
    copy.release(local).unwrap();
    assert!(matches!(copy.release(local), Err(Fault::InvalidState)));
    let held = copy.claim_restored(first.id()).unwrap();
    persist(held.try_clone().unwrap()).unwrap();
    assert!(matches!(
        persist(held.try_clone().unwrap()),
        Err(Fault::Overflow)
    ));
    assert_eq!(held.get().unwrap(), object);
}

/// A producer without an exact bound fails the call and permits a fresh invocation.
#[test]
fn utf16_producer_requires_exact_bounds() {
    let mut host = Services {
        stop_producer: Some(Stop::UnknownSize),
        ..Services::default()
    };
    assert!(matches!(utf16_output(&host), Err(Fault::InvalidState)));
    host.stop_producer = None;
    assert!(matches!(
        utf16_output(&host),
        Ok(Completion::Return(Value::String(_)))
    ));
}

/// A producer's destructor cannot hide cancellation on refusal or exhaustion.
#[test]
fn utf16_producer_stop_precedes_drop() {
    let stopped = [Stop::Refusal, Stop::Exhaustion].map(|stop| {
        let host = Services {
            stop_producer: Some(stop),
            ..Services::default()
        };
        let result = utf16_output(&host);
        assert!(!host.cancel.load(Relaxed));
        matches!(result, Err(Fault::Cancelled))
    });
    assert_eq!(stopped, [true, true]);
}

/// The embedding can clear a stop raised during producer cleanup as soon as it
/// regains control. Refusal must check for that stop before returning.
#[test]
fn utf16_refusal_observes_drop() {
    let host = Services {
        stop_producer: Some(Stop::Drop),
        ..Services::default()
    };
    assert!(matches!(utf16_output(&host), Err(Fault::Cancelled)));
}

/// A failed native producer leaves output available for retry in the same call.
#[test]
fn retry_utf16_producer() {
    let host = Services::default();
    assert!(matches!(
        utf16_output(&host),
        Ok(Completion::Return(Value::String(_)))
    ));
}

fn utf16_output(host: &Services) -> Result<Completion, Fault<TryReserveError>> {
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(host, &mut budget)).unwrap();
    let callee = install_service(host, &mut budget, &mut heap, UTF16);
    let result = ready(invoke(
        host,
        &mut budget,
        &mut heap,
        stores(
            &mut BigInts::new(),
            &mut Buffers::new(),
            &mut Collections::<Services>::new(),
        ),
        Target::Start(callee),
        HostFrame {
            receiver: Value::Undefined,
            args: ArgumentSlots::borrow(&[]).unwrap(),
            new_target: None,
        },
    ))?;
    Ok(result.into_completion())
}

fn array_output(host: &TestHost<'_>) -> Result<Completion, Fault<TryReserveError>> {
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(host, &mut budget))?;
    let target = ready(install(
        host,
        &mut budget,
        &mut heap,
        None,
        "emit",
        Binding(HostBinding::Function {
            arity: 0,
            service: ExtensionId::new(ARRAY_OUTPUT),
        }),
    ))?;
    let stores = HostStores {
        integers: &mut BigInts::new(),
        buffers: &mut Buffers::new(),
        collections: &mut Collections::<TestHost<'_>>::new(),
        epoch: jillclimb_extension::Epoch::issue().unwrap(),
        roots: None,
    };
    ready(invoke(
        host,
        &mut budget,
        &mut heap,
        stores,
        Target::Start(target),
        HostFrame {
            receiver: Value::Null,
            args: ArgumentSlots::borrow(&[]).unwrap(),
            new_target: None,
        },
    ))
    .map(jillclimb_extension::Response::into_completion)
}

/// A refusing byte decoder cannot hide a cancellation behind a recoverable error.
#[test]
fn byte_refusal_keeps_cancellation() {
    let mut host = TestHost {
        stop_decode: true,
        ..TestHost::default()
    };
    assert!(matches!(array_output(&host), Err(Fault::Cancelled)));
    host.stop_decode = false;
    assert!(matches!(
        array_output(&host).unwrap(),
        Completion::Return(Value::Boolean(true))
    ));
}

/// A reentrant peer with the same fresh slot cannot append through the
/// original array. Refusing that append leaves the issuing call usable.
#[test]
fn peer_array_is_not_output_storage() {
    assert!(matches!(
        array_output(&Services::default()).unwrap(),
        Completion::Return(Value::Boolean(true))
    ));
}

/// A separate storage host cannot commit an initializer after dispatch stops.
#[test]
fn cancelled_initializer_keeps_its_heap() {
    let host = Services::default();
    let storage = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let roots = Roots::new(&storage, &mut budget);
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(PRIVATE_MAP),
    }
    .initializer()
    .unwrap();
    let before = heap.slot_count().unwrap();
    CANCEL_UNLOCK.set(Some(Arc::clone(&host.cancel)));
    let result = ready(jillclimb_extension::initializer(
        &host,
        &mut budget,
        &mut heap,
        &roots,
        "read",
        binding,
    ));
    assert!(matches!(result, Err(Fault::Cancelled)));
    drop(result);
    assert_eq!(heap.slot_count().unwrap(), before);
}

/// Failing to reserve a revocation handle must not select a heap or a table.
#[test]
fn refuse_initializer_roots() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let refused = Roots::new(&host, &mut budget);
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(PRIVATE_MAP),
    }
    .initializer()
    .unwrap();
    let slots = heap.slot_count().unwrap();
    host.refuse_roots.store(true, Relaxed);
    assert!(matches!(
        ready(jillclimb_extension::initializer(
            &host,
            &mut budget,
            &mut heap,
            &refused,
            "read",
            binding
        )),
        Err(Fault::Capacity)
    ));
    assert_eq!(heap.slot_count().unwrap(), slots);
    assert!(refused.is_empty());
    let mut peer = ready(initialize(&host, &mut budget)).unwrap();
    let accepted = Roots::new(&host, &mut budget);
    for (destination, table) in [(&mut heap, &accepted), (&mut peer, &refused)] {
        let prepared = ready(jillclimb_extension::initializer(
            &host,
            &mut budget,
            destination,
            table,
            "read",
            binding,
        ))
        .unwrap();
        let result = ready(jillclimb_extension::initialize(
            prepared,
            &mut BigInts::new(),
            &mut Buffers::new(),
            &mut Collections::<Services>::new(),
            jillclimb_extension::Epoch::issue().unwrap(),
        ))
        .unwrap();
        assert!(matches!(result.get().unwrap(), Value::Object(_)));
    }
}

/// A private binding can have the same slot on two heaps funded by one
/// budget. The first heap's root must never authorize the second binding.
#[test]
fn native_root_requires_its_issuing_heap() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut original = ready(initialize(&host, &mut budget)).unwrap();
    let mut peer = ready(initialize(&host, &mut budget)).unwrap();
    let binding = install_service(&host, &mut budget, &mut original, PRIVATE_ROOT);
    assert_eq!(
        install_service(&host, &mut budget, &mut peer, PRIVATE_ROOT),
        binding
    );
    let roots = Roots::new(&host, &mut budget);
    let dispatch = |heap: &mut Heap<Services>, budget: &mut Budget| {
        let call = HostFrame {
            receiver: Value::Undefined,
            args: ArgumentSlots::borrow(&[]).unwrap(),
            new_target: None,
        };
        ready(invoke(
            &host,
            budget,
            heap,
            HostStores {
                roots: Some(&roots),
                ..stores(
                    &mut BigInts::new(),
                    &mut Buffers::new(),
                    &mut Collections::<Services>::new(),
                )
            },
            Target::Start(binding),
            call,
        ))
        .map(jillclimb_extension::Response::into_completion)
    };
    assert!(
        matches!(dispatch(&mut original, &mut budget).unwrap(), Completion::Return(Value::Object(id)) if id == binding)
    );
    let paid = [Resource::Fuel, Resource::MemoryBytes].map(|r| budget.used(r));
    let wrong = dispatch(&mut peer, &mut budget);
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    assert_eq!(host.calls.load(Relaxed), 1);
    assert_eq!(
        [Resource::Fuel, Resource::MemoryBytes].map(|r| budget.used(r)),
        paid
    );
    assert!(
        matches!(dispatch(&mut original, &mut budget).unwrap(), Completion::Return(Value::Object(id)) if id == binding)
    );
}

/// A native callback's saved `BigInt` cannot be reinterpreted by a second
/// integer table, even when both tables charge the same budget.
#[test]
fn suspended_integer_uses_its_issuing_table() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut buffers = Buffers::new();
    let mut collections = Collections::<Services>::new();
    let mut original = BigInts::new();
    let mut peer = BigInts::new();
    let id = ready(original.intern64(&host, &mut budget, 42, false)).unwrap();
    let peer_id = ready(peer.intern64(&host, &mut budget, 73, false)).unwrap();
    assert_eq!(id.index(), peer_id.index());
    assert_ne!(id, peer_id);
    let callee = install_service(&host, &mut budget, &mut heap, CALLBACK);
    let values = [Value::BigInt(id)];
    let call = HostFrame {
        receiver: Value::Object(heap.intrinsic(Intrinsic::Object).unwrap()),
        new_target: None,
        args: ArgumentSlots::borrow(&values).unwrap(),
    };
    let mut dispatch = |budget: &mut Budget, integers: &mut BigInts<Services>, target| {
        ready(invoke(
            &host,
            budget,
            &mut heap,
            stores(integers, &mut buffers, &mut collections),
            target,
            call,
        ))
        .map(jillclimb_extension::Response::into_completion)
    };
    let Completion::Call { resume, .. } =
        dispatch(&mut budget, &mut original, Target::Start(callee)).unwrap()
    else {
        panic!("missing guest callback");
    };
    let spent = budget.used(Resource::Fuel);
    for result in [Ok(Value::Null), Err(Value::BigInt(id))] {
        let reply = dispatch(&mut budget, &mut peer, Target::Resume(resume, result));
        assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
    }
    assert_eq!(host.calls.load(Relaxed), 1);
    assert_eq!(budget.used(Resource::Fuel), spent);
    let reply = dispatch(
        &mut budget,
        &mut original,
        Target::Resume(resume, Ok(Value::Null)),
    )
    .unwrap();
    assert!(matches!(reply, Completion::Return(Value::BigInt(value)) if value == id));
    assert_eq!(original.bits64(id).unwrap(), 42);
    assert_eq!(peer.bits64(peer_id).unwrap(), 73);
    assert_eq!(peer.bits64(id), Err(Fault::InvalidState));
}

/// A misdirected resume must not permanently attach a table to the peer.
#[test]
fn misdirected_reply_cannot_claim_unbound_roots() {
    const FUEL: usize = 1_000_000;
    let host = Services::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(FUEL));
    let mut budget = Budget::new(&policy);
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut peer = ready(initialize(&host, &mut budget)).unwrap();
    let mut integers = BigInts::new();
    let mut buffers = Buffers::new();
    let mut collections = Collections::<Services>::new();
    let roots = Roots::new(&host, &mut budget);
    let substitute = Roots::new(&host, &mut budget);
    let callee = install_service(&host, &mut budget, &mut heap, CALLBACK);
    let values = [Value::Number(42.0)];
    let call = HostFrame {
        receiver: Value::Object(heap.intrinsic(Intrinsic::Object).unwrap()),
        new_target: None,
        args: ArgumentSlots::borrow(&values).unwrap(),
    };
    let mut dispatch = |budget: &mut Budget,
                        heap: &mut Heap<Services>,
                        target,
                        table: Option<&Roots<'_, Services>>| {
        let mut stores = stores(&mut integers, &mut buffers, &mut collections);
        if let Some(table) = table {
            stores.roots = Some(table);
        }
        let mut task = pin!(invoke(&host, budget, heap, stores, target, call));
        if host.park.load(Relaxed) {
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            host.disable_native.store(true, Relaxed);
            host.park.store(false, Relaxed);
        }
        ready(task).map(jillclimb_extension::Response::into_completion)
    };
    let Completion::Call { resume, .. } =
        dispatch(&mut budget, &mut heap, Target::Start(callee), None).unwrap()
    else {
        panic!("missing guest callback");
    };
    let spent = budget.used(Resource::Fuel);
    let result = dispatch(
        &mut budget,
        &mut peer,
        Target::Resume(resume, Ok(Value::Null)),
        Some(&roots),
    );
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), spent);
    // A refused start must leave the same heap and issuer available for retry.
    bind(&host, &mut budget, &mut heap, callee, None).unwrap();
    assert!(matches!(
        dispatch(
            &mut budget,
            &mut heap,
            Target::Start(callee),
            Some(&substitute)
        ),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    // Revoked and redirected services cannot select this heap's root table either.
    for grant in [None, Some(ExtensionId::new(REPLACEMENT))] {
        bind(&host, &mut budget, &mut heap, callee, grant).unwrap();
        let spent = budget.used(Resource::Fuel);
        let result = dispatch(
            &mut budget,
            &mut heap,
            Target::Resume(resume, Err(Value::Null)),
            Some(&substitute),
        );
        assert!(matches!(
            result,
            Err(Fault::MissingCapability(Capability::Extension))
        ));
        assert_eq!(budget.used(Resource::Fuel), spent);
        assert_eq!(host.calls.load(Relaxed), 1);
    }
    bind(
        &host,
        &mut budget,
        &mut heap,
        callee,
        Some(ExtensionId::new(CALLBACK)),
    )
    .unwrap();
    // Admit exactly the start. Checking its receiver and argument incurs
    // two units of debt, so the final admission for zero fuel must park.
    ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let kind = ObjectKind::host_method(callee, callee, 1, false);
    let method = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let remaining = FUEL - budget.used(Resource::Fuel) - 1;
    budget.charge(&host, Resource::Fuel, remaining).unwrap();
    budget.start_execution();
    host.park.store(true, Relaxed);
    assert!(matches!(
        dispatch(
            &mut budget,
            &mut heap,
            Target::Start(method),
            Some(&substitute)
        ),
        Err(Fault::MissingCapability(Capability::Extension))
    ));
    assert_eq!(budget.used(Resource::Fuel), FUEL + 2);
    assert_eq!(host.calls.load(Relaxed), 1);

    // The slot stays granted. Withdraw native permission first during
    // guest execution, then during a real suspension for fuel.
    let spent = budget.used(Resource::Fuel);
    for park in [false, true] {
        host.disable_native.store(!park, Relaxed);
        host.park.store(park, Relaxed);
        let result = dispatch(
            &mut budget,
            &mut heap,
            Target::Resume(resume, Err(Value::Null)),
            Some(&substitute),
        );
        assert!(matches!(
            result,
            Err(Fault::MissingCapability(Capability::Extension))
        ));
        assert_eq!(host.calls.load(Relaxed), 1);
        host.disable_native.store(false, Relaxed);
    }
    let result = dispatch(
        &mut budget,
        &mut heap,
        Target::Resume(resume, Ok(Value::Null)),
        Some(&roots),
    )
    .unwrap();
    // Once bound, neither side may substitute its same-payer peer.
    assert!(matches!(
        dispatch(
            &mut budget,
            &mut heap,
            Target::Start(callee),
            Some(&substitute)
        ),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        dispatch(&mut budget, &mut peer, Target::Start(callee), Some(&roots)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), spent + 1);
    assert_eq!(host.calls.load(Relaxed), 2);
    assert!(matches!(result, Completion::Return(Value::Number(42.0))));
}

/// A native method or resumed callback cannot forward an ordinary promise.
#[test]
fn promise_requires_an_ordinary_binding() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut integers = BigInts::new();
    let mut buffers = Buffers::new();
    let mut collections = Collections::<Services>::new();
    let roots = Roots::new(&host, &mut budget);
    let callee = install_service(&host, &mut budget, &mut heap, CALLBACK);
    ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let kind = ObjectKind::host_method(callee, callee, 1, false);
    let method = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let values = [Value::Number(42.0)];
    let call = HostFrame {
        receiver: Value::Object(heap.intrinsic(Intrinsic::Object).unwrap()),
        new_target: None,
        args: ArgumentSlots::borrow(&values).unwrap(),
    };
    let mut dispatch = |budget: &mut Budget, target| {
        let mut stores = stores(&mut integers, &mut buffers, &mut collections);
        stores.roots = Some(&roots);
        ready(invoke(&host, budget, &mut heap, stores, target, call))
            .map(jillclimb_extension::Response::into_completion)
    };
    let Completion::Call { resume, .. } = dispatch(&mut budget, Target::Start(callee)).unwrap()
    else {
        panic!("missing guest callback");
    };
    host.reply_with_promise.store(true, Relaxed);
    let before = budget.used(Resource::MemoryBytes);
    for target in [
        Target::Start(method),
        Target::Resume(resume, Ok(Value::Null)),
    ] {
        assert!(matches!(
            dispatch(&mut budget, target),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    }
    assert_eq!(host.calls.load(Relaxed), 3);
    host.reply_with_promise.store(false, Relaxed);
    assert!(matches!(
        dispatch(&mut budget, Target::Resume(resume, Ok(Value::Null))),
        Ok(Completion::Return(Value::Number(42.0)))
    ));
}

/// A cancelled callback must not publish either function after preparing its promise.
#[test]
fn cancel_before_publication() {
    cancelled_publication(STOP_PROMISE);
}

/// A retained input must observe dispatch cancellation before transferring a claim.
#[test]
fn cancel_before_input_publication() {
    cancelled_publication(STOP_INPUT);
}

/// A stopped dispatch cannot request storage for a claim.
#[test]
fn stop_before_input_acquisition() {
    cancelled_publication(STOP_BEFORE_INPUT);
}

/// A different storage host cannot hide a dispatch stop behind a refusal.
#[test]
fn stop_during_input_acquisition() {
    cancelled_publication(STOP_ON_REFUSAL);
}

/// Cancellation during root acquisition must survive a promise allocation refusal.
#[test]
fn stop_during_promise_acquisition() {
    cancelled_publication(STOP_DURING_PROMISE);
}

/// Cancellation on the reservation unlock must retire the native grant.
#[test]
fn stop_during_native_grant() {
    cancelled_publication(STOP_NATIVE_GRANT);
}

fn cancelled_publication(service: u32) {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut integers = BigInts::new();
    let mut buffers = Buffers::new();
    let mut collections = Collections::<Services>::new();
    // The storage host is live when the dispatching host cancels.
    let storage = Services {
        refuse_roots: AtomicBool::new(matches!(
            service,
            STOP_BEFORE_INPUT | STOP_ON_REFUSAL | STOP_DURING_PROMISE
        )),
        cancel_on_refusal: Some(Arc::clone(&host.cancel)),
        ..Services::default()
    };
    let roots = Roots::new(&storage, &mut budget);
    let callee = install_service(&host, &mut budget, &mut heap, service);
    let anchor = if service == STOP_NATIVE_GRANT {
        Some(roots.own(&mut budget, Value::Object(callee)).unwrap())
    } else {
        None
    };
    let call = HostFrame {
        receiver: Value::Undefined,
        new_target: None,
        args: ArgumentSlots::borrow(&[]).unwrap(),
    };
    let mut stores = stores(&mut integers, &mut buffers, &mut collections);
    stores.roots = Some(&roots);
    assert!(matches!(
        ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            stores,
            Target::Start(callee),
            call
        )),
        Err(Fault::Cancelled)
    ));
    if let Some(anchor) = anchor {
        use jillclimb_host_roots::Retain;
        let key = anchor.key();
        assert_eq!(anchor.get().unwrap(), Value::Object(callee));
        drop(anchor);
        assert!(matches!(roots.resolve(key), Err(Fault::InvalidState)));
    }
    assert_eq!(
        storage.refuse_roots.load(Relaxed),
        service == STOP_BEFORE_INPUT
    );
}

/// Cancellation on delivery rolls back only the claims whose keys never escaped.
#[test]
fn stop_during_publication() {
    use jillclimb_host_roots::{Publication, persist};

    for pair in [false, true] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::default());
        let roots = Roots::new(&host, &mut budget);
        let first = roots.own(&mut budget, Value::Boolean(true)).unwrap();
        let second = roots.own(&mut budget, Value::Boolean(false)).unwrap();
        let old = persist(first.try_clone().unwrap()).unwrap();
        let right = second.key();

        let publication = Publication::new(&host, &mut budget);
        CANCEL_UNLOCK.set(Some(Arc::clone(&host.cancel)));
        if pair {
            assert!(matches!(
                publication.pair(first, second),
                Err(Fault::Cancelled)
            ));
        } else {
            assert!(matches!(publication.input(first), Err(Fault::Cancelled)));
        }
        host.cancel.store(false, Relaxed);
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert_eq!(
            roots.claim(old).unwrap().get().unwrap(),
            Value::Boolean(true)
        );
        assert!(matches!(roots.claim(old), Err(Fault::InvalidState)));
        assert!(matches!(roots.claim(right), Err(Fault::InvalidState)));
    }
}

/// Refusing a repeated slot must still latch a stop raised on unlock.
#[test]
fn stop_on_refused_publication() {
    use jillclimb_host_roots::Publication;

    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let first = roots.own(&mut budget, Value::Boolean(true)).unwrap();
    let second = first.try_clone().unwrap();
    let key = first.key();
    CANCEL_UNLOCK.set(Some(Arc::clone(&host.cancel)));
    let result = Publication::new(&host, &mut budget).pair(first, second);
    host.cancel.store(false, Relaxed);
    assert!(matches!(result, Err(Fault::Cancelled)));
    assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
    assert!(matches!(roots.claim(key), Err(Fault::InvalidState)));
}

/// Each numeric representation survives interning, transfer and release.
#[test]
fn number_root_identity() {
    use jillclimb_host_roots::{Retain, persist};

    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let nan = f64::NAN.to_bits();
    let encodings = [
        nan,
        nan | 7,
        (-f64::NAN).to_bits(),
        f64::INFINITY.to_bits() | 1,
        f64::INFINITY.to_bits(),
        0,
        (-0.0_f64).to_bits(),
        1,
        1.0_f64.to_bits(),
    ];
    let pending = encodings.map(|bits| {
        let value = Value::Number(f64::from_bits(bits));
        let held = roots.own(&mut budget, value).unwrap();
        let duplicate = roots.own(&mut budget, value).unwrap();
        assert_eq!(held, duplicate);
        persist(held).unwrap()
    });
    for (key, expected) in pending.into_iter().zip(encodings).rev() {
        let held = roots.claim(key).unwrap();
        let Value::Number(value) = held.get().unwrap() else {
            panic!("expected number");
        };
        assert_eq!(value.to_bits(), expected);
        drop(held);
        assert!(matches!(roots.resolve(key), Err(Fault::InvalidState)));
    }
}

/// New transfers may reuse a saved number only if every bit agrees.
#[test]
fn restored_number_root_identity() {
    use jillclimb_host_roots::persist;

    const VERSION: u32 = 1;
    let host = Services::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let roots = Roots::new(&host, &mut budget);
    let seed = roots.own(&mut budget, Value::Number(f64::NAN)).unwrap();
    persist(seed.try_clone().unwrap()).unwrap();
    let second = f64::NAN.to_bits() | 9;
    let peer = roots
        .own(&mut budget, Value::Number(f64::from_bits(second)))
        .unwrap();
    persist(peer.try_clone().unwrap()).unwrap();
    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, VERSION).unwrap();
    roots.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut paid) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, VERSION).unwrap();
    let restored = Roots::restore(&host, &mut input, &mut paid, |_| Ok(())).unwrap();
    input.reconcile(&paid).unwrap();
    input.finish().unwrap();
    let same = restored.own(&mut paid, Value::Number(f64::NAN)).unwrap();
    let bits = f64::NAN.to_bits() | 5;
    let other = restored
        .own(&mut paid, Value::Number(f64::from_bits(bits)))
        .unwrap();
    let saved = restored.claim_restored(seed.id()).unwrap();
    let peer = restored.claim_restored(peer.id()).unwrap();
    assert!(matches!(peer.get(), Ok(Value::Number(n)) if n.to_bits() == second));
    assert!(matches!(saved.get(), Ok(Value::Number(n)) if n.to_bits() == f64::NAN.to_bits()));
    assert_eq!(saved, same);
    assert_ne!(saved, other);
    assert!(matches!(other.get(), Ok(Value::Number(n)) if n.to_bits() == bits));
}

/// A finite lookup cannot reveal earlier signaling NaNs through CPU flags.
#[test]
fn number_root_lookup_status() {
    use jillclimb_float_status::assert_status_preserved;

    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host, &mut budget);
    let first = roots.own(&mut budget, Value::Number(3.0)).unwrap();
    let signaling = f64::from_bits(f64::INFINITY.to_bits() | 1);
    let _middle = roots.own(&mut budget, Value::Number(signaling)).unwrap();
    let last = roots.own(&mut budget, Value::Number(4.0)).unwrap();
    for held in [first, last] {
        let value = held.get().unwrap();
        let duplicate = assert_status_preserved(|| roots.own(&mut budget, value)).unwrap();
        assert_eq!(duplicate, held);
    }
}
