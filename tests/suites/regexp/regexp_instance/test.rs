#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_regexp_host::{PatternHost, PatternSlot};
use jillclimb_regexp_instance::{PatternSource, Resume, begin, reset, resume};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 36, 128)).unwrap();
        Self { heap, budget }
    }

    fn object(&mut self, kind: ObjectKind) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap()
    }

    fn text(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn getter(&mut self, id: ObjectId, key: PropertyKey) -> ObjectId {
        let fun = self.object(ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf)));
        let desc = Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Accessor {
                get: Some(fun),
                set: None,
            },
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc.into())
                .unwrap()
        );
        fun
    }

    fn named(&mut self, id: ObjectId, name: &str) -> ObjectId {
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        self.getter(id, key)
    }

    fn start(&mut self, args: &[Value], new_target: Option<ObjectId>) -> CallStep<Resume> {
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            RegExpMethod::Constructor,
            Call {
                receiver: Value::Undefined,
                args,
                new_target,
            },
        ))
        .unwrap()
    }

    fn send(&mut self, state: Resume, value: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            value,
        ))
        .unwrap()
    }
}

struct Resize(usize);

impl jillclimb_policy::Cancellation for Resize {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl PatternHost for Resize {
    type Error = std::convert::Infallible;
    type PatternBuffer = Scratch;

    async fn regexp_pattern(&self, slots: usize) -> Result<Scratch, Self::Error> {
        Ok(Scratch {
            data: vec![PatternSlot::default(); slots],
            resize: self.0,
            borrowed: false,
        })
    }
}

struct Scratch {
    data: Vec<PatternSlot>,
    resize: usize,
    borrowed: bool,
}

impl AsRef<[PatternSlot]> for Scratch {
    fn as_ref(&self) -> &[PatternSlot] {
        &self.data
    }
}

impl AsMut<[PatternSlot]> for Scratch {
    fn as_mut(&mut self) -> &mut [PatternSlot] {
        if self.borrowed {
            self.data.resize_with(self.resize, Default::default);
        }
        self.borrowed = true;
        &mut self.data
    }
}

fn call(step: CallStep<Resume>, fun: ObjectId, id: ObjectId, expected: &[Value]) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, fun);
    assert_eq!(receiver, Value::Object(id));
    assert_eq!(args.as_ref(), expected);
    resume
}

fn returned(step: CallStep<Resume>) -> ObjectId {
    let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
        panic!("{step:?}")
    };
    id
}

/// A host may change the mutable view after validation. Reject either
/// mismatch before parsing, release the scratch charge and allow a retry.
#[test]
fn pattern_view_must_match_reservation() {
    let source = PatternSource::new(&[97], &[]).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let count = jillclimb_regexp_host::PatternExtent::for_units(1)
            .unwrap()
            .slots();
        for size in [count - 1, count + 1] {
            let host = Resize(size);
            let fuel = budget.used(Resource::Fuel);
            let mut slots = None;
            assert!(matches!(
                ready(source.reserve(&host, &mut budget, &mut slots)),
                Err(Fault::Capacity)
            ));
            drop(slots);
            assert_eq!(budget.used(Resource::Fuel), fuel + count);
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let mut slots = None;
        let prepared = ready(source.reserve(&Local, &mut budget, &mut slots)).unwrap();
        ready(prepared.parse(&Local)).unwrap().0.unwrap();
    }
}

