//! Check every root placement against the canonical writer inventory.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::mem::size_of;

use jillclimb_intrinsic::{Intrinsic, IteratorField};
use jillclimb_realm_roots::{Extension, IntlRoot, Population, first_field};
use jillclimb_snapshot::{
    MigrationError, MigrationIssue, RealmSchema, Section, SnapshotAnchor, SnapshotOrigin,
};

const CONTENT: &str = include_str!("writers.tsv");

/// Each original slot keeps its identifier through every extension.
/// Newly allocated roots and the history pair are outside that domain.
#[test]
fn all_root_schemas() {
    let mut count = 0;
    let mut last = 1325;
    for row in CONTENT
        .lines()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let fields: Vec<_> = row.split('\t').collect();
        let [first, sha, originals, symbols, adjacent] = fields.as_slice() else {
            panic!("invalid ledger");
        };
        assert_eq!(sha.len(), 40);
        assert!(sha.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(*symbols, "15");
        let first: u16 = first.parse().unwrap();
        let originals: u16 = originals.parse().unwrap();
        let adjacent: bool = adjacent.parse().unwrap();
        assert!(first <= last);
        for writer in first..=last {
            count += 1;
            let origin = SnapshotOrigin::historical(writer).unwrap();
            let plan = Extension::plan(origin, 8192).unwrap();
            if adjacent {
                assert_eq!(plan, None);
                continue;
            }
            let extension = plan.unwrap();
            assert_eq!(extension.start(), 8192);
            assert_eq!(extension.prefix(), originals);
            assert_eq!(Extension::read(originals, 8192), Some(extension));
            let expected = match writer {
                250..=1056 => Some(Population::Objects(extension)),
                1057..=1094 => Some(Population::Results),
                1095..=1296 => None,
                _ => panic!("unexpected detached root table"),
            };
            assert_eq!(extension.population(writer), expected);
            let roots = extension.roots().unwrap();
            let old = usize::from(originals);
            assert_eq!(roots, 8194..8194 + 172 - old);
            for root in 0..172 {
                let slot = extension.intrinsic(root).unwrap();
                assert_eq!(extension.ordinal(slot), Some(root));
                if root < old {
                    assert_eq!(slot, root);
                } else {
                    assert!(roots.contains(&slot));
                }
            }
            for symbol in 0..15 {
                assert_eq!(extension.ordinal(old + symbol), Some(172 + symbol));
            }
            for other in [old + 15, 8191, 8192, 8193, roots.end, usize::MAX] {
                assert_eq!(extension.ordinal(other), None);
            }
            assert_eq!(extension.intrinsic(172), None);
        }
        last = first - 1;
    }
    assert_eq!(count, 1076);
    assert_eq!(last, 249);
    assert_eq!(Extension::plan(SnapshotOrigin::CURRENT, 0), Ok(None));
    assert!(size_of::<Option<Extension>>() <= 8);
}

/// Unknown prefixes, overlaps and unrepresentable lengths fail even
/// without optional quotas. Only the validated placement enters the heap.
#[test]
fn reject_malformed_roots() {
    for prefix in [0, 85, 95, 149, 173, u16::MAX] {
        assert_eq!(Extension::read(prefix, 8192), None);
    }
    let origin = SnapshotOrigin::historical(250).unwrap();
    for start in [0, 83, 84, 98, u32::MAX - 89, u32::MAX] {
        assert_eq!(Extension::read(84, start), None);
        assert_eq!(
            Extension::plan(origin, start),
            Err(MigrationError::Record {
                section: Section::Intrinsics,
                at: 250,
                issue: MigrationIssue::Malformed,
            })
        );
    }
    for start in [99, u32::MAX - 90] {
        let ext = Extension::read(84, start).unwrap();
        assert_eq!(ext.roots().unwrap().len(), 88);
    }
}

