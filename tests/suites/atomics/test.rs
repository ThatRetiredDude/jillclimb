#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::{Arc, Mutex};

use jillclimb_atomics::{Array, Mode, Modify};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_binary::ElementType as Element;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::{BufferHost, BufferId, BufferSlot, Buffers};
use jillclimb_call::ErrorKind;
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_typed_array::{Buffer, TypedArray};
use jillclimb_value::{BigIntId, ObjectId, Value};
use jillclimb_view_access::Views;

#[derive(Default)]
struct TestHost(Arc<Mutex<Option<Injection>>>);

impl Host for TestHost {
    type Error = <Local as Host>::Error;
    fn cancelled(&self) -> bool {
        matches!(*self.0.lock().unwrap(), Some(Injection::Cancelled))
    }
}

impl BigIntHost for TestHost {
    type BigIntBuffer = Vec<u32>;
    async fn bigint_buffer(&self, count: usize) -> Result<Self::BigIntBuffer, Self::Error> {
        Local.bigint_buffer(count).await
    }
}

impl HeapHost for TestHost {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

impl BufferHost for TestHost {
    type BufferSlots = Vec<BufferSlot<Block>>;
    type BufferBytes = Block;

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Self::Error> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(count)?;
        slots.resize_with(count, BufferSlot::default);
        Ok(slots)
    }

    async fn buffer_bytes(&self, count: usize) -> Result<Block, Self::Error> {
        Ok(Block(Local.buffer_bytes(count).await?, Arc::clone(&self.0)))
    }
}

struct Block(Vec<u8>, Arc<Mutex<Option<Injection>>>);

