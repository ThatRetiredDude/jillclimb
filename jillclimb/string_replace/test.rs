#![forbid(unsafe_code)]
#![cfg(test)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, StringMethod};
use policy::{Budget, Fault, Limit, Policy, Resource};
use value::Value;

struct Realm {
    budget: Budget,
    heap: Heap<Local>,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        Self {
            budget: Budget::new(policy),
            heap: Heap::new(),
        }
    }

    fn string(&mut self, text: &[u16]) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(self.heap.intern(&Local, &mut self.budget, text).unwrap())
    }

    fn call(&mut self, method: StringMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        ready(string_replace::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            Call {
                receiver,
                args,
                new_target: None,
            },
        ))
        .unwrap()
    }

    fn text(&self, step: BuiltinStep) -> &[u16] {
        let BuiltinStep::Return(Value::String(id)) = step else {
            panic!("{step:?}")
        };
        self.heap.string(id).unwrap()
    }
}

/// The template sees each match in the original string. Matches never overlap
/// and replacement text is never searched or substituted again.
#[test]
fn substitution() {
    let mut r = Realm::new(&Policy::default());
    for (s, n, t, one, all) in [
        (
            "aba",
            "a",
            "($\u{60}|$&|$')",
            "(|a|ba)ba",
            "(|a|ba)b(ab|a|)",
        ),
        ("aaaaa", "aa", "a", "aaaa", "aaa"),
        ("aa", "a", "$1$<x>$$", "$1$<x>$a", "$1$<x>$$1$<x>$"),
        ("xy", "", "!", "!xy", "!x!y!"),
        ("", "", "$&?", "?", "?"),
        ("", "x", "y", "", ""),
    ] {
        let receiver = r.string(&s.encode_utf16().collect::<Vec<_>>());
        let needle = r.string(&n.encode_utf16().collect::<Vec<_>>());
        let template = r.string(&t.encode_utf16().collect::<Vec<_>>());
        for (method, expected) in [
            (StringMethod::Replace, one),
            (StringMethod::ReplaceAll, all),
        ] {
            let result = r.call(method, receiver, &[needle, template]);
            assert_eq!(r.text(result), expected.encode_utf16().collect::<Vec<_>>());
        }
    }
}

/// Empty needles advance one code unit, including inside a surrogate pair.
#[test]
fn empty_needle() {
    let mut r = Realm::new(&Policy::default());
    let receiver = r.string(&[0xd800, 0xdc00]);
    let needle = r.string(&[]);
    let template = r.string(&[0xdfff]);
    let result = r.call(StringMethod::ReplaceAll, receiver, &[needle, template]);
    assert_eq!(r.text(result), [0xdfff, 0xd800, 0xdfff, 0xdc00, 0xdfff]);
}

/// Replacement coercion precedes search. A callable is never invoked if
/// there are no matches, and a non-callable Symbol cannot become a string.
#[test]
fn coercion() {
    let mut r = Realm::new(&Policy::default());
    ready(r.heap.reserve(&Local, &mut r.budget, 2, 0)).unwrap();
    let sym = Value::Symbol(r.heap.create_symbol(&Local, &mut r.budget, None).unwrap());
    let method = StringMethod::Replace;
    let callback = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Builtin(Builtin::String(method)),
            None,
        )
        .unwrap();
    let input = Value::Number(-0.0);
    let absent = Value::Boolean(false);
    assert_eq!(
        r.call(method, input, &[absent, sym]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(
        r.call(method, Value::Null, &[absent]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let result = r.call(method, input, &[absent, Value::Object(callback)]);
    assert_eq!(r.text(result), [48]);
    let result = r.call(method, input, &[Value::Number(0.0)]);
    assert_eq!(String::from_utf16(r.text(result)).unwrap(), "undefined");
}

/// Fuel and memory limits are terminal even during output construction.
#[test]
fn resource_bounds() {
    let input = Value::Boolean(true);
    let args = [input, Value::Boolean(false)];
    let invoke = |r: &mut Realm| {
        ready(string_replace::call(
            &Local,
            &mut r.budget,
            &mut r.heap,
            StringMethod::Replace,
            Call {
                receiver: input,
                args: &args,
                new_target: None,
            },
        ))
    };
    let mut full = Realm::new(&Policy::permissive());
    let result = invoke(&mut full).unwrap();
    assert_eq!(String::from_utf16(full.text(result)).unwrap(), "false");
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        let used = full.budget.used(resource);
        for max in [0, used - 1, used] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(max));
            let mut limited = Realm::new(&policy);
            let result = invoke(&mut limited);
            if max == used {
                result.unwrap();
            } else {
                assert!(matches!(result,Err(Fault::Exhausted(kind)) if kind==resource));
                assert!(matches!(
                    limited.heap.string(value::StringId::new(0)),
                    Err(Fault::InvalidState)
                ));
            }
        }
    }
}