/// Compact reservations still prepay the full spelling. A later host
/// resize, even back to the uncompressed size, cannot replace the lease.
#[test]
fn padded_pattern_limits() {
    let text = format!(r"[\u{{{}61}}]", "0".repeat(512));
    let units: Vec<_> = text.encode_utf16().collect();
    let source = PatternSource::new(&units, &[u16::from(b'v')]).unwrap();
    let raw = 3 * units.len() + 1;
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let (bytes, fuel) = {
            let mut slots = None;
            let prepared = ready(source.reserve(&Local, &mut budget, &mut slots)).unwrap();
            let (_, guard) = ready(prepared.parse_original(&Local)).unwrap();
            let bytes = guard.used(Resource::MemoryBytes);
            assert!(bytes < raw * size_of::<PatternSlot>());
            (bytes, guard.used(Resource::Fuel))
        };
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        let host = Resize(raw);
        let mut slots = None;
        assert!(matches!(
            ready(source.reserve(&host, &mut budget, &mut slots)),
            Err(Fault::Capacity)
        ));
        drop(slots);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        for (memory, work, expected) in [
            (
                bytes - 1,
                fuel,
                Err(Fault::Exhausted(Resource::MemoryBytes)),
            ),
            (bytes, raw - 1, Err(Fault::Exhausted(Resource::Fuel))),
            (bytes, fuel - 1, Err(Fault::Exhausted(Resource::Fuel))),
            (bytes, fuel, Ok(())),
        ] {
            policy.set(Resource::MemoryBytes, Limit::Finite(memory));
            policy.set(Resource::Fuel, Limit::Finite(work));
            let mut budget = Budget::new(&policy);
            let mut slots = None;
            let actual = match ready(source.reserve(&Local, &mut budget, &mut slots)) {
                Ok(prepared) => ready(prepared.parse_original(&Local))
                    .map(|_| ())
                    .map_err(Fault::widen),
                Err(error) => Err(error),
            };
            drop(slots);
            assert_eq!(actual, expected);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Invalid syntax in a previously initialized matcher is terminal.
/// A failed parse still releases the entire pattern reservation.
#[test]
fn malformed_stored_pattern() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new(&policy);
        let [
            Value::String(source),
            Value::String(flags),
            Value::String(invalid),
        ] = [r.text("["), r.text("i"), r.text("ii")]
        else {
            panic!()
        };
        assert!(matches!(
            PatternSource::original(&r.heap, source, invalid),
            Err(Fault::InvalidState)
        ));
        let saved = PatternSource::original(&r.heap, source, flags).unwrap();
        let memory = r.budget.used(Resource::MemoryBytes);
        let mut slots = None;
        let prepared = ready(saved.reserve(&Local, &mut r.budget, &mut slots)).unwrap();
        assert!(matches!(
            ready(prepared.parse_original(&Local)),
            Err(Fault::InvalidState)
        ));
        drop(slots);
        assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
    }
}

/// Ordinary strict assignment creates an own data property without
/// changing a writable inherited lastIndex.
#[test]
fn create_and_shadow() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    assert!(ready(reset(&Local, &mut budget, &mut heap, parent)).unwrap());
    let key = PropertyKey::String(
        heap.find(&Local, &mut budget, &b"lastIndex".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            key,
            Partial::value(Value::Number(-0.0))
        )
        .unwrap()
    );
    assert!(ready(reset(&Local, &mut budget, &mut heap, child)).unwrap());
    for (id, expected) in [(parent, -0.0), (child, 0.0)] {
        let descriptor = heap.own(&Local, &mut budget, id, key).unwrap().unwrap();
        let Kind::Data {
            value,
            writable: true,
        } = descriptor.kind
        else {
            panic!()
        };
        assert!(descriptor.configurable && descriptor.enumerable);
        assert!(value.same_value(Value::Number(expected)));
    }
}

/// Strict assignment cannot create on a sealed receiver or write through
/// either a getter-only property or a non-writable matching value.
#[test]
fn rejected_writes() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 5, 9)).unwrap();
    let sealed = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.prevent_extensions(&Local, &mut budget, sealed)
        .unwrap();
    assert!(!ready(reset(&Local, &mut budget, &mut heap, sealed)).unwrap());
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "lastIndex").unwrap());
    for kind in [
        Kind::Data {
            value: Value::Number(0.0),
            writable: false,
        },
        Kind::Accessor {
            get: None,
            set: None,
        },
    ] {
        let descriptor = Descriptor {
            configurable: true,
            enumerable: true,
            kind,
        };
        assert!(
            heap.define(&Local, &mut budget, parent, key, descriptor.into())
                .unwrap()
        );
        assert!(!ready(reset(&Local, &mut budget, &mut heap, child)).unwrap());
        assert!(heap.own(&Local, &mut budget, child, key).unwrap().is_none());
    }
}

