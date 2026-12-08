#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_regexp_instance::LastIndex;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Realm {
    budget: Budget,
    heap: Heap<Local>,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 64, 256)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let proto = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::RegExpPrototype, proto)
            .unwrap();
        let ctor = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor)),
                None,
            )
            .unwrap();
        heap.install_intrinsic(Intrinsic::RegExp, ctor).unwrap();
        heap.initialize_regexp(&Local, &mut budget).unwrap();
        Self { budget, heap }
    }

    fn string(&mut self, text: &str) -> StringId {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        self.heap
            .intern_str(&Local, &mut self.budget, text)
            .unwrap()
    }

    fn define(&mut self, id: ObjectId, key: &str, change: Partial) {
        let name = self.string(key);
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    id,
                    PropertyKey::String(name),
                    change
                )
                .unwrap()
        );
    }

    fn regexp(&mut self, source: &str, flags: &str) -> ObjectId {
        let source = self.string(source);
        let flags = self.string(flags);
        let step = ready(jillclimb_regexp_instance::create(
            &Local,
            &mut self.budget,
            &mut self.heap,
            source,
            flags,
        ))
        .unwrap();
        let BuiltinStep::Return(Value::Object(id)) = step else {
            panic!("{step:?}")
        };
        self.define(id, "flags", Descriptor::data(Value::String(flags)).into());
        id
    }

    fn replace(
        &mut self,
        id: ObjectId,
        input: Value,
        template: Value,
    ) -> Result<BuiltinStep, Fault<<Local as Host>::Error>> {
        let args = [input, template];
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &args,
        };
        let operation =
            jillclimb_regexp_replace::call(&Local, &mut self.budget, &mut self.heap, call);
        assert!(size_of_val(&operation) <= 8192);
        ready(operation)
    }

    fn index(&self, id: ObjectId) -> Value {
        LastIndex::get(&Local, &mut Budget::new(&Policy::default()), &self.heap, id)
            .unwrap()
            .value
    }

    fn text(&self, step: BuiltinStep) -> &[u16] {
        let BuiltinStep::Return(Value::String(id)) = step else {
            panic!("{step:?}")
        };
        self.heap.string(id).unwrap()
    }
}

/// References resolve against the original subject and participating groups.
/// Escaped names and disjoint alternatives use the same decoded identifier.
#[test]
fn substitutions() {
    let mut realm = Realm::new(&Policy::default());
    for (source, flags, input, template, expected) in [
        ("(a)(c)?", "g", "aba", "[$01$2$10$3$$]", "[aa0$3$]b[aa0$3$]"),
        ("a", "g", "aba", "($\u{60}|$&|$')", "(|a|ba)b(ab|a|)"),
        ("a", "", "a", "$<x>", "$<x>"),
        ("(?<x>a)|(?<x>b)", "dg", "ab", "$<x>!$<missing>", "a!b!"),
        (r"(?<\u{10400}>a)(?<x>b)?", "u", "a", "$<x>$<𐐀>!", "a!"),
        ("(?<=(a))b(?=(c))", "", "abc", "$2$1", "acac"),
    ] {
        let id = realm.regexp(source, flags);
        let input = Value::String(realm.string(input));
        let template = Value::String(realm.string(template));
        let result = realm.replace(id, input, template).unwrap();
        assert_eq!(
            realm.text(result),
            expected.encode_utf16().collect::<Vec<_>>()
        );
    }
}

/// Global empty matches advance by code points with u or v and by code units
/// otherwise. A final empty match at the end is included exactly once.
#[test]
fn empty_matches() {
    let mut realm = Realm::new(&Policy::default());
    let input = Value::String(realm.string("𐀀"));
    let template = Value::String(realm.string("-"));
    for flags in ["g", "gu", "gv"] {
        let id = realm.regexp("", flags);
        let step = realm.replace(id, input, template).unwrap();
        let expected: &[u16] = if flags == "g" {
            &[45, 0xd800, 45, 0xdc00, 45]
        } else {
            &[45, 0xd800, 0xdc00, 45]
        };
        assert_eq!(realm.text(step), expected);
        assert_eq!(realm.index(id), Value::Number(0.0));
    }
}

