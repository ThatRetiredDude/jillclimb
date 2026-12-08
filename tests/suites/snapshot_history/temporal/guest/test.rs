//! Temporal guest histories at the first executable storage changes.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;
use std::path::Path;
use std::pin::pin;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm,
    Resource, SnapshotError, SnapshotMigrationError, SnapshotOrigin, SnapshotReader,
    SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::Output;
use jillclimb_snapshot_history::{Encoding, Fixture};

const DIRECTORY: &str = "tests/suites/snapshot_history/temporal/guest";
const WRITERS: &[u16] = &[739, 740, 757, 796, 808, 1101, 1306];
const SLOTS: &str = "alias.count++;
    alias.count===2 && z.instant===alias && z.timeZoneId==='-03:30' && z.offset==='-03:30' &&
    i.add({nanoseconds:1}).epochNanoseconds===0n && dur.negated().nanoseconds===10 &&
    ny.subtract({nanoseconds:1}).hour===1 && ny.hour===3;";
const ERAS: &str = "a.add({days:1}).era==='reiwa' && b.subtract({days:1}).era==='heisei' &&
    a.next.prev===a;";
const CALENDARS: &str = "leap.add({months:1}).monthCode==='M06' &&
    leap.epoch.leap===leap && leap.monthCode==='M05L';";

struct Case {
    writers: &'static [u16],
    name: &'static str,
    setup: &'static str,
    check: &'static str,
    advance: &'static str,
}

impl Case {
    fn all() -> [Self; 3] {
        let mut rows = include_str!("cases.tsv").lines();
        let cases = [
            ("slots", WRITERS, SLOTS),
            ("eras", &WRITERS[1..], ERAS),
            ("calendars", &WRITERS[2..], CALENDARS),
        ]
        .map(|(name, writers, advance)| {
            let mut fields = rows.next().unwrap().split('\t');
            let declared: Vec<u16> = fields
                .next()
                .unwrap()
                .split(',')
                .map(|n| n.parse().unwrap())
                .collect();
            assert_eq!(declared, writers);
            assert_eq!(fields.next(), Some(name));
            assert_eq!(fields.next(), Some("0"));
            let setup = fields.next().unwrap();
            let check = fields.next().unwrap();
            assert!(fields.next().is_none());
            Self {
                writers,
                name,
                setup,
                check,
                advance,
            }
        });
        assert!(rows.next().is_none());
        cases
    }

    fn compare(&self, live: &Realm<'_, Local>, policy: &Policy, codec: Encoding) {
        let mut image = Output::new(codec);
        let saved = live.snapshot(&mut image).unwrap();
        assert_eq!(saved.origin(), SnapshotOrigin::CURRENT);
        let resumed = run(pin!(Realm::restore(
            &Local,
            policy,
            &saved,
            &mut image.input()
        )))
        .unwrap();
        let check = script(self.check);
        let advance = script(self.advance);
        let clock = script("try { Temporal.Now.instant() } catch (e) { 42 }");
        let mut previous = None;
        for realm in [live, &resumed] {
            for program in [&check, &advance] {
                assert_eq!(
                    run(pin!(realm.execute(program))).unwrap(),
                    Value::Boolean(true),
                    "{}",
                    self.name
                );
            }
            let mut out = Output::new(codec);
            let after = realm.snapshot(&mut out).unwrap();
            assert!(after.budget().used(Resource::Fuel) > saved.budget().used(Resource::Fuel));
            assert_eq!(after.budget().policy(), saved.budget().policy());
            let usage: Vec<_> = Resource::ALL
                .iter()
                .map(|&r| after.budget().used(r))
                .collect();
            if let Some((bytes, used)) = &previous {
                assert!(out.bytes() == bytes, "{} output differs", self.name);
                assert_eq!(&usage, used);
            } else {
                previous = Some((out.bytes().to_vec(), usage));
            }
            assert!(matches!(
                run(pin!(realm.execute(&clock))),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Clock
                )))
            ));
        }
    }
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(pin!(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default()
    )))
    .unwrap()
}