/// The later histories already contain all roots and `RegExp` history. Their
/// private Intl keys, when present, may only precede the original object.
#[test]
fn qualified_root_layouts() {
    for (anchor, start, end, first_key) in [
        (SnapshotAnchor::Original, 1297, 1325, None),
        (SnapshotAnchor::Realms, 1316, 1465, Some(1387)),
        (SnapshotAnchor::Threaded, 1326, 1377, Some(1326)),
        (SnapshotAnchor::Integrated, 1326, 1463, Some(1418)),
    ] {
        for at in start..=end {
            let origin = SnapshotOrigin::at(anchor, at).unwrap();
            assert_eq!(Extension::plan(origin, 8192), Ok(None));
            let schema = IntlRoot::at(origin);
            let mismatch = MigrationError::Record {
                section: Section::IntlFallback,
                at,
                issue: MigrationIssue::WriterMismatch,
            };
            if first_key.is_some_and(|first| at >= first) {
                assert_eq!(schema, IntlRoot::Adjacent(at));
                assert_eq!(schema.keyed_object(), Ok(()));
            } else {
                assert_eq!(schema, IntlRoot::Ordinary(at));
                assert_eq!(schema.keyed_object(), Err(mismatch));
            }
            assert_eq!(schema.appended_symbol(), Err(mismatch));
        }
    }
    let current = IntlRoot::at(SnapshotOrigin::CURRENT);
    assert_eq!(current, IntlRoot::Current);
    assert_eq!(current.keyed_object(), Ok(()));
    assert_eq!(
        current.appended_symbol(),
        Err(MigrationError::Live {
            schema: RealmSchema::Standard,
            section: Section::IntlFallback,
            issue: MigrationIssue::WriterMismatch,
        })
    );
    let relocated = IntlRoot::at(SnapshotOrigin::live(RealmSchema::RelocatedIntl));
    assert_eq!(relocated, IntlRoot::Relocated);
    assert_eq!(relocated.keyed_object(), Ok(()));
    assert_eq!(relocated.appended_symbol(), Ok(()));
}

/// All four early branch writers retain the original symbol positions.
/// Appending history and new roots must leave those positions untouched.
#[test]
fn early_branch_slots() {
    for at in 743..=746 {
        let origin = SnapshotOrigin::at(SnapshotAnchor::Stack, at).unwrap();
        assert_eq!(
            Extension::plan(origin, 170),
            Err(MigrationError::Record {
                section: Section::Intrinsics,
                at,
                issue: MigrationIssue::Malformed,
            })
        );
        let extension = Extension::plan(origin, 171).unwrap().unwrap();
        assert_eq!(extension.prefix(), 156);
        assert_eq!(extension.roots(), Some(173..189));
        assert_eq!(extension.ordinal(156), Some(172));
        assert_eq!(extension.ordinal(170), Some(186));
        assert_eq!(extension.ordinal(171), None);
        assert_eq!(extension.ordinal(172), None);
        assert_eq!(extension.ordinal(173), Some(156));
        assert_eq!(extension.ordinal(188), Some(171));
        assert_eq!(
            extension.population(at),
            Some(Population::Objects(extension))
        );
        assert_eq!(IntlRoot::at(origin), IntlRoot::Ordinary(at));
    }
}

/// Fourteen methods already had identities before they acquired roots.
/// A restore must retain their objects even after a property is replaced.
#[test]
fn retained_methods() {
    let origin = SnapshotOrigin::historical(250).unwrap();
    let early = Extension::plan(origin, 99).unwrap().unwrap();
    let methods = [
        Intrinsic::ArrayValues,
        Intrinsic::BigIntToString,
        Intrinsic::PromiseResolve,
        Intrinsic::ReflectDefineProperty,
        Intrinsic::ReflectDeleteProperty,
        Intrinsic::ReflectGet,
        Intrinsic::ReflectGetOwnPropertyDescriptor,
        Intrinsic::ReflectGetPrototypeOf,
        Intrinsic::ReflectHas,
        Intrinsic::ReflectIsExtensible,
        Intrinsic::ReflectOwnKeys,
        Intrinsic::ReflectPreventExtensions,
        Intrinsic::ReflectSet,
        Intrinsic::ReflectSetPrototypeOf,
    ];
    for &name in Intrinsic::ALL {
        let expected = name.index() < 84 || methods.contains(&name);
        assert_eq!(early.retains(name), expected);
    }
    let population = early.population(250).unwrap();
    assert_eq!(population.work(172), 172);
}

/// Writers with all object roots may still need two iterator result
/// names. Their work charge is independent of the declaration count.
#[test]
fn iterator_spelling_work() {
    assert_eq!(first_field(IteratorField::Next), 250);
    assert_eq!(first_field(IteratorField::Return), 259);
    assert_eq!(first_field(IteratorField::Throw), 259);
    assert_eq!(first_field(IteratorField::Done), 1095);
    assert_eq!(first_field(IteratorField::Value), 1095);
    let origin = SnapshotOrigin::historical(1094).unwrap();
    let extension = Extension::plan(origin, 187).unwrap().unwrap();
    assert_eq!(extension.prefix(), 172);
    let remaining = extension.population(1094).unwrap();
    assert_eq!(remaining, Population::Results);
    assert_eq!(remaining.work(0), 2);
    assert_eq!(remaining.work(172), 2);
    let next = SnapshotOrigin::historical(1095).unwrap();
    let extension = Extension::plan(next, 187).unwrap().unwrap();
    assert_eq!(extension.population(1095), None);
}