impl AsRef<[u8]> for Block {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl AsMut<[u8]> for Block {
    fn as_mut(&mut self) -> &mut [u8] {
        let mut action = self.1.lock().unwrap();
        match *action {
            Some(Injection::Short) => return &mut [],
            Some(Injection::CancelOnWrite) => *action = Some(Injection::Cancelled),
            None | Some(Injection::Cancelled) => {}
        }
        &mut self.0
    }
}

#[derive(Clone, Copy)]
enum Injection {
    Short,
    CancelOnWrite,
    Cancelled,
}

fn fixture(
    shape: Buffer,
    policy: &Policy,
    run: impl FnOnce(&mut Views<'_, TestHost>, ObjectId, BufferId),
) {
    let mut v = Views {
        host: &TestHost::default(),
        budget: &mut Budget::new(policy),
        heap: &mut Heap::new(),
        buffers: &mut Buffers::new(),
        integers: &mut BigInts::new(),
    };
    ready(v.heap.reserve(v.host, v.budget, 32, 64)).unwrap();
    let id = ready(v.buffers.prepare(v.host, v.budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    let object = v
        .heap
        .create_object(v.host, v.budget, ObjectKind::ArrayBuffer(id), None)
        .unwrap();
    run(&mut v, object, id);
}

fn view(
    v: &mut Views<'_, TestHost>,
    buffer: ObjectId,
    element: Element,
    offset: usize,
    length: Option<usize>,
) -> Value {
    let shape = v.inputs().buffer(Value::Object(buffer)).unwrap().shape;
    let view = TypedArray::new(element, shape, offset, length).unwrap();
    Value::Object(
        v.heap
            .create_object(
                v.host,
                v.budget,
                ObjectKind::TypedArray { buffer, view },
                None,
            )
            .unwrap(),
    )
}

/// Only integer views admit atomic operations. Only signed words
/// and signed double words admit wait and notify.
#[test]
fn integer_brands() {
    fixture(
        Buffer::shared(16, None).unwrap(),
        &Policy::default(),
        |v, buffer, _| {
            for element in [
                Element::Int8,
                Element::Uint8,
                Element::Int16,
                Element::Uint16,
                Element::Int32,
                Element::Uint32,
                Element::BigInt64,
                Element::BigUint64,
                Element::Uint8Clamped,
                Element::Float16,
                Element::Float32,
                Element::Float64,
            ] {
                let value = view(v, buffer, element, 0, None);
                for mode in [Mode::Read, Mode::Write, Mode::Waitable] {
                    let allowed = if mode == Mode::Waitable {
                        matches!(element, Element::Int32 | Element::BigInt64)
                    } else {
                        !matches!(
                            element,
                            Element::Uint8Clamped
                                | Element::Float16
                                | Element::Float32
                                | Element::Float64
                        )
                    };
                    match Array::validate(v, value, mode) {
                        Ok(array) => assert!(allowed && array.shared()),
                        Err(Failure::Guest(ErrorKind::Type)) => assert!(!allowed),
                        other => panic!("{other:?}"),
                    }
                }
            }
        },
    );
}

/// Store returns the integer before narrowing, including huge and
/// infinite numbers. Signed zero and NaN convert to positive zero.
#[test]
fn full_store_result() {
    fixture(
        Buffer::new(3, None).unwrap(),
        &Policy::default(),
        |v, buffer, id| {
            let array = view(v, buffer, Element::Uint8, 1, Some(1));
            let slot = Array::validate(v, array, Mode::Write)
                .unwrap()
                .at(0)
                .unwrap();
            for (input, result, byte) in [
                (257.5, 257.0_f64, 1),
                (-257.99, -257.0, 255),
                (1e25, 1e25, 0),
                (-0.5, 0.0, 0),
                (-0.0, 0.0, 0),
                (f64::NAN, 0.0, 0),
                (f64::INFINITY, f64::INFINITY, 0),
            ] {
                let Value::Number(value) = ready(slot.store(v, Value::Number(input))).unwrap()
                else {
                    panic!()
                };
                assert_eq!(value.to_bits(), result.to_bits());
                assert_eq!(v.buffers.get(id).unwrap().1, [0, byte, 0]);
            }
        },
    );
}

/// Compare-exchange narrows the expected operand. Read-modify-write
/// returns the signed old value even when the update wraps.
#[test]
fn number_mutations() {
    fixture(
        Buffer::new(4, None).unwrap(),
        &Policy::default(),
        |v, buffer, _| {
            let array = view(v, buffer, Element::Int16, 0, None);
            let slot = Array::validate(v, array, Mode::Write)
                .unwrap()
                .at(1)
                .unwrap();
            let expected = slot.operand(v, Value::Number(98304.0)).unwrap();
            for (action, old) in [
                (Modify::Sub(1), 0.0),
                (Modify::Add(32769), -1.0),
                (
                    Modify::CompareExchange {
                        expected: 0,
                        replacement: 0,
                    },
                    -32768.0,
                ),
                (
                    Modify::CompareExchange {
                        expected,
                        replacement: 15,
                    },
                    -32768.0,
                ),
                (Modify::And(3), 15.0),
                (Modify::Or(16), 3.0),
                (Modify::Xor(255), 19.0),
                (Modify::Exchange(7), 236.0),
                (Modify::Load, 7.0),
            ] {
                assert_eq!(ready(slot.modify(v, action)).unwrap(), Value::Number(old));
            }
        },
    );
}

/// A wide `BigInt` survives as the store result. Signed and unsigned aliases
/// observe one bit pattern and addition wraps modulo 2^64.
#[test]
fn bigint_aliases() {
    fixture(
        Buffer::shared(8, None).unwrap(),
        &Policy::default(),
        |v, buffer, id| {
            let signed = view(v, buffer, Element::BigInt64, 0, None);
            let unsigned = view(v, buffer, Element::BigUint64, 0, None);
            let signed = Array::validate(v, signed, Mode::Waitable)
                .unwrap()
                .at(0)
                .unwrap();
            let unsigned = Array::validate(v, unsigned, Mode::Write)
                .unwrap()
                .at(0)
                .unwrap();
            let string = v
                .heap
                .intern_str(v.host, v.budget, "36893488147419103231")
                .unwrap();
            let Value::BigInt(value) = ready(signed.store(v, Value::String(string))).unwrap()
            else {
                panic!()
            };
            assert_eq!(
                v.integers.get(value).unwrap().limbs(),
                [u32::MAX, u32::MAX, 1]
            );
            assert_eq!(v.buffers.get(id).unwrap().1, [255; 8]);
            let Value::BigInt(old) = ready(signed.modify(v, Modify::Load)).unwrap() else {
                panic!()
            };
            assert!(v.integers.get(old).unwrap().negative());
            let Value::BigInt(old) = ready(unsigned.modify(v, Modify::Add(1))).unwrap() else {
                panic!()
            };
            assert!(!v.integers.get(old).unwrap().negative());
            assert_eq!(v.integers.bits64(old).unwrap(), u64::MAX);
            assert_eq!(v.buffers.get(id).unwrap().1, [0; 8]);
        },
    );
}

/// Growth does not validate an initially absent index. Shrinking a
/// tracking view can lose a single element while a fixed view becomes invalid.
#[test]
fn late_revalidation() {
    let shape = Buffer::new(12, Some(20)).unwrap();
    fixture(shape, &Policy::default(), |v, buffer, id| {
        let tracking = view(v, buffer, Element::Int32, 4, None);
        let fixed = view(v, buffer, Element::Int32, 4, Some(2));
        let witness = Array::validate(v, tracking, Mode::Write).unwrap();
        let slot = witness.at(1).unwrap();
        let fixed = Array::validate(v, fixed, Mode::Write)
            .unwrap()
            .at(1)
            .unwrap();
        ready(
            v.buffers
                .resize(v.host, v.budget, id, shape.resized(20).unwrap()),
        )
        .unwrap();
        assert!(witness.at(2).is_none());
        ready(
            v.buffers
                .resize(v.host, v.budget, id, shape.resized(11).unwrap()),
        )
        .unwrap();
        assert!(matches!(
            ready(slot.modify(v, Modify::Load)),
            Err(Failure::Guest(ErrorKind::Range))
        ));
        assert!(matches!(
            ready(fixed.modify(v, Modify::Load)),
            Err(Failure::Guest(ErrorKind::Type))
        ));
        assert_eq!(
            ready(witness.at(0).unwrap().modify(v, Modify::Exchange(9))).unwrap(),
            Value::Number(0.0)
        );
        v.buffers.detach(v.host, v.budget, id).unwrap();
        assert!(matches!(
            ready(slot.store(v, Value::Number(3.0))),
            Err(Failure::Guest(ErrorKind::Type))
        ));
    });
}

/// Refusing the storage needed for an atomic `BigInt` result leaves
/// the original bytes and memory charge intact in both presets.
#[test]
fn result_storage_is_atomic() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::HostOperations, Limit::Finite(1));
        fixture(Buffer::new(8, None).unwrap(), &policy, |v, buffer, id| {
            let array = view(v, buffer, Element::BigInt64, 0, None);
            let slot = Array::validate(v, array, Mode::Write)
                .unwrap()
                .at(0)
                .unwrap();
            v.buffers.get_mut(id).unwrap().1.fill(255);
            let memory = v.budget.used(Resource::MemoryBytes);
            v.budget
                .charge(v.host, Resource::HostOperations, 1)
                .unwrap();
            let result = ready(slot.modify(v, Modify::Exchange(0)));
            assert!(matches!(
                result,
                Err(Failure::Fault(Fault::Exhausted(Resource::HostOperations)))
            ));
            assert_eq!(v.budget.used(Resource::MemoryBytes), memory);
            assert_eq!(v.buffers.get(id).unwrap().1, [255; 8]);
        });
    }
}

/// When value conversion shrinks the view, a malformed integer still
/// takes precedence. A valid string must not leave an unreachable integer.
#[test]
fn rejected_store_does_not_intern() {
    let shape = Buffer::new(16, Some(24)).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        fixture(shape, &policy, |v, buffer, id| {
            let array = view(v, buffer, Element::BigInt64, 0, None);
            let slot = Array::validate(v, array, Mode::Write)
                .unwrap()
                .at(1)
                .unwrap();
            let input = v
                .heap
                .intern_str(v.host, v.budget, "18446744073709551616")
                .unwrap();
            let invalid = v
                .heap
                .intern_str(v.host, v.budget, "18446744073709551616n")
                .unwrap();
            ready(
                v.buffers
                    .resize(v.host, v.budget, id, shape.resized(8).unwrap()),
            )
            .unwrap();
            let before = v.budget.used(Resource::MemoryBytes);
            for (value, expected) in [
                (Value::String(invalid), ErrorKind::Syntax),
                (Value::String(input), ErrorKind::Range),
                (Value::Boolean(true), ErrorKind::Range),
            ] {
                let result = ready(slot.store(v, value));
                assert!(matches!(result, Err(Failure::Guest(kind)) if kind == expected));
                assert_eq!(v.budget.used(Resource::MemoryBytes), before);
                assert_eq!(v.buffers.get(id).unwrap().1, [0; 8]);
            }
        });
    }
}