/// Both current codecs preserve the original observations, modern calendar
/// arithmetic, DST transition, alias mutation, all counters and clock denial.
#[test]
fn current_guests() {
    for case in Case::all() {
        let setup = script(case.setup);
        for policy in [Policy::default(), Policy::permissive()] {
            for codec in [Encoding::Fixed, Encoding::Varint] {
                let live = Realm::new(&Local, &policy);
                run(pin!(live.execute(&setup))).unwrap();
                case.compare(&live, &policy, codec);
            }
        }
    }
}

/// Every genuine stream has its original budget sidecar and matching
/// codec fields. Tighter ceilings must stop restore before even the header.
#[test]
fn historical_realm_framing() {
    for case in Case::all() {
        for &writer in case.writers {
            let path = Path::new(DIRECTORY)
                .join(writer.to_string())
                .join(case.name);
            let info = fs::read_to_string(path.with_extension("checkpoint")).unwrap();
            let fixed = fs::read(path.with_extension("fixed")).unwrap();
            let varint = fs::read(path.with_extension("varint")).unwrap();
            let fixture = Fixture::new(writer, &info, &fixed, &varint);
            let saved = fixture.checkpoint();
            let fuel = saved.budget().used(Resource::Fuel);
            assert!(fuel > 0);
            assert!(saved.budget().used(Resource::MemoryBytes) > 0);
            assert_eq!(saved.budget().used(Resource::Jobs), 0);
            for codec in [Encoding::Fixed, Encoding::Varint] {
                let version = saved.origin().version();
                for (resource, max) in [
                    (Resource::Fuel, fuel - 1),
                    (Resource::SnapshotBytes, saved.bytes() - 1),
                    (Resource::SnapshotWork, 0),
                ] {
                    let mut policy = Policy::permissive();
                    policy.set(resource, Limit::Finite(max));
                    let mut input = fixture.input(codec);
                    assert!(
                        matches!(run(pin!(Realm::restore(&Local, &policy, &saved, &mut input))),
                        Err(SnapshotError::Fault(Fault::Exhausted(kind))) if kind == resource)
                    );
                    assert_eq!(input.read().unwrap(), Some(Atom::U32(version.number())));
                }
                let mut forged = Output::new(codec);
                forged.write(Atom::U32(u32::MAX)).unwrap();
                let mut input = forged.input();
                assert!(
                    matches!(run(pin!(Realm::restore(&Local, &Policy::default(), &saved, &mut input))),
                    Err(SnapshotError::Migration(SnapshotMigrationError::HeaderMismatch { expected })) if expected == version)
                );
                // TODO(anp) Replay each full historical stream when initialized
                // historical heaps can be migrated by the public API.
            }
        }
    }
}

/// Replacing the unique signed minute field with either excluded endpoint
/// rejects the whole realm. The intact image remains usable after each refusal.
#[test]
fn invalid_zone_endpoints() {
    let case = &Case::all()[0];
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let policy = Policy::permissive();
        let live = Realm::new(&Local, &policy);
        run(pin!(live.execute(&script(case.setup)))).unwrap();
        let mut out = Output::new(codec);
        let saved = live.snapshot(&mut out).unwrap();
        for minutes in [-1440_i16, 1440] {
            let mut input = out.input();
            let mut bad = Output::new(codec);
            let mut edits = 0;
            while let Some(mut field) = input.read().unwrap() {
                if field == Atom::U16((-210_i16).cast_unsigned()) {
                    field = Atom::U16(minutes.cast_unsigned());
                    edits += 1;
                }
                bad.write(field).unwrap();
            }
            assert_eq!(edits, 1);
            assert!(matches!(
                run(pin!(Realm::restore(
                    &Local,
                    &policy,
                    &saved,
                    &mut bad.input()
                ))),
                Err(SnapshotError::Invalid)
            ));
            let instance = run(pin!(Realm::restore(
                &Local,
                &policy,
                &saved,
                &mut out.input()
            )))
            .unwrap();
            assert_eq!(
                run(pin!(instance.execute(&script(case.check)))).unwrap(),
                Value::Boolean(true)
            );
        }
    }
}
