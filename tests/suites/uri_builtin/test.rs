#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, UriMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::Partial;
use jillclimb_uri_builtin::{begin, call, resume};
use jillclimb_value::{PropertyKey, Value};

#[derive(Clone, Copy)]
enum Change {
    Replace(u16),
    Redirect(u16),
    Cancel,
}

struct ChangingHost {
    change: Change,
    armed: AtomicBool,
    cancelled: AtomicBool,
}

impl Host for &ChangingHost {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl<'a> HeapHost for &'a ChangingHost {
    type HeapSlots = <Local as HeapHost>::HeapSlots;
    type StringUnits = Units<'a>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Ok(Units {
            host: self,
            original: Local.string_units(count).await?,
            alternate: Local.string_units(count).await?,
            saved: None,
        })
    }
}

struct Units<'a> {
    host: &'a ChangingHost,
    original: Vec<u16>,
    alternate: Vec<u16>,
    saved: Option<u16>,
}

impl AsRef<[u16]> for Units<'_> {
    fn as_ref(&self) -> &[u16] {
        if self.saved.is_some() && self.host.armed.load(Relaxed) {
            return &self.alternate;
        }
        &self.original
    }
}

impl AsMut<[u16]> for Units<'_> {
    fn as_mut(&mut self) -> &mut [u16] {
        if let Some(unit) = self.saved.take() {
            self.original[1] = unit;
        }
        if self.host.armed.swap(false, Relaxed) {
            assert_eq!(&self.original[..2], &b"A?".map(u16::from));
            match self.host.change {
                Change::Replace(unit) => {
                    // Encoding must recheck size even at the admitted address.
                    self.alternate.copy_from_slice(&self.original);
                    self.saved = Some(std::mem::replace(&mut self.original[1], unit));
                }
                Change::Redirect(unit) => {
                    self.alternate.copy_from_slice(&self.original);
                    self.alternate[1] = unit;
                    return &mut self.alternate;
                }
                Change::Cancel => self.host.cancelled.store(true, Relaxed),
            }
        }
        &mut self.original
    }
}

fn frame(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Null,
        new_target: None,
        args,
    }
}

fn string(heap: &mut Heap<Local>, budget: &mut Budget, text: &[u16]) -> Value {
    ready(heap.reserve(&Local, budget, 1, text.len())).unwrap();
    Value::String(heap.intern(&Local, budget, text).unwrap())
}

/// Ignore the receiver and extra arguments. The default is the primitive
/// undefined, and numeric spellings use ECMAScript decimal notation.
#[test]
fn argument_conversion() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    for (args, method, expected) in [
        (&[][..], UriMethod::DecodeUri, "undefined"),
        (
            &[Value::Number(1e21)],
            UriMethod::EncodeUriComponent,
            "1e%2B21",
        ),
        (
            &[Value::Null, Value::Boolean(true)],
            UriMethod::Unescape,
            "null",
        ),
    ] {
        let result = ready(call(&Local, &mut budget, &mut heap, method, frame(args))).unwrap();
        let BuiltinStep::Return(Value::String(id)) = result else {
            panic!("expected text, got {result:?}")
        };
        assert!(
            heap.string(id)
                .unwrap()
                .iter()
                .copied()
                .eq(expected.encode_utf16())
        );
    }
}

/// Malformed inputs and symbol conversion return different guest errors.
/// Neither error requires allocating a result buffer.
#[test]
fn guest_errors() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let surrogate = string(&mut heap, &mut budget, &[65, 0xd800]);
    let malformed = string(&mut heap, &mut budget, &[65, 37]);
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    let bytes = budget.used(Resource::MemoryBytes);
    for (value, method, error) in [
        (surrogate, UriMethod::EncodeUri, ErrorKind::Uri),
        (malformed, UriMethod::DecodeUriComponent, ErrorKind::Uri),
        (symbol, UriMethod::Escape, ErrorKind::Type),
    ] {
        let result = ready(call(
            &Local,
            &mut budget,
            &mut heap,
            method,
            frame(&[value]),
        ))
        .unwrap();
        assert_eq!(result, BuiltinStep::Error(error));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// The original operation survives a guest hook. Conversion receives
/// the string hint and a guest throw takes precedence over URI decoding.
#[test]
fn guest_conversion() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(heap.reserve(&Local, &mut budget, roots + 8, 64)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let symbol = heap
        .create_well_known(&Local, &mut budget, WellKnownSymbol::ToPrimitive)
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let function = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));
    let hook = heap
        .create_object(&Local, &mut budget, function, None)
        .unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            object,
            PropertyKey::Symbol(symbol),
            Partial::value(Value::Object(hook)),
        )
        .unwrap()
    );
    let encoded = string(&mut heap, &mut budget, &b"%2f".map(u16::from));
    let slash = string(&mut heap, &mut budget, &[47]);
    let invalid = string(&mut heap, &mut budget, &[37]);
    let input = [Value::Object(object)];
    for (method, result, expected) in [
        (
            UriMethod::DecodeUri,
            Ok(encoded),
            BuiltinStep::Return(encoded),
        ),
        (
            UriMethod::DecodeUriComponent,
            Ok(encoded),
            BuiltinStep::Return(slash),
        ),
        (
            UriMethod::DecodeUri,
            Ok(invalid),
            BuiltinStep::Error(ErrorKind::Uri),
        ),
        (
            UriMethod::EncodeUri,
            Ok(Value::Symbol(symbol)),
            BuiltinStep::Error(ErrorKind::Type),
        ),
        (
            UriMethod::DecodeUri,
            Err(invalid),
            BuiltinStep::Throw(invalid),
        ),
    ] {
        let step = ready(begin(&Local, &mut budget, &mut heap, method, frame(&input))).unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        } = step
        else {
            panic!("expected callback")
        };
        assert_eq!(callee, hook);
        assert_eq!(receiver, Value::Object(object));
        let [Value::String(hint)] = args.as_ref() else {
            panic!("expected one hint")
        };
        assert_eq!(heap.string(*hint).unwrap(), &b"string".map(u16::from));
        let step = ready(resume(&Local, &mut budget, &mut heap, next, result)).unwrap();
        let CallStep::Complete(result) = step else {
            panic!("expected completion")
        };
        assert_eq!(result, expected);
    }
}

