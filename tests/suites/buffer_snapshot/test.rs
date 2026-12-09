#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{TryReserveError, VecDeque};
use std::convert::Infallible;

use jillclimb_binary::ElementType;
use jillclimb_buffer_snapshot::{external, validate};
use jillclimb_buffers::{
    BindError, BufferHost, BufferId, BufferSlot, Buffers, SharedId, SharedMemory, SharedToken,
};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_jobs::{Deadline, Function, Promise, Waiter};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_snapshot::{Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_typed_array::{Buffer, DataView, TypedArray};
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

struct State {
    heap: Heap<Local>,
    buffers: Buffers<Local>,
    budget: Budget,
}

impl State {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 5, 0)).unwrap();
        let mut buffers = Buffers::new();
        let shape = Buffer::new(8, Some(16)).unwrap();
        let first = ready(buffers.prepare(&Local, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        let buffer = heap
            .create_object(&Local, &mut budget, ObjectKind::ArrayBuffer(first), None)
            .unwrap();
        let view = TypedArray::new(ElementType::Uint16, shape, 2, None).unwrap();
        heap.create_object(
            &Local,
            &mut budget,
            ObjectKind::TypedArray { buffer, view },
            None,
        )
        .unwrap();
        let view = DataView::new(shape, 2, Some(5)).unwrap();
        heap.create_object(
            &Local,
            &mut budget,
            ObjectKind::DataView { buffer, view },
            None,
        )
        .unwrap();
        buffers.get_mut(first).unwrap().1.fill(17);
        ready(buffers.resize(&Local, &mut budget, first, shape.resized(4).unwrap())).unwrap();
        let shape = Buffer::new(4, None).unwrap();
        let second = ready(buffers.prepare(&Local, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        let buffer = heap
            .create_object(&Local, &mut budget, ObjectKind::ArrayBuffer(second), None)
            .unwrap();
        let view = DataView::new(shape, 4, None).unwrap();
        heap.create_object(
            &Local,
            &mut budget,
            ObjectKind::DataView { buffer, view },
            None,
        )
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
        let buffers = ready(Buffers::read_snapshot(&Local, &mut budget, &mut input))?;
        let heap = if linked {
            ready(Heap::stage_snapshot(
                &Local,
                &mut budget,
                &mut input,
                |kind| Ok(external(kind)),
            ))?
        } else {
            ready(Heap::read_snapshot(&Local, &mut budget, &mut input))?
        };
        validate(&mut input, &heap, &buffers)?;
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
            assert!(state.buffers.get(BufferId::new(1)).unwrap().0.is_detached());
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

/// A restored wait must own its resolving function and name a live,
/// four-byte-aligned word in an earlier shared buffer.
#[test]
fn wait_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut state = State::new(&policy);
        let shape = Buffer::shared(10, Some(16)).unwrap();
        let backing = ready(state.buffers.prepare(&Local, &mut state.budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        ready(state.heap.reserve(&Local, &mut state.budget, 4, 0)).unwrap();
        let mut create = |kind| {
            state
                .heap
                .create_object(&Local, &mut state.budget, kind, None)
                .unwrap()
        };
        let buffer = create(ObjectKind::ArrayBuffer(backing));
        let id = create(ObjectKind::Ordinary);
        let pair = Promise::new(id).1;
        let resolve = create(ObjectKind::PromiseFunction(Function::Resolve(pair)));
        let reject = create(ObjectKind::PromiseFunction(Function::Reject(pair)));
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
            let promise = Promise::waiting(id, value).unwrap();
            state
                .heap
                .set_kind(id, ObjectKind::Promise(promise))
                .unwrap();
            let (mut tape, checkpoint) = state.save();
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
        assert_eq!(Local.escrow_shared(SharedId::new(id)).unwrap(), None);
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
    let id = BufferId::new(0);
    assert!(matches!(
        buffers.shape(&Local, id),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(buffers.get(id), Err(Fault::InvalidState)));
    assert!(matches!(buffers.get_mut(id), Err(Fault::InvalidState)));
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
    let mut create = |kind| heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let buffer = create(ObjectKind::ArrayBuffer(id));
    let promise = create(ObjectKind::Ordinary);
    let resolve = create(ObjectKind::PromiseFunction(Function::Resolve(
        Promise::new(promise).1,
    )));
    assert_eq!(validate(&mut input, &heap, &buffers).unwrap(), 0);
    let wait = Waiter {
        buffer,
        byte_offset: 0,
        resolve,
        deadline: None,
    };
    heap.set_kind(
        promise,
        ObjectKind::Promise(Promise::waiting(promise, wait).unwrap()),
    )
    .unwrap();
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
