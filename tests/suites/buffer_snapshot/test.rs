#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{TryReserveError, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::AtomicU64;

use jillclimb_binary::ElementType;
use jillclimb_buffer_snapshot::{external, validate};
use jillclimb_buffers::{
    BindError, BufferHost, BufferSlot, Buffers, SharedBlocks, SharedId, SharedMemory, SharedToken,
};
use jillclimb_heap::{FreshPromise, Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap, SharedWait};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_jobs::{Deadline, Function, Promise, Waiter};
use jillclimb_policy::{Budget, Fault, Host, OwnedBudget, Policy, Resource, live};
use jillclimb_shared_wait::{Admission, Agent, Reason, WaitQueue, WaitSlot};
use jillclimb_snapshot::{Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_typed_array::Buffer;
use jillclimb_value::{ObjectId, PropertyKey, Value};

#[derive(Clone, Default)]
struct Tape(VecDeque<Atom>);

impl Reader for Tape {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        Ok(self.0.pop_front())
    }
}

impl Writer for Tape {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.0.push_back(atom);
        Ok(())
    }
}

struct External<'a>(SharedMemory<'a>);
impl Host for External<'_> {
    type Error = std::collections::TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}

impl HeapHost for External<'_> {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;
    async fn heap_slots(&self, n: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(n).await
    }
    async fn string_units(&self, n: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(n).await
    }
}

impl BufferHost for External<'_> {
    type BufferBytes = Vec<u8>;
    type BufferSlots = Vec<BufferSlot<Self::BufferBytes>>;
    fn shared_memory(&self, _: SharedId) -> Option<&SharedMemory<'_>> {
        Some(&self.0)
    }
    async fn buffer_bytes(&self, n: usize) -> Result<Self::BufferBytes, Self::Error> {
        Local.buffer_bytes(n).await
    }
    async fn buffer_slots(&self, n: usize) -> Result<Self::BufferSlots, Self::Error> {
        Local.buffer_slots(n).await
    }
}

struct State {
    heap: OwnedHeap<Local>,
    buffers: Buffers<Local>,
    budget: OwnedBudget,
}

impl State {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 5, 0)).unwrap();
        let mut buffers = Buffers::new();
        let shape = Buffer::new(8, Some(16)).unwrap();
        let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
        let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
        let ObjectKind::ArrayBuffer(first) = heap.kind(buffer).unwrap() else {
            unreachable!()
        };

        ready(heap.create_buffer_alias(
            &Local,
            &mut budget,
            &buffers,
            buffer,
            jillclimb_heap::BufferAlias::Elements {
                element: ElementType::Uint16,
                byte_offset: 2,
                length: None,
            },
            None,
        ))
        .unwrap()
        .unwrap();
        ready(heap.create_buffer_alias(
            &Local,
            &mut budget,
            &buffers,
            buffer,
            jillclimb_heap::BufferAlias::Data {
                byte_offset: 2,
                byte_length: Some(5),
            },
            None,
        ))
        .unwrap()
        .unwrap();
        buffers
            .get_mut(&Local, &mut budget, first)
            .unwrap()
            .1
            .fill(17);
        ready(buffers.resize(&Local, &mut budget, first, shape.resized(4).unwrap())).unwrap();
        let shape = Buffer::new(4, None).unwrap();
        let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
        let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
        let ObjectKind::ArrayBuffer(second) = heap.kind(buffer).unwrap() else {
            unreachable!()
        };
        ready(heap.create_buffer_alias(
            &Local,
            &mut budget,
            &buffers,
            buffer,
            jillclimb_heap::BufferAlias::Data {
                byte_offset: 4,
                byte_length: None,
            },
            None,
        ))
        .unwrap()
        .unwrap();
        buffers.detach(&Local, &mut budget, second).unwrap();
        Self {
            heap,
            buffers,
            budget,
        }
    }

    fn save(&self) -> (Tape, Checkpoint) {
        let mut tape = Tape::default();
        let mut out = Encoder::new(&Local, &mut tape, &self.budget, 1).unwrap();
        self.buffers.write_snapshot(&Local, &mut out).unwrap();
        self.heap.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        (tape, checkpoint)
    }

    fn restore(
        mut tape: Tape,
        checkpoint: &Checkpoint,
        linked: bool,
    ) -> Result<Self, SnapshotError<TryReserveError, Infallible>> {
        let (mut input, mut budget) = Decoder::new(
            &Local,
            &mut tape,
            checkpoint,
            checkpoint.budget().policy(),
            1,
        )?;
        let mut buffers = ready(Buffers::read_snapshot(&Local, &mut budget, &mut input))?;
        let mut heap = if linked {
            ready(Heap::stage_snapshot(
                &Local,
                &mut budget,
                &mut input,
                |kind| Ok(external(kind)),
            ))?
        } else {
            ready(Heap::read_snapshot(&Local, &mut budget, &mut input))?
        };
        heap.link_restored_buffers(&mut input, &mut buffers)?;
        input.finish()?;
        Ok(Self {
            heap,
            buffers,
            budget,
        })
    }
}

