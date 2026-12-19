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
        let history = History::matched::<()>(Subject::String(id), 11, |n| {
            Ok(match n {
                0 => Some(1..3),
                1 => Some(0..1),
                9 => Some(2..3),
                11 => Some(3..4),
                _ => None,
            })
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
            (Field::Capture1, 0, 1),
            (Field::Capture2, 0, 0),
            (Field::Capture9, 2, 3),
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
    let good = History::matched::<()>(input, 1, |_| Ok(Some(0..1))).unwrap();
    heap.batch()
        .commit_regexp(&Local, &mut budget, Some(&good), None, None)
        .unwrap();
    let bad = History::matched::<()>(input, 1, |_| Ok(Some(0..3))).unwrap();
    assert!(matches!(
        heap.batch()
            .commit_regexp(&Local, &mut budget, Some(&bad), None, None),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.regexp_history().unwrap(), good);
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(11));
    let disabled = History::invalid();
    // Fund a separate copy so only the history commit spends this quota.
    let mut limited = Budget::new(&policy);
    let mut copy = ready(heap.duplicate(&Local, limited.host_setup().budget())).unwrap();
    assert!(matches!(
        copy.batch()
            .commit_regexp(&Local, &mut limited, Some(&disabled), None, None),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(copy.regexp_history().unwrap(), good);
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
    let batch =
        jillclimb_bootstrap::populate(&Local, &mut budget, heap.batch(), NonZeroU32::MIN).unwrap();
    let child = batch.realm();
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

/// Even the maximum capture number needs only nine numbered reads and the last
/// capture. The whole match and each numbered getter select independent spans.
#[test]
fn bounded_history_at_maximum_count() {
    let input = Subject::inline::<()>(&b"abcdefghijk".map(u16::from)).unwrap();
    let history = History::matched::<()>(input, u32::MAX, |n| {
        let start = match n {
            0..=9 => usize::try_from(n).unwrap(),
            u32::MAX => 10,
            _ => panic!("unexpected capture read"),
        };
        Ok(Some(start..start + 1))
    })
    .unwrap();
    for (index, field) in [
        Field::LastMatch,
        Field::Capture1,
        Field::Capture2,
        Field::Capture3,
        Field::Capture4,
        Field::Capture5,
        Field::Capture6,
        Field::Capture7,
        Field::Capture8,
        Field::Capture9,
        Field::LastParen,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(history.span::<()>(field, 11).unwrap(), index..index + 1);
    }
}

/// Raw primitive text must satisfy both the ASCII and length bounds.
#[test]
fn inline_subject_limits() {
    use jillclimb_regexp_record::INLINE;

    for input in [&[][..], &[127; INLINE][..]] {
        Subject::inline::<()>(input).unwrap();
    }
    for input in [&[128][..], &[256][..], &[0; INLINE + 1][..]] {
        assert_eq!(Subject::inline::<()>(input), Err(Fault::InvalidState));
    }
}

/// A suspended input assignment belongs to the realm whose constructor was checked.
#[test]
fn input_setter_requires_issuing_realm() {
    use jillclimb_call::{BuiltinStep, Call, CallStep};
    use jillclimb_intrinsic::{Intrinsic, RegExpLegacyMethod};
    use jillclimb_regexp_legacy::{begin, resume};

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let receiver = Value::Object(heap.intrinsic(Intrinsic::RegExp).unwrap());
    let source = Value::Object(heap.intrinsic(Intrinsic::ObjectPrototype).unwrap());
    let step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        RegExpLegacyMethod::SetInput,
        Call {
            receiver,
            args: &[source],
            new_target: None,
        },
    ))
    .unwrap();
    let CallStep::Call { resume: state, .. } = step else {
        panic!("{step:?}")
    };
    // Neither initial admission nor a resumed conversion may borrow another account.
    let mut peer = Budget::new(&Policy::default());
    let early = ready(begin(
        &Local,
        &mut peer,
        &mut heap,
        RegExpLegacyMethod::InputAlias,
        Call {
            receiver,
            args: &[],
            new_target: None,
        },
    ));
    let late = ready(resume(&Local, &mut peer, &mut heap, state, Err(source)));
    assert!(matches!(early, Err(Fault::InvalidState)), "{early:?}");
    assert!(matches!(late, Err(Fault::InvalidState)), "{late:?}");
    assert_eq!(peer.used(Resource::Fuel), 0);
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let batch =
        jillclimb_bootstrap::populate(&Local, &mut budget, heap.batch(), NonZeroU32::MIN).unwrap();
    batch.commit();
    let untouched = heap.regexp_history().unwrap();
    let fuel = budget.used(Resource::Fuel);
    let reply = Ok(Value::Boolean(true));
    let result = ready(resume(&Local, &mut budget, &mut heap, state, reply));
    assert_eq!(heap.regexp_history().unwrap(), untouched);
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    heap.enter_realm(RealmId::PRIMARY).unwrap();
    assert!(matches!(
        ready(resume(&Local, &mut budget, &mut heap, state, reply)).unwrap(),
        CallStep::Complete(BuiltinStep::Return(Value::Undefined))
    ));
    assert_eq!(
        read(&mut heap, &mut budget, Field::Input).unwrap(),
        b"true".map(u16::from)
    );
}

/// Retrying a failed input lookup cannot move the already resolved match twice.
#[test]
fn retry_match_relocation() {
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use jillclimb_gc::{Gc, GcSlot};
    use jillclimb_value::StringId;

    let subject = StringId::new(3);
    let mut history =
        History::matched::<Infallible>(Subject::String(subject), 0, |_| Ok(Some(0..2))).unwrap();
    history.set_input(subject);
    let (head, tail) = history.split();
    let polls = AtomicUsize::new(2);
    let cancel = || polls.fetch_add(1, Ordering::Relaxed) == 1;
    let mut slots = [GcSlot::default(); 4];
    let mut gc = Gc::new(&mut slots, [4, 0, 0, 0, 0, 0, 0, 0], &cancel).unwrap();
    gc.string(StringId::new(0)).unwrap();
    gc.string(StringId::new(2)).unwrap();
    assert_eq!(head.traced(&mut gc), Ok(head));
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();

    polls.store(0, Ordering::Relaxed);
    assert_eq!(head.traced(&mut gc), Err(Fault::Cancelled));
    let moved = History::join(head.traced(&mut gc).unwrap(), tail);
    let dense = StringId::new(2);
    assert_eq!(moved.input_override(), Some(dense));
    assert_eq!(moved.subject(), Some(&Subject::String(dense)));
}

/// Neither an input hit nor a refused write may spend a foreign payer's last unit.
#[test]
fn legacy_accessors_keep_the_heap_payer() {
    let mut policy = Policy::permissive();
    let mut owner = Budget::new(&policy);
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut owner)).unwrap();
    ready(set_input(
        &Local,
        &mut owner,
        &mut heap,
        Value::Boolean(true),
    ))
    .unwrap();
    let history = heap.regexp_history().unwrap();
    let input = history.input_override().unwrap();
    policy.set(Resource::Fuel, Limit::Finite(1));
    let mut reader = Budget::new(&policy);
    let mut writer = Budget::new(&policy);
    let write = ready(set_input(
        &Local,
        &mut writer,
        &mut heap,
        Value::String(input),
    ));
    assert_eq!(heap.regexp_history().unwrap(), history);
    assert_eq!(
        ready(get(&Local, &mut owner, &mut heap, Field::Input)),
        Ok(Some(input))
    );
    owner.invalidate();
    let read = ready(get(&Local, &mut reader, &mut heap, Field::Input));
    assert_eq!(
        (
            read,
            reader.used(Resource::Fuel),
            write,
            writer.used(Resource::Fuel)
        ),
        (Err(Fault::InvalidState), 0, Err(Fault::InvalidState), 0)
    );
}