/// Read all public fields and the new prototype before source conversion.
/// A converted undefined is text. Each throwing getter aborts publication.
#[test]
fn observable_constructor_order() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new(&policy);
        let p = r.object(ObjectKind::Ordinary);
        let source = r.object(ObjectKind::Ordinary);
        let flags = r.object(ObjectKind::Ordinary);
        let target = r.object(ObjectKind::Builtin(Builtin::RegExp(
            RegExpMethod::Constructor,
        )));
        let proto = r.object(ObjectKind::Ordinary);
        let key = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
        let hint = r.text("string");
        let convert = r.object(ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf)));
        let primitive =
            PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        for id in [source, flags] {
            let descriptor = Descriptor::data(Value::Object(convert));
            assert!(
                r.heap
                    .define(&Local, &mut r.budget, id, primitive, descriptor.into())
                    .unwrap()
            );
        }
        let reads = [
            (r.getter(p, key), p, Value::Boolean(true)),
            (r.named(p, "source"), p, Value::Object(source)),
            (r.named(p, "flags"), p, Value::Object(flags)),
            (r.named(target, "prototype"), target, Value::Object(proto)),
        ];
        let slots = r.heap.slot_count().unwrap();
        let mut step = r.start(&[Value::Object(p)], Some(target));
        for (fun, id, value) in reads {
            let state = call(step, fun, id, &[]);
            assert!(matches!(
                r.send(state, Err(Value::Null)),
                CallStep::Complete(BuiltinStep::Throw(Value::Null))
            ));
            assert_eq!(r.heap.slot_count().unwrap(), slots);
            step = r.send(state, Ok(value));
        }
        let state = call(step, convert, source, &[hint]);
        let step = r.send(state, Ok(Value::Undefined));
        let state = call(step, convert, flags, &[hint]);
        let CallStep::Complete(step) = r.send(state, Ok(Value::Undefined)) else {
            panic!("expected a syntax error");
        };
        jillclimb_heap_test_host::assert_intrinsic_error(&r.heap, step, ErrorKind::Syntax);
        // Only the exception, its message and its property are published.
        assert_eq!(r.heap.slot_count().unwrap(), slots + 3);
        let y = r.text("y");
        let id = returned(r.send(state, Ok(y)));
        assert_eq!(r.heap.prototype(id).unwrap(), Some(proto));
        let ObjectKind::RegExp {
            source,
            flags,
            legacy: false,
        } = r.heap.kind(id).unwrap()
        else {
            panic!()
        };
        assert_eq!(r.heap.string(source).unwrap(), b"undefined".map(u16::from));
        assert_eq!(Value::String(flags), y);
    }
}

/// A call may return its argument after reading its constructor. If
/// cloning proceeds, the most recent internal slots override public fields.
#[test]
fn branded_after_guest_mutation() {
    let mut r = Realm::new(&Policy::default());
    let initial = [r.text("old"), r.text("u")];
    let id = returned(r.start(&initial, None));
    let match_key = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    let matcher = r.getter(id, match_key);
    let ctor = r.named(id, "constructor");
    r.named(id, "source");
    r.named(id, "flags");
    let active = r.heap.intrinsic(Intrinsic::RegExp).unwrap();
    let step = r.start(&[Value::Object(id)], None);
    let state = call(step, matcher, id, &[]);
    let step = r.send(state, Ok(Value::Undefined));
    let ctor_state = call(step, ctor, id, &[]);
    assert_eq!(returned(r.send(ctor_state, Ok(Value::Object(active)))), id);
    let args = [r.text("changed"), r.text("g")];
    let recompile = Call {
        receiver: Value::Object(id),
        new_target: None,
        args: &args,
    };
    let step = ready(begin(
        &Local,
        &mut r.budget,
        &mut r.heap,
        RegExpMethod::Compile,
        recompile,
    ))
    .unwrap();
    assert_eq!(returned(step), id);
    for step in [
        r.send(ctor_state, Ok(Value::Null)),
        r.send(state, Ok(Value::Boolean(false))),
    ] {
        let copy = returned(step);
        assert_ne!(copy, id);
        assert_eq!(r.heap.kind(copy).unwrap(), r.heap.kind(id).unwrap());
    }
}