/// Existing fixed and tracking aliases may be temporarily out of bounds.
/// Restoration retains their identities and grows the same backing store.
#[test]
fn surviving_aliases() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut original = State::new(&policy);
        let (tape, checkpoint) = original.save();
        assert!(matches!(
            State::restore(tape.clone(), &checkpoint, false),
            Err(SnapshotError::Invalid)
        ));
        let mut restored = State::restore(tape, &checkpoint, true).unwrap();
        for state in [&mut original, &mut restored] {
            let Some(ObjectKind::TypedArray {
                buffer,
                view: typed,
            }) = state.heap.object_at(1).unwrap()
            else {
                panic!()
            };
            assert_eq!(buffer, ObjectId::new(0));
            let Some(ObjectKind::DataView {
                buffer: other,
                view: data,
            }) = state.heap.object_at(2).unwrap()
            else {
                panic!()
            };
            assert_eq!(buffer, other);
            let ObjectKind::ArrayBuffer(id) = state.heap.kind(buffer).unwrap() else {
                panic!()
            };
            let (shape, bytes) = state.buffers.get(id).unwrap();
            assert_eq!(bytes, [17; 4]);
            assert_eq!(typed.length(shape), 1);
            assert_eq!(
                data.bounds(shape),
                Err(jillclimb_typed_array::Error::ViewOutOfBounds)
            );
            let shape = shape.resized(13).unwrap();
            ready(state.buffers.resize(&Local, &mut state.budget, id, shape)).unwrap();
            assert_eq!(typed.length(shape), 5);
            assert_eq!(data.bounds(shape).unwrap(), 2..7);
            assert!(
                state
                    .buffers
                    .get(state.buffers.id_at(1).unwrap())
                    .unwrap()
                    .0
                    .is_detached()
            );
        }
        assert_eq!(
            original.budget.used(Resource::Fuel),
            restored.budget.used(Resource::Fuel)
        );
        assert_eq!(
            original.budget.used(Resource::MemoryBytes),
            restored.budget.used(Resource::MemoryBytes)
        );
        assert_eq!(original.save().0.0, restored.save().0.0);
    }
}

/// Forged or duplicate identities, self references, impossible layouts and
/// non-extensible tracking views are rejected before any realm can be used.
#[test]
fn malformed_links() {
    let (tape, checkpoint) = State::new(&Policy::default()).save();
    let first = tape.0.iter().position(|a| *a == Atom::U8(31)).unwrap();
    let second = tape.0.iter().rposition(|a| *a == Atom::U8(31)).unwrap();
    let typed = tape.0.iter().position(|a| *a == Atom::U8(32)).unwrap();
    let data = tape.0.iter().position(|a| *a == Atom::U8(33)).unwrap();
    for (offset, value) in [
        (first + 1, Atom::U32(1)),
        (second + 1, Atom::U32(0)),
        (second + 1, Atom::U32(2)),
        (typed - 2, Atom::U8(0)),
        (typed + 1, Atom::U32(1)),
        (typed + 1, Atom::U32(3)),
        (typed + 2, Atom::U8(255)),
        (typed + 3, Atom::U64(3)),
        (typed + 3, Atom::U64(18)),
        (data + 1, Atom::U32(1)),
        (data + 1, Atom::U32(u32::MAX)),
        (data + 4, Atom::U64(17)),
    ] {
        let mut altered = tape.clone();
        altered.0[offset] = value;
        assert!(
            matches!(
                State::restore(altered, &checkpoint, true),
                Err(SnapshotError::Invalid)
            ),
            "{offset}"
        );
    }
}

/// A snapshot can carry ordinary string properties on a typed object, but
/// neither live nor deleted raw properties may impersonate numeric elements.
#[test]
fn numeric_own_properties() {
    for policy in [Policy::default(), Policy::permissive()] {
        for deleted in [false, true] {
            for (name, first) in [("~0", b'-'), ("~aN", b'N'), ("~.5", b'1'), ("~2", b'1')] {
                let mut state = State::new(&policy);
                let owner = ObjectId::new(1);
                ready(state.heap.reserve(&Local, &mut state.budget, 2, name.len())).unwrap();
                let key = PropertyKey::String(
                    state
                        .heap
                        .intern_str(&Local, &mut state.budget, name)
                        .unwrap(),
                );
                let desc = jillclimb_property::Descriptor::data(Value::Null).into();
                assert!(
                    state
                        .heap
                        .define(&Local, &mut state.budget, owner, key, desc)
                        .unwrap()
                );
                if deleted {
                    assert!(
                        state
                            .heap
                            .delete(&Local, &mut state.budget, owner, key)
                            .unwrap()
                    );
                }
                let (mut tape, checkpoint) = state.save();
                State::restore(tape.clone(), &checkpoint, true).unwrap();
                let unit = tape
                    .0
                    .iter_mut()
                    .find(|unit| **unit == Atom::U16(u16::from(b'~')))
                    .unwrap();
                *unit = Atom::U16(u16::from(first));
                assert!(matches!(
                    State::restore(tape, &checkpoint, true),
                    Err(SnapshotError::Invalid)
                ));
            }
        }
    }
}

fn wait_state(policy: &Policy) -> (State, ObjectId, ObjectId, ObjectId, ObjectId) {
    sized_wait_state(policy, 10)
}

fn sized_wait_state(
    policy: &Policy,
    length: usize,
) -> (State, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut state = State::new(policy);
    let shape = Buffer::shared(length, Some(16)).unwrap();
    ready(state.heap.reserve(&Local, &mut state.budget, 4, 0)).unwrap();
    let backing = ready(state.buffers.prepare(&Local, &mut state.budget, shape)).unwrap();
    let buffer = ready(state.heap.publish_buffer(backing.ready(), None, None)).unwrap();
    let id = state
        .heap
        .create_promise(&Local, &mut state.budget, FreshPromise::Pending, None)
        .unwrap();
    let (_, pair) = Promise::new(id);
    let mut create = |function| {
        state
            .heap
            .create_object(
                &Local,
                &mut state.budget,
                ObjectKind::PromiseFunction(function),
                None,
            )
            .unwrap()
    };
    let resolve = create(Function::Resolve(pair));
    let reject = create(Function::Reject(pair));
    (state, buffer, id, resolve, reject)
}