/// All six globals request the realm's original integer formatter.
/// Minus signs and decimal digits survive every transformation unchanged.
#[test]
fn integer_inputs() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let formatter = heap.intrinsic(Intrinsic::BigIntToString).unwrap();
    let decimal = string(&mut heap, &mut budget, &b"-9007199254740993".map(u16::from));
    let input = [Value::BigInt(
        jillclimb_value::BigIntSpace::fresh().unwrap().id(1),
    )];
    for method in [
        UriMethod::EncodeUri,
        UriMethod::EncodeUriComponent,
        UriMethod::DecodeUri,
        UriMethod::DecodeUriComponent,
        UriMethod::Escape,
        UriMethod::Unescape,
    ] {
        let step = ready(begin(&Local, &mut budget, &mut heap, method, frame(&input))).unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        } = step
        else {
            panic!("expected integer formatter")
        };
        assert_eq!(callee, formatter);
        assert_eq!([receiver], input);
        assert!(args.as_ref().is_empty());
        let step = ready(resume(&Local, &mut budget, &mut heap, next, Ok(decimal))).unwrap();
        assert!(matches!(step, CallStep::Complete(BuiltinStep::Return(text)) if text == decimal));
    }
}

/// Every fuel cutoff, including in the writer and interning steps,
/// must leave the transformed string unpublished.
#[test]
fn fuel_cutoffs() {
    let mut policy = Policy::permissive();
    let mut first = Budget::new(&policy);
    let mut heap = Heap::new();
    let input = string(&mut heap, &mut first, &[0xd800, 0xdc00]);
    let start = first.used(Resource::Fuel);
    let result = ready(call(
        &Local,
        &mut first,
        &mut heap,
        UriMethod::EncodeUri,
        frame(&[input]),
    ))
    .unwrap();
    let BuiltinStep::Return(Value::String(output)) = result else {
        panic!("expected URI")
    };
    let expected = heap.string(output).unwrap();
    assert!(expected.iter().copied().eq("%F0%90%80%80".encode_utf16()));
    let exact = first.used(Resource::Fuel);
    for fuel in start..=exact {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let input = string(&mut heap, &mut budget, &[0xd800, 0xdc00]);
        let result = ready(call(
            &Local,
            &mut budget,
            &mut heap,
            UriMethod::EncodeUri,
            frame(&[input]),
        ));
        if fuel == exact {
            assert_eq!(result.unwrap(), BuiltinStep::Return(Value::String(output)));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert!(matches!(heap.string(output), Err(Fault::InvalidState)));
        }
    }
}