/// Observable flags govern repetition while internal g/y governs each exec.
/// A writable global index is reset before any conversion of its old value.
#[test]
fn indices() {
    let mut realm = Realm::new(&Policy::default());
    let input = Value::String(realm.string("aa"));
    let replacement = Value::Number(1.0);
    let id = realm.regexp("a", "g");
    realm.define(id, "lastIndex", Partial::value(Value::Object(id)));
    let step = realm.replace(id, input, replacement).unwrap();
    assert_eq!(realm.text(step), [49, 49]);
    assert_eq!(realm.index(id), Value::Number(0.0));
    let empty = realm.string("");
    realm.define(id, "flags", Partial::value(Value::String(empty)));
    realm.define(id, "lastIndex", Partial::value(Value::Number(1.0)));
    let step = realm.replace(id, input, replacement).unwrap();
    assert_eq!(realm.text(step), [97, 49]);
    assert_eq!(realm.index(id), Value::Number(2.0));
    let sticky = realm.regexp("b", "y");
    realm.define(sticky, "lastIndex", Partial::value(Value::Number(1.0)));
    let callback = realm
        .heap
        .create_object(
            &Local,
            &mut realm.budget,
            ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Test)),
            None,
        )
        .unwrap();
    assert_eq!(
        realm
            .replace(sticky, input, Value::Object(callback))
            .unwrap(),
        BuiltinStep::Return(input)
    );
    assert_eq!(realm.index(sticky), Value::Number(0.0));
    realm.define(
        sticky,
        "lastIndex",
        Partial {
            change: Change::Data {
                value: None,
                writable: Some(false),
            },
            ..Partial::default()
        },
    );
    assert_eq!(
        realm.replace(sticky, input, replacement).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// On a generic global receiver, the strict initial index write precedes
/// the brand error. Invalid replacement conversion prevents that write.
#[test]
fn generic_receiver() {
    let mut realm = Realm::new(&Policy::default());
    let id = realm
        .heap
        .create_object(&Local, &mut realm.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let flags = realm.string("g");
    realm.define(id, "flags", Descriptor::data(Value::String(flags)).into());
    let invalid = realm
        .heap
        .create_symbol(&Local, &mut realm.budget, None)
        .unwrap();
    let key = PropertyKey::String(realm.string("lastIndex"));
    for (replacement, creates) in [(Value::Symbol(invalid), false), (Value::Null, true)] {
        let step = realm.replace(id, Value::Number(2.0), replacement).unwrap();
        assert_eq!(step, BuiltinStep::Error(ErrorKind::Type));
        let property = realm.heap.own(&Local, &mut realm.budget, id, key).unwrap();
        if creates {
            let property = property.unwrap();
            let jillclimb_property::Kind::Data {
                value,
                writable: true,
            } = property.kind
            else {
                panic!()
            };
            assert!(value.same_value(Value::Number(0.0)));
            assert!(property.enumerable && property.configurable);
        } else {
            assert!(property.is_none());
        }
    }
}

/// On both presets, exhausting the last unit of fuel discards the staged
/// index and string. Releasing scratch must not replenish spent fuel.
#[test]
fn atomic_exhaustion() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let build = |policy: &Policy| {
            let mut realm = Realm::new(policy);
            let id = realm.regexp("(a)", "ig");
            // The intrinsic getter assembles "gi", which is absent from
            // the original heap. A failed replacement must leave it absent.
            let getter = realm
                .heap
                .create_object(
                    &Local,
                    &mut realm.budget,
                    ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Flags)),
                    None,
                )
                .unwrap();
            realm.define(
                id,
                "flags",
                Descriptor {
                    configurable: true,
                    enumerable: false,
                    kind: Kind::Accessor {
                        get: Some(getter),
                        set: None,
                    },
                }
                .into(),
            );
            for flag in ["global", "ignoreCase"] {
                realm.define(id, flag, Descriptor::data(Value::Boolean(true)).into());
            }
            realm.define(id, "lastIndex", Partial::value(Value::Number(7.0)));
            let input = Value::String(realm.string("aa"));
            let template = Value::String(realm.string("$1!"));
            (realm, id, input, template)
        };
        let (mut r, id, input, template) = build(&policy);
        let start = r.budget.used(Resource::Fuel);
        let result = r.replace(id, input, template).unwrap();
        assert_eq!(r.text(result), [97, 33, 97, 33]);
        let cost = r.budget.used(Resource::Fuel);
        for limit in [start, cost - 1, cost] {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (mut r, id, input, template) = build(&policy);
            let bytes = r.budget.used(Resource::MemoryBytes);
            let slots = r.heap.slot_count().unwrap();
            let result = r.replace(id, input, template);
            assert_eq!(r.budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(
                r.heap.slot_count().unwrap(),
                slots + u32::from(limit == cost)
            );
            if limit == cost {
                assert_eq!(r.text(result.unwrap()), [97, 33, 97, 33]);
                assert_eq!(r.index(id), Value::Number(0.0));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                assert!(r.budget.status::<()>().is_err());
                assert_eq!(r.index(id), Value::Number(7.0));
                let mut inspect = Budget::new(&Policy::default());
                assert_eq!(
                    r.heap
                        .find(&Local, &mut inspect, &[97, 33, 97, 33])
                        .unwrap(),
                    None
                );
            }
        }
    }
}

/// Deeply nested captures and backtracking grow fallible host frames.
/// Neither pass of intrinsic substitution relies on native recursion.
#[test]
fn small_native_stack() {
    let worker = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut realm = Realm::new(&Policy::permissive());
            let source = format!("{}a|ab{}c", "(".repeat(5000), ")".repeat(5000));
            let id = realm.regexp(&source, "gy");
            let input = Value::String(realm.string("abc"));
            let template = Value::String(realm.string("$1:$99"));
            let result = realm.replace(id, input, template).unwrap();
            assert_eq!(realm.text(result), [97, 98, 58, 97, 98]);
            assert_eq!(realm.index(id), Value::Number(0.0));
        })
        .unwrap();
    worker.join().unwrap();
}

/// Discovering callable replacements freezes the native match sequence.
/// No index update, result array or temporary string is yet visible.
#[test]
fn callback_plan() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new(&policy);
        let id = r.regexp("(?<one>1)|2", "g");
        r.define(id, "lastIndex", Partial::value(Value::Number(23.0)));
        let callee = r
            .heap
            .create_object(
                &Local,
                &mut r.budget,
                ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Exec)),
                None,
            )
            .unwrap();
        let flags = jillclimb_regexp_index::Modes {
            global: true,
            ..Default::default()
        };
        let slots = r.heap.slot_count().unwrap();
        let Some(jillclimb_regexp_replace::Plan::Matches(sequence)) =
            ready(jillclimb_regexp_replace::with_modes(
                &Local,
                &mut r.budget,
                &mut r.heap,
                id,
                Value::Number(121.0),
                Value::Object(callee),
                flags,
            ))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(sequence.count, 3);
        assert_eq!(sequence.arguments, 5);
        assert_eq!(sequence.first, 0);
        let (_, index) = sequence.update.unwrap();
        assert_eq!(sequence.last_match, 2);
        assert_eq!((sequence.object, index), (id, 0));
        assert_eq!(r.index(id), Value::Number(23.0));
        assert_eq!(r.heap.slot_count().unwrap(), slots);
    }
}