/// A restored wait must own its resolving function and name a live,
/// four-byte-aligned word in an earlier shared buffer.
#[test]
fn wait_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (_, buffer, id, resolve, reject) = wait_state(&policy);
        let waiter = Waiter {
            buffer,
            byte_offset: 4,
            resolve,
            deadline: None,
        };
        assert!(
            Promise::waiting(
                id,
                Waiter {
                    byte_offset: 1,
                    ..waiter
                }
            )
            .is_none()
        );
        assert!(
            Promise::waiting(
                id,
                Waiter {
                    buffer: id,
                    ..waiter
                }
            )
            .is_none()
        );
        assert!(
            Promise::waiting(
                id,
                Waiter {
                    resolve: buffer,
                    ..waiter
                }
            )
            .is_none()
        );
        for value in [
            waiter,
            Waiter {
                byte_offset: 8,
                ..waiter
            },
            Waiter {
                byte_offset: usize::MAX - 3,
                ..waiter
            },
            Waiter {
                buffer: ObjectId::new(0),
                ..waiter
            },
            Waiter {
                buffer: ObjectId::new(1),
                ..waiter
            },
            Waiter {
                buffer: ObjectId::new(3),
                ..waiter
            },
            Waiter {
                resolve: reject,
                ..waiter
            },
            Waiter {
                resolve: ObjectId::new(u32::MAX),
                ..waiter
            },
        ] {
            let (mut state, _, id, _, _) = wait_state(&policy);
            if value == waiter {
                // Both stores issued the same wrapper. A foreign 16-byte
                // block admits a word outside the local 10-byte block,
                // stranding the resolver and breaking checkpoint restore.
                let (peer, other, ..) = sized_wait_state(&policy, 16);
                assert_eq!(other, buffer);
                for byte_offset in [4, 8] {
                    let foreign = Waiter {
                        byte_offset,
                        ..waiter
                    };
                    assert!(matches!(
                        state.heap.register_waiter(
                            &Local,
                            &mut state.budget,
                            &peer.buffers,
                            foreign
                        ),
                        Err(Fault::InvalidState)
                    ));
                }
            } else {
                assert!(matches!(
                    state
                        .heap
                        .register_waiter(&Local, &mut state.budget, &state.buffers, value),
                    Err(Fault::InvalidState)
                ));
            }
            assert_eq!(
                state
                    .heap
                    .register_waiter(&Local, &mut state.budget, &state.buffers, waiter)
                    .unwrap(),
                id
            );
            assert!(matches!(
                state
                    .heap
                    .replace_kind(&Local, &mut state.budget, resolve, ObjectKind::Ordinary),
                Err(Fault::InvalidState)
            ));
            let (mut tape, checkpoint) = state.save();
            if value != waiter {
                // Corrupt only the transmitted links. Live registration
                // cannot supply mismatched callbacks or inaccessible words.
                let links = |w: Waiter| {
                    [
                        Atom::U32(w.buffer.index()),
                        Atom::U64(u64::try_from(w.byte_offset).unwrap()),
                        Atom::U32(w.resolve.index()),
                    ]
                };
                let expected = links(waiter);
                let atoms = tape.0.make_contiguous();
                let mut positions = atoms
                    .windows(expected.len())
                    .enumerate()
                    .filter(|(_, window)| *window == expected);
                let (at, _) = positions.next().unwrap();
                assert!(positions.next().is_none());
                atoms[at..at + expected.len()].copy_from_slice(&links(value));
            }
            let (mut input, mut budget) =
                Decoder::new(&Local, &mut tape, &checkpoint, &policy, 1).unwrap();
            let buffers = ready(Buffers::read_snapshot(&Local, &mut budget, &mut input)).unwrap();
            let heap = ready(Heap::stage_snapshot(
                &Local,
                &mut budget,
                &mut input,
                |kind| {
                    Ok(matches!(
                        kind,
                        ObjectKind::Promise(_) | ObjectKind::PromiseFunction(_)
                    ) || external(kind))
                },
            ))
            .unwrap();
            let result = validate(&mut input, &heap, &buffers);
            if value == waiter {
                result.unwrap();
                input.finish().unwrap();
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
        }
    }
}

/// Host-local keys and snapshot tokens confer no authority by default.
#[test]
fn escrow_requires_host_opt_in() {
    for id in [0, u64::MAX] {
        assert!(Local.escrow_shared(SharedId::new(id)).unwrap().is_none());
        assert_eq!(Local.authorize_shared(SharedToken::new(id)).unwrap(), None);
    }
}

/// A staged block exposes only the shape used for validation. Guest
/// access, direct binding and saved local wait registrations are forbidden.
#[test]
fn staged_external_storage_is_inaccessible() {
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let shape = Buffer::shared(8, None).unwrap();
    let bytes = SharedMemory::bytes::<Infallible>(shape, None).unwrap();
    budget
        .charge(
            &Local,
            Resource::MemoryBytes,
            size_of::<BufferSlot<Vec<u8>>>() + bytes,
        )
        .unwrap();
    let mut tape = Tape::default();
    let mut out = Encoder::new(&Local, &mut tape, &budget, 1).unwrap();
    out.size(1).unwrap();
    shape.write_snapshot(&mut out).unwrap();
    out.flag(true).unwrap();
    out.u64(7).unwrap();
    out.flag(false).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut live) = Decoder::new(&Local, &mut tape, &checkpoint, &policy, 1).unwrap();
    let mut buffers = ready(Buffers::read_snapshot(&Local, &mut live, &mut input)).unwrap();
    let id = buffers.id_at(0).unwrap();
    assert!(matches!(
        buffers.shape(&Local, id),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(buffers.get(id), Err(Fault::InvalidState)));
    assert!(matches!(
        buffers.get_mut(&Local, &mut live, id),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        buffers.read(&Local, id, 0..1, &mut [0]),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        buffers.shared_id::<Infallible>(&Local, id),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(buffers.bind(&Local, &mut budget, id, SharedId::new(7))),
        Err(BindError::Fault(Fault::InvalidState))
    ));
    assert_eq!(buffers.snapshot_shape(id).unwrap(), (shape, true));
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 3, 0)).unwrap();
    let mut local = Buffers::new();
    let backing = ready(local.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(backing.ready(), None, None)).unwrap();
    let promise = ObjectId::new(heap.slot_count().unwrap());
    let resolve = ObjectId::new(promise.index() + 1);
    let wait = Waiter {
        buffer,
        byte_offset: 0,
        resolve,
        deadline: None,
    };
    let forged = ObjectKind::Promise(Promise::waiting(promise, wait).unwrap());
    assert!(matches!(
        heap.create_object(&Local, &mut budget, forged, None),
        Err(Fault::InvalidState)
    ));
    let mut create = |kind| heap.create_object(&Local, &mut budget, kind, None).unwrap();
    assert_eq!(
        create(ObjectKind::Promise(Promise::new(promise).0)),
        promise
    );
    assert_eq!(
        create(ObjectKind::PromiseFunction(Function::Resolve(
            Promise::new(promise).1,
        ))),
        resolve
    );
    assert_eq!(validate(&mut input, &heap, &buffers).unwrap(), 0);
    assert!(matches!(
        heap.replace_kind(&Local, &mut budget, promise, forged),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.register_waiter(&Local, &mut budget, &buffers, wait),
        Err(Fault::InvalidState)
    ));
    // Stage a valid local wait. An incoming snapshot may still substitute
    // an external grant for the local block at the same index.
    assert_eq!(local.id_at(0).unwrap(), id);
    assert_eq!(
        heap.register_waiter(&Local, &mut budget, &local, wait)
            .unwrap(),
        promise
    );
    assert!(matches!(
        validate(&mut input, &heap, &buffers),
        Err(SnapshotError::Invalid)
    ));
}

