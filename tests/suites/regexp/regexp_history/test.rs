//! Constructor-owned history and atomic publication.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::num::NonZeroU32;

use jillclimb_heap::Heap;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_regexp_history::{Field, get, set_input};
use jillclimb_regexp_record::{History, Subject};
use jillclimb_value::{RealmId, Value};

fn read(heap: &mut Heap<Local>, budget: &mut Budget, field: Field) -> Option<Vec<u16>> {
    let id = ready(get(&Local, budget, heap, field)).unwrap()?;
    Some(heap.string(id).unwrap().to_vec())
}

/// Capture ranges use the matched subject even after the input changes.
/// Lookaround captures can lie outside the match and can split surrogates.
#[test]
fn views() {
    assert_eq!(
        jillclimb_regexp_record::INLINE,
        jillclimb_coerce::Text::INLINE_UNITS
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let text = [0x61, 0xd83d, 0xdc1b, 0x62, 0x63];
        ready(heap.reserve(&Local, &mut budget, 1, text.len())).unwrap();
        let id = heap.intern(&Local, &mut budget, &text).unwrap();
        let history = History::matched::<()>(Subject::String(id), 11, |n| match n {
            0 => Some(1..3),
            1 => Some(0..1),
            9 => Some(2..3),
            11 => Some(3..4),
            _ => None,
        })
        .unwrap();
        heap.batch()
            .commit_regexp(&Local, &mut budget, Some(&history), None, None)
            .unwrap();
        assert_eq!(read(&mut heap, &mut budget, Field::Input).unwrap(), text);
        ready(set_input(
            &Local,
            &mut budget,
            &mut heap,
            Value::Number(123.0),
        ))
        .unwrap();
        assert_eq!(
            read(&mut heap, &mut budget, Field::Input).unwrap(),
            b"123".map(u16::from)
        );
        for (field, start, end) in [
            (Field::LastMatch, 1, 3),
            (Field::LastParen, 3, 4),
            (Field::LeftContext, 0, 1),
            (Field::RightContext, 3, 5),
            (Field::Capture(1), 0, 1),
            (Field::Capture(2), 0, 0),
            (Field::Capture(9), 2, 3),
        ] {
            assert_eq!(
                read(&mut heap, &mut budget, field).unwrap(),
                text[start..end]
            );
        }
    }
}

/// A failed update must preserve the last match and any explicit input.
/// A setter after invalidation re-enables only the assigned accessor.
#[test]
fn atomic_history() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let input = Subject::inline::<()>(&b"42".map(u16::from)).unwrap();
    let good = History::matched::<()>(input, 1, |_| Some(0..1)).unwrap();
    heap.batch()
        .commit_regexp(&Local, &mut budget, Some(&good), None, None)
        .unwrap();
    let bad = History::matched::<()>(input, 1, |_| Some(0..3)).unwrap();
    assert!(matches!(
        heap.batch()
            .commit_regexp(&Local, &mut budget, Some(&bad), None, None),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.regexp_history().unwrap(), good);
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(11));
    let disabled = History::invalid();
    assert!(matches!(
        heap.batch().commit_regexp(
            &Local,
            &mut Budget::new(&policy),
            Some(&disabled),
            None,
            None
        ),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(heap.regexp_history().unwrap(), good);
    heap.batch()
        .commit_regexp(&Local, &mut budget, Some(&disabled), None, None)
        .unwrap();
    assert_eq!(read(&mut heap, &mut budget, Field::Input), None);
    ready(set_input(&Local, &mut budget, &mut heap, Value::Null)).unwrap();
    assert_eq!(read(&mut heap, &mut budget, Field::LastMatch), None);
    assert_eq!(
        read(&mut heap, &mut budget, Field::Input).unwrap(),
        b"null".map(u16::from)
    );
}

/// A child realm starts with an independent empty history. Switching
/// tables cannot give one realm access to another realm's current input.
#[test]
fn realm_isolation() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(set_input(
        &Local,
        &mut budget,
        &mut heap,
        Value::Boolean(true),
    ))
    .unwrap();
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let mut batch = heap.batch();
    let child =
        jillclimb_bootstrap::populate(&Local, &mut budget, &mut batch, NonZeroU32::MIN).unwrap();
    batch.commit();
    assert_eq!(heap.realm(), child);
    assert!(
        read(&mut heap, &mut budget, Field::Input)
            .unwrap()
            .is_empty()
    );
    ready(set_input(
        &Local,
        &mut budget,
        &mut heap,
        Value::Boolean(false),
    ))
    .unwrap();
    heap.enter_realm(RealmId::PRIMARY).unwrap();
    assert_eq!(
        read(&mut heap, &mut budget, Field::Input).unwrap(),
        b"true".map(u16::from)
    );
    heap.enter_realm(child).unwrap();
    assert_eq!(
        read(&mut heap, &mut budget, Field::Input).unwrap(),
        b"false".map(u16::from)
    );
}
