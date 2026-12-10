//! Check index construction without a runtime, policy or storage provider.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use jillclimb_property_index::{InvalidLink, Links};
use jillclimb_value::{PropertyKey, StringId, SymbolId};

const fn string(id: u32) -> PropertyKey {
    PropertyKey::String(StringId::new(id))
}

/// Index walks must find every exact key of either kind despite collisions,
/// repeated keys and distances around the longest representable link.
#[test]
fn sparse_history_matches_reverse_scan() {
    let mut records = BTreeMap::new();
    let mut last = None;
    let mut slot = 0_u32;
    for i in 0..130 {
        // Choose symbol IDs with the same hash as their string counterparts.
        let id = i % 13;
        let key = if i % 2 == 0 {
            string(id)
        } else {
            PropertyKey::Symbol(SymbolId::new(!id))
        };
        let mut step = Links::prepend(key, last);
        let links = loop {
            match step {
                ControlFlow::Break(links) => break links,
                ControlFlow::Continue(builder) => {
                    let (candidate, earlier, older) = records[&builder.index()];
                    step = builder.visit(candidate, earlier, older).unwrap();
                }
            }
        };
        records.insert(slot, (key, last, links));
        last = Some(slot);
        slot += [1, 65_534, 65_535, 65_536, 2][i as usize % 5];
    }
    for id in 0..14 {
        for key in [string(id), PropertyKey::Symbol(SymbolId::new(!id))] {
            let mut expected = records.iter().rev().filter(|(_, (k, _, _))| *k == key);
            let mut next = last;
            while let Some(index) = next {
                let (candidate, previous, links) = records[&index];
                if candidate == key {
                    assert_eq!(Some(index), expected.next().map(|(&pos, _)| pos));
                }
                next = links.next(key, candidate, previous).unwrap();
                assert!(next.is_none_or(|pos| pos < index));
            }
            assert!(expected.next().is_none());
        }
    }
}

/// Reject a nondecreasing visit or an inconsistent link base. Neither a
/// malformed chain nor a missing predecessor is a successful lookup.
#[test]
fn reject_inconsistent_positions() {
    let key = string(0);
    let other = string(1);
    let ControlFlow::Continue(builder) = Links::prepend(key, Some(7)) else {
        panic!()
    };
    assert!(matches!(
        builder.visit(other, Some(7), Links::EMPTY),
        Err(InvalidLink)
    ));
    let ControlFlow::Continue(builder) = Links::prepend(key, Some(7)) else {
        panic!()
    };
    let ControlFlow::Continue(builder) = builder.visit(other, Some(4), Links::EMPTY).unwrap()
    else {
        panic!()
    };
    assert_eq!(builder.index(), 4);
    let ControlFlow::Break(links) = builder.visit(key, None, Links::EMPTY).unwrap() else {
        panic!()
    };
    assert_eq!(links.next(key, key, Some(7)), Ok(Some(4)));
    for previous in [None, Some(2)] {
        let error = links.next(key, key, previous).unwrap_err();
        assert_eq!(error, InvalidLink);
        assert_eq!(error.to_string(), "invalid backward property link");
    }
}