/// A queued timeout must be reachable from some valid clock sample, or
/// use the one canonical representation for deadlines beyond the clock.
#[test]
fn timed_wait_wire_bounds() {
    let limit: i64 = 8_640_000_000_000_000;
    let waiter = Waiter {
        buffer: ObjectId::new(1),
        byte_offset: 4,
        resolve: ObjectId::new(3),
        deadline: Deadline::from_millis(-1),
    };
    let promise = Promise::waiting(ObjectId::new(2), waiter).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut tape = Tape::default();
        let mut budget = Budget::new(&policy);
        budget.charge(&Local, Resource::Jobs, 1).unwrap();
        let mut out = Encoder::new(&Local, &mut tape, &budget, 1).unwrap();
        promise.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        for (millis, valid) in [
            (i64::MIN, false),
            (-limit, false),
            (-limit + 1, true),
            (-1, true),
            (0, true),
            (limit, true),
            (limit + 1, false),
            (i64::MAX - 1, false),
            (i64::MAX, true),
        ] {
            let mut candidate = tape.clone();
            let field = candidate
                .0
                .iter_mut()
                .find(|a| **a == Atom::U64(u64::MAX))
                .unwrap();
            *field = Atom::U64(millis.cast_unsigned());
            let (mut input, _) =
                Decoder::new(&Local, &mut candidate, &checkpoint, &policy, 1).unwrap();
            let result = Promise::read_snapshot(&mut input);
            if valid {
                let restored = result.unwrap().waiter().unwrap();
                assert_eq!(restored.deadline.unwrap().as_millis(), millis);
                input.finish().unwrap();
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
        }
    }
}

/// Each backing store must retain its owner through all generic slot edits.
#[test]
fn published_buffer_owner_cannot_change() {
    let mut state = State::new(&Policy::default());
    let owner = ObjectId::new(0);
    let view = ObjectId::new(1);
    let brand = state.heap.kind(owner).unwrap();
    ready(state.heap.reserve(&Local, &mut state.budget, 1, 0)).unwrap();
    assert!(matches!(
        state
            .heap
            .create_object(&Local, &mut state.budget, brand, None),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        state
            .heap
            .replace_kind(&Local, &mut state.budget, owner, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        state
            .heap
            .batch()
            .commit_kind(&Local, &mut state.budget, view, brand),
        Err(Fault::InvalidState)
    ));
    let (tape, checkpoint) = state.save();
    let restored = State::restore(tape, &checkpoint, true).unwrap();
    assert_eq!(restored.heap.kind(owner).unwrap(), brand);
}

/// Stale selection and detached observations preserve
/// the timed job. Only the writable registration can refund it once.
#[test]
fn timed_wait_is_released_by_the_live_slot() {
    let host = Local;
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, jillclimb_policy::Limit::Finite(1));
        for deadline in [None, Deadline::from_millis(1)] {
            let (mut source, buffer, id, resolve, reject) = wait_state(&policy);
            let (_, pair) = Promise::new(id);
            let wait = Waiter {
                buffer,
                byte_offset: 0,
                resolve,
                deadline,
            };
            let jobs = usize::from(deadline.is_some());
            assert_eq!(
                source
                    .heap
                    .register_waiter(&host, &mut source.budget, &source.buffers, wait)
                    .unwrap(),
                id
            );
            let waiting = Promise::waiting(id, wait).unwrap();
            let copy = waiting.woken(pair).unwrap();
            assert!(matches!(
                source
                    .heap
                    .replace_kind(&host, &mut source.budget, id, ObjectKind::Promise(copy)),
                Err(Fault::InvalidState)
            ));
            let wrong = Waiter {
                resolve: reject,
                ..wait
            };
            assert!(matches!(
                source
                    .heap
                    .prepare_wake(&host, &mut source.budget, &source.buffers, id, wrong)
                    .and_then(jillclimb_heap::WaitWake::isolated),
                Err(Fault::InvalidState)
            ));
            assert_eq!(source.budget.used(Resource::Jobs), jobs);
            assert_eq!(source.heap.kind(id).unwrap(), ObjectKind::Promise(waiting));
            source
                .heap
                .prepare_wake(&host, &mut source.budget, &source.buffers, id, wait)
                .and_then(jillclimb_heap::WaitWake::isolated)
                .unwrap();
            assert!(matches!(
                source
                    .heap
                    .prepare_wake(&host, &mut source.budget, &source.buffers, id, wait)
                    .and_then(jillclimb_heap::WaitWake::isolated),
                Err(Fault::InvalidState)
            ));
            assert_eq!(source.budget.used(Resource::Jobs), 0);
            assert_eq!(source.heap.kind(id).unwrap(), ObjectKind::Promise(copy));
        }
    }
}