/// Capacity faults or cancellation when the final destination is acquired
/// roll back both fresh integer IDs and writes through all aliases.
#[test]
fn interrupted_destination() {
    for policy in [Policy::default(), Policy::permissive()] {
        for injection in [Injection::Short, Injection::CancelOnWrite] {
            for operation in 0..3 {
                fixture(Buffer::new(8, None).unwrap(), &policy, |v, buffer, id| {
                    let array = view(v, buffer, Element::BigInt64, 0, None);
                    let slot = Array::validate(v, array, Mode::Write)
                        .unwrap()
                        .at(0)
                        .unwrap();
                    let string = v
                        .heap
                        .intern_str(v.host, v.budget, "36893488147419103232")
                        .unwrap();
                    v.buffers.get_mut(id).unwrap().1.fill(255);
                    let before = v.budget.used(Resource::MemoryBytes);
                    *v.host.0.lock().unwrap() = Some(injection);
                    let result = match operation {
                        0 => ready(slot.store(v, Value::String(string))),
                        1 => ready(slot.store(v, Value::Boolean(true))),
                        _ => ready(slot.modify(v, Modify::Exchange(0))),
                    };
                    assert!(matches!(
                        (injection, result),
                        (Injection::Short, Err(Failure::Fault(Fault::Capacity)))
                            | (
                                Injection::CancelOnWrite,
                                Err(Failure::Fault(Fault::Cancelled))
                            )
                    ));
                    assert_eq!(v.budget.used(Resource::MemoryBytes), before);
                    assert_eq!(v.budget.used(Resource::HostOperations), 0);
                    assert!(!v.integers.contains(BigIntId::new(1)));
                    assert_eq!(v.buffers.get(id).unwrap().1, [255; 8]);
                });
            }
        }
    }
}

/// An immutable buffer supports loads. Write validation never exposes
/// an index witness, even when the proposed replacement is unchanged.
#[test]
fn immutable_atomic_access() {
    for policy in [Policy::default(), Policy::permissive()] {
        fixture(Buffer::immutable(8).unwrap(), &policy, |v, buffer, _| {
            let array = view(v, buffer, Element::Int32, 0, None);
            let read = Array::validate(v, array, Mode::Read).unwrap();
            let slot = read.at(0).unwrap();
            assert_eq!(
                ready(slot.modify(v, Modify::Load)).unwrap(),
                Value::Number(0.0)
            );
            assert!(matches!(
                Array::validate(v, array, Mode::Write),
                Err(Failure::Guest(ErrorKind::Type))
            ));
            assert!(!Array::validate(v, array, Mode::Waitable).unwrap().shared());
        });
    }
}