/// Reject a shorter, longer or malformed second encoding after sizing.
/// Cancellation while obtaining the output window must also prevent publication.
#[test]
fn recheck_output_after_view_changes() {
    let initial = b"A?".map(u16::from);
    let encoded = b"A%3F".map(u16::from);
    for policy in [Policy::default(), Policy::permissive()] {
        for (change, expected) in [
            // Reject a different backing even if the encoded length fits.
            (Change::Redirect(u16::from(b'#')), Fault::InvalidState),
            (Change::Redirect(0xf1), Fault::InvalidState),
            (Change::Replace(u16::from(b'B')), Fault::InvalidState),
            (Change::Replace(0xf1), Fault::Capacity),
            (Change::Replace(0xd800), Fault::InvalidState),
            (Change::Cancel, Fault::Cancelled),
        ] {
            let host = &ChangingHost {
                change,
                armed: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
            };
            let mut heap = Heap::new();
            let mut budget = Budget::new(&policy);
            ready(heap.reserve(&host, &mut budget, 2, initial.len() + encoded.len())).unwrap();
            let text = heap.intern(&host, &mut budget, &initial).unwrap();
            let args = [Value::String(text)];
            let method = UriMethod::EncodeUriComponent;
            let before = heap.slot_count().unwrap();
            let memory = budget.used(Resource::MemoryBytes);
            let fuel = budget.used(Resource::Fuel);
            host.armed.store(true, Relaxed);
            let error =
                ready(call(&host, &mut budget, &mut heap, method, frame(&args))).unwrap_err();
            assert_eq!(error, expected);
            assert!(!host.armed.load(Relaxed));
            assert!(budget.used(Resource::Fuel) > fuel);
            if let Change::Replace(unit) = change {
                // The old spelling from a different address cannot repair the view.
                host.armed.store(true, Relaxed);
                assert!(matches!(heap.string(text), Err(Fault::InvalidState)));
                host.armed.store(false, Relaxed);
                assert_eq!(heap.string(text).unwrap()[1], unit);
                // Another writable loan restores the host edit without publishing text.
                assert!(matches!(
                    heap.write_string(&host, &mut budget, None, 0, |_, _, _| Err(
                        Fault::Unsupported
                    )),
                    Err(Fault::Unsupported)
                ));
            }
            assert_eq!(heap.string(text).unwrap(), initial);
            assert_eq!(heap.slot_count().unwrap(), before);
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            if matches!(change, Change::Cancel) {
                host.cancelled.store(false, Relaxed);
                assert_eq!(budget.check(&host), Err(Fault::Cancelled));
                let mut retry = Budget::new(&policy);
                // Copies have their own live storage charge. Matching the
                // cancelled meter's totals alone cannot transfer ownership.
                heap = ready(heap.duplicate(&host, retry.host_setup().budget())).unwrap();
                assert_eq!(retry.used(Resource::MemoryBytes), memory);
                for &resource in Resource::ALL {
                    if resource != Resource::MemoryBytes {
                        retry
                            .charge(&host, resource, budget.used(resource))
                            .unwrap();
                    }
                    assert_eq!(retry.used(resource), budget.used(resource));
                }
                budget = retry;
            }
            assert_eq!(heap.find(&host, &mut budget, &encoded).unwrap(), None);
            let result = ready(call(&host, &mut budget, &mut heap, method, frame(&args))).unwrap();
            let BuiltinStep::Return(Value::String(output)) = result else {
                panic!("expected encoded text")
            };
            assert_eq!(heap.string(output).unwrap(), encoded);
            assert_eq!(heap.string(text).unwrap(), initial);
        }
    }
}

/// An unchanged string or a single UTF-16 unit needs no spare heap
/// capacity. Even at the memory boundary every escape must be validated.
#[test]
fn full_heap() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        for (method, input, output) in [
            (UriMethod::EncodeUri, ";?:#", Some(";?:#")),
            (UriMethod::EncodeUriComponent, "a-Z", Some("a-Z")),
            (UriMethod::DecodeUri, "%2f%3F", Some("%2f%3F")),
            (UriMethod::DecodeUriComponent, "é🌱", Some("é🌱")),
            (UriMethod::Escape, "@./", Some("@./")),
            (UriMethod::Unescape, "%u00gF", Some("%u00gF")),
            (UriMethod::DecodeUri, "%C3%A9", Some("é")),
            (UriMethod::DecodeUriComponent, "%2f", Some("/")),
            (UriMethod::Unescape, "%uF900", Some("\u{f900}")),
            (UriMethod::DecodeUri, "%2f%3F%", None),
            (UriMethod::DecodeUriComponent, "%2f%ff", None),
        ] {
            let units: Vec<_> = input.encode_utf16().collect();
            let bytes = size_of::<jillclimb_heap::HeapSlot>() + size_of_val(units.as_slice());
            policy.set(Resource::MemoryBytes, Limit::Finite(bytes));
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            let arg = string(&mut heap, &mut budget, &units);
            let result =
                ready(call(&Local, &mut budget, &mut heap, method, frame(&[arg]))).unwrap();
            if let Some(expected) = output {
                let BuiltinStep::Return(Value::String(id)) = result else {
                    panic!("unexpected {result:?}");
                };
                assert!(
                    heap.string(id)
                        .unwrap()
                        .iter()
                        .copied()
                        .eq(expected.encode_utf16())
                );
            } else {
                assert_eq!(result, BuiltinStep::Error(ErrorKind::Uri));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        }
    }
}

/// Direct calls cannot invoke guest conversion. Even resumable calls
/// must reject a callable of the wrong kind in the integer formatter slot.
#[test]
fn formatter_admission() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 1, 0)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let kind = ObjectKind::Builtin(Builtin::Object(ObjectMethod::Constructor));
        let other = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        heap.install_intrinsic(Intrinsic::BigIntToString, other)
            .unwrap();
        let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
        let method = UriMethod::DecodeUri;
        let slots = heap.slot_count().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        for value in [integer, Value::Object(other)] {
            let input = [value];
            let mut args = frame(&input);
            assert!(matches!(
                ready(call(&Local, &mut budget, &mut heap, method, args)),
                Err(Fault::Unsupported)
            ));
            args.new_target = Some(other);
            assert_eq!(
                ready(call(&Local, &mut budget, &mut heap, method, args)).unwrap(),
                BuiltinStep::Error(ErrorKind::Type)
            );
        }
        assert!(matches!(
            ready(begin(
                &Local,
                &mut budget,
                &mut heap,
                method,
                frame(&[integer])
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}