/// Rejecting a gapped owner refunds the pending transfer before detach.
#[test]
fn ordered_transfer_after_restore() {
    let state = State::new(&Policy::default());
    let (tape, checkpoint) = state.save();
    let mut state = State::restore(tape, &checkpoint, true).unwrap();
    let first = state.buffers.id_at(0).unwrap();
    let mut other = Heap::new();
    let live = state.budget.used(Resource::MemoryBytes);
    let plan = state
        .buffers
        .transfer(
            &Local,
            first,
            Some(2),
            jillclimb_typed_array::Transfer::Immutable,
        )
        .unwrap();
    let backing = ready(plan.prepare(&mut state.budget)).unwrap();
    assert!(matches!(
        ready(other.publish_buffer(backing, None, None)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.slot_count().unwrap(), 0);
    assert_eq!(state.budget.used(Resource::MemoryBytes), live);
    assert_eq!(state.buffers.get(first).unwrap().1, [17; 4]);
    let plan = state
        .buffers
        .transfer(
            &Local,
            first,
            Some(2),
            jillclimb_typed_array::Transfer::Immutable,
        )
        .unwrap();
    let backing = ready(plan.prepare(&mut state.budget)).unwrap();
    let owner = ready(state.heap.publish_buffer(backing, None, None)).unwrap();
    let (tape, checkpoint) = state.save();
    let state = State::restore(tape, &checkpoint, true).unwrap();
    let ObjectKind::ArrayBuffer(last) = state.heap.kind(owner).unwrap() else {
        unreachable!()
    };
    assert_eq!(last.index(), 2);
    assert_eq!(state.buffers.get(last).unwrap().1, [17; 2]);
}

/// Equal-length restored stores must retain separate owners. Neither a
/// foreign publication nor a standalone commit can detach a live source.
#[test]
fn equal_counts_do_not_pair_stores() {
    let original = State::new(&Policy::default());
    let (tape, checkpoint) = original.save();
    let mut a = State::restore(tape.clone(), &checkpoint, true).unwrap();
    let mut b = State::restore(tape, &checkpoint, true).unwrap();
    let src = b.buffers.id_at(0).unwrap();
    let live = b.budget.used(Resource::MemoryBytes);
    for standalone in [true, false] {
        let plan = b
            .buffers
            .transfer(
                &Local,
                src,
                Some(2),
                jillclimb_typed_array::Transfer::Immutable,
            )
            .unwrap();
        let pending = ready(plan.prepare(&mut b.budget)).unwrap();
        if standalone {
            assert!(matches!(pending.commit(), Err(Fault::InvalidState)));
        } else {
            assert!(matches!(
                ready(a.heap.publish_buffer(pending, None, None)),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(b.budget.used(Resource::MemoryBytes), live);
        assert_eq!(b.buffers.get(src).unwrap().1, [17; 4]);
    }
    for state in [&a, &b] {
        let (tape, checkpoint) = state.save();
        State::restore(tape, &checkpoint, true).unwrap();
    }
}

/// Duplicating only the heap would leave wrappers without their backing store.
#[test]
fn live_buffers_preclude_template_duplication() {
    let mut state = State::new(&Policy::default());
    let live = state.budget.used(Resource::MemoryBytes);
    assert!(matches!(
        ready(state.heap.duplicate(&Local, &mut state.budget)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(state.budget.used(Resource::MemoryBytes), live);
    let (tape, checkpoint) = state.save();
    State::restore(tape, &checkpoint, true).unwrap();
}

/// An abandoned registration rolls back both guards. A second timer and
/// its refund must leave the first timer alive and funded.
#[test]
fn waiter_publication_funds_each_timer() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut state, buffer, first, resolve, _) = wait_state(&policy);
        let a = Waiter {
            buffer,
            byte_offset: 0,
            resolve,
            deadline: Some(Deadline::BEYOND_CLOCK),
        };
        state
            .heap
            .register_waiter(&Local, &mut state.budget, &state.buffers, a)
            .unwrap();
        let before = state.heap.slot_count().unwrap();
        ready(state.heap.reserve(&Local, &mut state.budget, 2, 0)).unwrap();
        // Missing credit, surplus credit, abandonment and same-position retry.
        for (amount, commit) in [(0, false), (2, false), (1, false), (1, true)] {
            let mut jobs = state
                .budget
                .reserve(&Local, jillclimb_policy::live::Jobs, amount)
                .unwrap();
            let mut batch = state.heap.batch();
            let id = batch
                .create_promise(&Local, &mut jobs, FreshPromise::Pending, None)
                .unwrap();
            let (_, pair) = Promise::new(id);
            let resolve = batch
                .create_object(
                    &Local,
                    &mut jobs,
                    ObjectKind::PromiseFunction(Function::Resolve(pair)),
                    None,
                )
                .unwrap();
            let b = Waiter { resolve, ..a };
            let pending = batch.publish_waiter(&Local, jobs, &state.buffers, b, id, None);
            if amount != 1 {
                assert!(matches!(ready(pending), Err(Fault::InvalidState)));
            } else if commit {
                assert_eq!(ready(pending).unwrap(), Admission::Granted(()));
            } else {
                drop(pending);
            }
            assert_eq!(state.budget.used(Resource::Jobs), 1 + usize::from(commit));
            if commit {
                state
                    .heap
                    .prepare_wake(&Local, &mut state.budget, &state.buffers, id, b)
                    .and_then(jillclimb_heap::WaitWake::isolated)
                    .unwrap();
                assert_eq!(state.budget.used(Resource::Jobs), 1);
            } else {
                assert_eq!(state.heap.slot_count().unwrap(), before);
            }
        }
        state
            .heap
            .prepare_wake(&Local, &mut state.budget, &state.buffers, first, a)
            .and_then(jillclimb_heap::WaitWake::isolated)
            .unwrap();
        assert_eq!(state.budget.used(Resource::Jobs), 0);
    }
}

/// A notification owns the monitor slot and refund until the promise accepts delivery.
#[test]
fn shared_delivery() {
    static BLOCKS: SharedBlocks = SharedBlocks::new();
    for deadline in [None, Deadline::from_millis(1)] {
        let mut slots = [WaitSlot::default(), WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let host = External(
            SharedMemory::new(&BLOCKS, &mut words, 8, None)
                .unwrap()
                .with_waiters(&queue)
                .unwrap(),
        );
        let mut budget = Budget::new(&Policy::permissive());
        let agent = Agent::join(&host, &mut budget, &queue).unwrap();
        let mut heap = Heap::new();
        let mut buffers = Buffers::new();
        ready(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
        let pending =
            ready(buffers.prepare(&host, &mut budget, Buffer::shared(8, None).unwrap())).unwrap();
        let buffer = ready(heap.publish_buffer(pending.ready(), None, None)).unwrap();
        let ObjectKind::ArrayBuffer(backing) = heap.kind(buffer).unwrap() else {
            unreachable!()
        };
        ready(buffers.bind(&host, &mut budget, backing, SharedId::new(0))).unwrap();
        let mut batch = heap.batch();
        let id = batch
            .create_promise(&host, &mut budget, FreshPromise::Pending, None)
            .unwrap();
        let (_, pair) = Promise::new(id);
        let resolve = batch
            .create_object(
                &host,
                &mut budget,
                ObjectKind::PromiseFunction(Function::Resolve(pair)),
                None,
            )
            .unwrap();
        let wait = Waiter {
            resolve,
            buffer,
            byte_offset: 0,
            deadline,
        };
        let credit = budget.reserve(&host, live::Jobs, 1).unwrap();
        assert_eq!(
            ready(batch.publish_waiter(
                &host,
                credit,
                &buffers,
                wait,
                id,
                Some(SharedWait {
                    agent: &agent,
                    width: 4,
                    expected: 0
                })
            ))
            .unwrap(),
            Admission::Granted(())
        );
        assert!(agent.occupied());

        assert!(matches!(
            heap.prepare_wake(&host, &mut budget, &buffers, id, wait)
                .unwrap()
                .isolated(),
            Err(Fault::InvalidState)
        ));
        let fresh = || buffers.wait_place(&host, backing, 0..4);
        let foreign = Agent::join(&host, &mut budget, &queue).unwrap();
        let token = std::num::NonZeroU32::new(id.index()).unwrap();
        assert_eq!(
            ready(foreign.register(&host, &mut budget, fresh, 0, token, &mut None)).unwrap(),
            Admission::Granted(())
        );
        ready(
            heap.wait_participant(&budget, &agent)
                .unwrap()
                .notify(&host, &mut budget, fresh, 2),
        )
        .unwrap();
        let wake = heap
            .prepare_wake(&host, &mut budget, &buffers, id, wait)
            .unwrap();
        assert!(matches!(
            ready(wake.consume(Some(&foreign), Reason::Notify)),
            Err(Fault::InvalidState)
        ));
        assert!(foreign.occupied());
        let mut empty = Budget::new(&Policy::permissive());
        let mut guard = empty.reserve(&host, live::Jobs, 1).unwrap();
        assert!(matches!(
            heap.prepare_wake(&host, &mut guard, &buffers, id, wait),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.batch()
                .prepare_wake(&host, &mut budget, &buffers, id, wait),
            Err(Fault::InvalidState)
        ));
        let wake = heap
            .prepare_wake(&host, &mut budget, &buffers, id, wait)
            .unwrap();
        drop(wake.consume(Some(&agent), Reason::Notify));
        let wake = heap
            .prepare_wake(&host, &mut budget, &buffers, id, wait)
            .unwrap();
        let timeout = ready(wake.consume(Some(&agent), Reason::Timeout));
        if deadline.is_some() {
            assert_eq!(timeout.unwrap(), None);
        } else {
            assert!(matches!(timeout, Err(Fault::InvalidState)));
        }
        assert!(agent.occupied());
        assert_eq!(budget.used(Resource::Jobs), 1);
        let wake = heap
            .prepare_wake(&host, &mut budget, &buffers, id, wait)
            .unwrap();
        assert_eq!(
            ready(wake.consume(Some(&agent), Reason::Notify)).unwrap(),
            Some(resolve)
        );
        assert!(!agent.occupied());
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert!(matches!(
            heap.prepare_wake(&host, &mut budget, &buffers, id, wait),
            Err(Fault::InvalidState)
        ));
    }
}

/// Successful validation of one store cannot authorize incompatible view bounds
/// in another equally long store. Rejection leaves the original link available.
#[test]
fn reject_foreign_restore_before_link() {
    let (mut tape, checkpoint) = State::new(&Policy::default()).save();
    let (mut input, mut budget) = Decoder::new(
        &Local,
        &mut tape,
        &checkpoint,
        checkpoint.budget().policy(),
        1,
    )
    .unwrap();
    let mut buffers = ready(Buffers::read_snapshot(&Local, &mut budget, &mut input)).unwrap();
    let mut heap = ready(Heap::stage_snapshot(
        &Local,
        &mut budget,
        &mut input,
        |kind| Ok(external(kind)),
    ))
    .unwrap();
    let mut other = Buffers::new();
    let mut owner = Budget::new(&Policy::default());
    for _ in 0..buffers.count() {
        let shape = Buffer::new(0, None).unwrap();
        ready(other.prepare(&Local, &mut owner, shape))
            .unwrap()
            .commit()
            .unwrap();
    }
    validate(&mut input, &heap, &buffers).unwrap();
    assert!(matches!(
        validate(&mut input, &heap, &other),
        Err(SnapshotError::Invalid)
    ));
    assert!(matches!(
        heap.link_restored_buffers(&mut input, &mut other),
        Err(SnapshotError::Invalid)
    ));
    heap.link_restored_buffers(&mut input, &mut buffers)
        .unwrap();
    input.finish().unwrap();
}

/// A copied `DataView` cannot redirect an older view to a later buffer or
/// publish a new live alias on a detached buffer. Refusals preserve restore.
#[test]
fn data_view_keeps_its_original_backing() {
    let mut state = State::new(&Policy::default());
    let earlier = ObjectId::new(2);
    let original = state.heap.kind(earlier).unwrap();
    let later = state.heap.kind(ObjectId::new(4)).unwrap();
    assert!(matches!(
        state
            .heap
            .replace_kind(&Local, &mut state.budget, earlier, later),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        state
            .heap
            .replace_kind(&Local, &mut state.budget, earlier, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        state
            .heap
            .create_object(&Local, &mut state.budget, later, None),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(state.heap.create_buffer_alias(
            &Local,
            &mut state.budget,
            &state.buffers,
            ObjectId::new(3),
            jillclimb_heap::BufferAlias::Data {
                byte_offset: 0,
                byte_length: None
            },
            None,
        )),
        Ok(Err(jillclimb_typed_array::Error::Detached))
    ));
    let other = State::new(&Policy::default());
    assert!(matches!(
        ready(state.heap.create_buffer_alias(
            &Local,
            &mut state.budget,
            &other.buffers,
            ObjectId::new(0),
            jillclimb_heap::BufferAlias::Data {
                byte_offset: 0,
                byte_length: None
            },
            None,
        )),
        Err(Fault::InvalidState)
    ));
    let (tape, checkpoint) = state.save();
    let restored = State::restore(tape, &checkpoint, true).unwrap();
    assert_eq!(restored.heap.kind(earlier).unwrap(), original);
}

/// A copied tracking view would be invalid on a shorter fixed buffer
/// with the same wrapper index. Derive new bounds in the recipient.
#[test]
fn typed_alias_derives_its_live_shape() {
    let source = State::new(&Policy::default());
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let mut buffers = Buffers::new();
    let shape = Buffer::new(1, None).unwrap();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let copied = source.heap.kind(ObjectId::new(1)).unwrap();
    assert!(matches!(
        heap.create_object(&Local, &mut budget, copied, None),
        Err(Fault::InvalidState)
    ));
    let alias = |byte_offset| jillclimb_heap::BufferAlias::Elements {
        element: ElementType::Uint8,
        byte_offset,
        length: None,
    };
    assert!(matches!(
        ready(heap.create_buffer_alias(&Local, &mut budget, &buffers, buffer, alias(2), None)),
        Ok(Err(jillclimb_typed_array::Error::InvalidOffset))
    ));
    let id = ready(heap.create_buffer_alias(&Local, &mut budget, &buffers, buffer, alias(0), None))
        .unwrap()
        .unwrap();
    let state = State {
        heap,
        buffers,
        budget,
    };
    let (tape, checkpoint) = state.save();
    let restored = State::restore(tape, &checkpoint, true).unwrap();
    assert_eq!(id, ObjectId::new(1));
    assert_eq!(
        restored.heap.kind(id).unwrap(),
        state.heap.kind(id).unwrap()
    );
}

/// A fixed peer cannot seal a shrinkable alias or supply its indexed keys.
#[test]
fn fixed_view_on_resizable_buffer_stays_extensible() {
    let policy = Policy::permissive();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    let shape = Buffer::new(8, Some(16)).unwrap();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let alias = || jillclimb_heap::BufferAlias::Elements {
        element: ElementType::Uint8,
        byte_offset: 0,
        length: Some(8),
    };
    let id = ready(heap.create_buffer_alias(&Local, &mut budget, &buffers, buffer, alias(), None))
        .unwrap()
        .unwrap();
    let mut other_heap = Heap::new();
    let mut other_budget = Budget::new(&policy);
    let mut other = Buffers::new();
    let fixed = Buffer::new(8, None).unwrap();
    let prepared = ready(other.prepare(&Local, &mut other_budget, fixed)).unwrap();
    let foreign = ready(other_heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    assert_eq!(foreign, buffer);

    // Supplying the right store still cannot authorize sealing a peer's view.
    let fixed_view = ready(other_heap.create_buffer_alias(
        &Local,
        &mut other_budget,
        &other,
        foreign,
        alias(),
        None,
    ))
    .unwrap()
    .unwrap();
    let before = budget.used(Resource::Fuel);
    let denied = other_heap.prevent_typed_extensions(&Local, &mut budget, fixed_view, &other);
    assert!(other_heap.extensible(fixed_view).unwrap());
    assert_eq!(denied, Err(Fault::InvalidState));
    assert_eq!(budget.used(Resource::Fuel), before);
    assert!(
        other_heap
            .prevent_typed_extensions(&Local, &mut other_budget, fixed_view, &other)
            .unwrap()
    );

    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        heap.prevent_typed_extensions(&Local, &mut budget, id, &other),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(heap.typed_keys(&Local, &mut budget, id, &other)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert!(
        !heap
            .prevent_typed_extensions(&Local, &mut budget, id, &buffers)
            .unwrap()
    );
    assert!(heap.extensible(id).unwrap());
    let ObjectKind::ArrayBuffer(backing) = heap.kind(buffer).unwrap() else {
        unreachable!()
    };
    for (size, keys) in [(4, 0), (16, 8)] {
        ready(buffers.resize(&Local, &mut budget, backing, shape.resized(size).unwrap())).unwrap();
        assert_eq!(
            ready(heap.typed_keys(&Local, &mut budget, id, &buffers))
                .unwrap()
                .0,
            keys
        );
    }
    let state = State {
        heap,
        buffers,
        budget,
    };
    let (tape, checkpoint) = state.save();
    State::restore(tape, &checkpoint, true).unwrap();
}

/// Retiring a moved table cannot separate a funded buffer from its heap
/// wrapper. A checkpoint after the host unwinds restores both identities.
#[test]
fn retiring_a_buffer_table_keeps_snapshot_links() {
    struct Provider;
    struct Slots(Vec<BufferSlot<Vec<u8>>>);

    impl AsRef<[BufferSlot<Vec<u8>>]> for Slots {
        fn as_ref(&self) -> &[BufferSlot<Vec<u8>>] {
            &self.0
        }
    }

    impl AsMut<[BufferSlot<Vec<u8>>]> for Slots {
        fn as_mut(&mut self) -> &mut [BufferSlot<Vec<u8>>] {
            &mut self.0
        }
    }

    impl Drop for Slots {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                assert_ne!(self.0.len(), 1, "retiring host table");
            }
        }
    }

    impl Host for Provider {
        type Error = TryReserveError;

        fn cancelled(&self) -> bool {
            false
        }
    }

    impl HeapHost for Provider {
        type HeapSlots = Vec<HeapSlot>;
        type StringUnits = Vec<u16>;

        async fn heap_slots(&self, n: usize) -> Result<Self::HeapSlots, Self::Error> {
            Local.heap_slots(n).await
        }

        async fn string_units(&self, n: usize) -> Result<Self::StringUnits, Self::Error> {
            Local.string_units(n).await
        }
    }

    impl BufferHost for Provider {
        type BufferBytes = Vec<u8>;
        type BufferSlots = Slots;

        async fn buffer_slots(&self, n: usize) -> Result<Slots, Self::Error> {
            Local.buffer_slots(n).await.map(Slots)
        }

        async fn buffer_bytes(&self, n: usize) -> Result<Vec<u8>, Self::Error> {
            Local.buffer_bytes(n).await
        }
    }

    let mut heap = Heap::new();
    let mut buffers = Buffers::new();
    let mut budget = Budget::new(&Policy::default());
    let shape = Buffer::new(1, None).unwrap();
    let first = ready(buffers.prepare(&Provider, &mut budget, shape)).unwrap();
    ready(heap.publish_buffer(first.ready(), None, None)).unwrap();
    let first = buffers.id_at(0).unwrap();
    buffers.get_mut(&Provider, &mut budget, first).unwrap().1[0] = 7;
    let next = ready(buffers.prepare(&Provider, &mut budget, shape)).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ready(heap.publish_buffer(next.ready(), None, None))
    }));
    result.unwrap_err();
    let fuel = budget.used(Resource::Fuel);
    let mut tape = Tape::default();
    let mut out = Encoder::new(&Provider, &mut tape, &budget, 1).unwrap();
    buffers.write_snapshot(&Provider, &mut out).unwrap();
    heap.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let restored = State::restore(tape, &checkpoint, true).unwrap();
    assert_eq!(restored.budget.used(Resource::Fuel), fuel);
    assert_eq!(restored.buffers.count(), 2);
    assert_eq!(restored.buffers.get(first).unwrap().1, [7]);
    let next = restored.buffers.id_at(1).unwrap();
    assert_eq!(
        restored.heap.kind(ObjectId::new(1)).unwrap(),
        ObjectKind::ArrayBuffer(next)
    );
}

/// Identical layouts from two restores cannot exchange a payer or a table.
#[test]
fn link_only_sections_of_the_receiving_decoder() {
    let (mut tape, checkpoint) = State::new(&Policy::default()).save();
    let mut copy = tape.clone();
    let policy = checkpoint.budget().policy();
    let (mut input, mut budget) = Decoder::new(&Local, &mut tape, &checkpoint, policy, 1).unwrap();
    let (mut peer, mut second) = Decoder::new(&Local, &mut copy, &checkpoint, policy, 1).unwrap();
    let mut buffers = ready(Buffers::read_snapshot(&Local, &mut budget, &mut input)).unwrap();
    let mut other = ready(Buffers::read_snapshot(&Local, &mut second, &mut peer)).unwrap();
    let first = other.id_at(0).unwrap();
    other
        .get_mut(&Local, &mut second, first)
        .unwrap()
        .1
        .fill(37);
    let mut heap = ready(Heap::stage_snapshot(
        &Local,
        &mut budget,
        &mut input,
        |kind| Ok(external(kind)),
    ))
    .unwrap();
    let mut remote = ready(Heap::stage_snapshot(
        &Local,
        &mut second,
        &mut peer,
        |kind| Ok(external(kind)),
    ))
    .unwrap();
    // Equal usage and view bounds do not identify the receiving account.
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        second.used(Resource::MemoryBytes)
    );
    validate(&mut input, &heap, &other).unwrap();
    for refused in [
        heap.link_restored_buffers(&mut input, &mut other),
        heap.link_restored_buffers(&mut peer, &mut buffers),
        remote.link_restored_buffers(&mut input, &mut buffers),
    ] {
        assert!(matches!(refused, Err(SnapshotError::Invalid)));
    }
    // Rejection leaves both links available with their original bytes and accounting.
    heap.link_restored_buffers(&mut input, &mut buffers)
        .unwrap();
    remote.link_restored_buffers(&mut peer, &mut other).unwrap();
    assert_eq!(buffers.get(first).unwrap().1, [17; 4]);
    assert_eq!(other.get(first).unwrap().1, [37; 4]);
    input.reconcile(&budget).unwrap();
    peer.reconcile(&second).unwrap();
    input.finish().unwrap();
    peer.finish().unwrap();
}

/// Foreign bytes must not become the backing storage of restored aliases.
#[test]
fn saved_buffers_keep_their_payer() {
    let policy = Policy::default();
    let target = State::new(&policy);
    let mut other = State::new(&policy);
    let ObjectKind::ArrayBuffer(id) = other.heap.kind(ObjectId::new(0)).unwrap() else {
        unreachable!()
    };
    other
        .buffers
        .get_mut(&Local, &mut other.budget, id)
        .unwrap()
        .1
        .fill(37);
    let mut tape = Tape::default();
    let mut out = Encoder::new(&Local, &mut tape, &target.budget, 1).unwrap();
    assert!(matches!(
        other.buffers.write_snapshot(&Local, &mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    target.buffers.write_snapshot(&Local, &mut out).unwrap();
    target.heap.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let restored = State::restore(tape, &checkpoint, true).unwrap();
    let ObjectKind::ArrayBuffer(id) = restored.heap.kind(ObjectId::new(0)).unwrap() else {
        unreachable!()
    };
    assert_eq!(restored.buffers.get(id).unwrap().1, [17; 4]);
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        assert_eq!(restored.budget.used(resource), target.budget.used(resource));
    }
}