/// A failed check cannot mark an invalid spelling as checked. A legacy
/// cache hit must neither cover Unicode mode nor bypass malformed flags.
#[test]
fn retry_pattern_validation() {
    use jillclimb_snapshot::{Atom, Checkpoint, Decoder, Reader, SnapshotError};

    struct Header(Option<Atom>);
    impl Reader for Header {
        type Error = std::convert::Infallible;

        fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
            Ok(self.0.take())
        }
    }

    let policy = Policy::permissive();
    let mut r = Realm::new(&policy);
    let [
        Value::String(source),
        Value::String(valid),
        Value::String(unicode),
        Value::String(invalid),
    ] = [r.text(r"\a"), r.text("g"), r.text("u"), r.text("gg")]
    else {
        panic!();
    };
    let mut header = Header(Some(Atom::U32(1)));
    let checkpoint = Checkpoint::from_trusted_parts(&Local, &r.budget, 4).unwrap();
    let (mut input, mut budget) =
        Decoder::new(&Local, &mut header, &checkpoint, &policy, 1).unwrap();
    for flags in [valid, unicode, unicode, invalid] {
        let result = ready(async {
            let request = r.heap.restored_pattern(source, flags)?.unwrap();
            jillclimb_regexp_snapshot::check(request, &Local, &mut budget, &mut input).await
        });
        if flags == valid {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(SnapshotError::Invalid)));
        }
    }
    input.finish().unwrap();
}

/// A suspended compile can replace only the issuing heap's matcher.
#[test]
fn foreign_compile_reply_preserves_both_matchers() {
    fn park(r: &mut Realm) -> (ObjectId, Resume) {
        let args = [r.text("before")];
        let id = returned(r.start(&args, None));
        let pattern = r.object(ObjectKind::Ordinary);
        let convert = r.object(ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf)));
        let key = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        let descriptor = Descriptor::data(Value::Object(convert));
        assert!(
            r.heap
                .define(&Local, &mut r.budget, pattern, key, descriptor.into())
                .unwrap()
        );
        let hint = r.text("string");
        let step = ready(begin(
            &Local,
            &mut r.budget,
            &mut r.heap,
            RegExpMethod::Compile,
            Call {
                receiver: Value::Object(id),
                new_target: None,
                args: &[Value::Object(pattern)],
            },
        ))
        .unwrap();
        (id, call(step, convert, pattern, &[hint]))
    }

    let mut a = Realm::new(&Policy::default());
    let mut b = Realm::new(&Policy::default());
    let (id, pending) = park(&mut a);
    let (other, local) = park(&mut b);
    assert_eq!(other, id);
    let initial = b.heap.kind(other).unwrap();
    let replacement = b.text("changed");
    let fuel = b.budget.used(Resource::Fuel);
    let bytes = b.budget.used(Resource::MemoryBytes);
    for reply in [Ok(replacement), Err(Value::Null)] {
        let result = ready(resume(&Local, &mut b.budget, &mut b.heap, pending, reply));
        assert_eq!(b.heap.kind(other).unwrap(), initial);
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert_eq!(b.budget.used(Resource::Fuel), fuel);
        assert_eq!(b.budget.used(Resource::MemoryBytes), bytes);
    }
    assert_eq!(returned(b.send(local, Ok(replacement))), other);
    let replacement = a.text("updated");
    assert_eq!(returned(a.send(pending, Ok(replacement))), id);
    assert_ne!(a.heap.kind(id).unwrap(), initial);
}

/// A constructor resumed in another realm must not select that realm's default prototype.
#[test]
fn prototype_of_primary_after_switch() {
    let mut r = Realm::new(&Policy::default());
    let original_proto = r.heap.intrinsic(Intrinsic::RegExpPrototype).unwrap();
    let old = r.text("old");
    let id = returned(r.start(&[old], None));
    let key = PropertyKey::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    let getter = r.getter(id, key);
    let state = call(r.start(&[Value::Object(id)], None), getter, id, &[]);
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    ready(r.heap.reserve(&Local, &mut r.budget, slots, units)).unwrap();
    let batch = jillclimb_bootstrap::populate(
        &Local,
        &mut r.budget,
        r.heap.batch(),
        std::num::NonZeroU32::MIN,
    )
    .unwrap();
    batch.commit();
    let reply = Ok(Value::Boolean(false));
    let fuel = r.budget.used(Resource::Fuel);
    let slots = r.heap.slot_count().unwrap();
    let result = ready(resume(&Local, &mut r.budget, &mut r.heap, state, reply));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(r.budget.used(Resource::Fuel), fuel);
    assert_eq!(r.heap.slot_count().unwrap(), slots);
    r.heap
        .enter_realm(jillclimb_value::RealmId::PRIMARY)
        .unwrap();
    let obj = returned(r.send(state, reply));
    assert_eq!(r.heap.prototype(obj).unwrap(), Some(original_proto));
}
