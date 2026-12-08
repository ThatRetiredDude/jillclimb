//! Public replay and framing of real historical idle realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Checkpoint, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, RealmSchema,
    Resource, SnapshotAnchor, SnapshotError, SnapshotMigrationError, SnapshotMigrationIssue,
    SnapshotOrigin, SnapshotReader, SnapshotRecordError, SnapshotSection, SnapshotVersion,
    SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::Output;
use jillclimb_snapshot_history::{Encoding, Fixture, alternate};

const DIRECTORY: &str = "tests/suites/snapshot_history/realms";

const RELOCATED: RealmSchema = RealmSchema::RelocatedIntl;
const MARKER: Atom = Atom::U32(14);

struct Scenario<'a> {
    writers: &'a str,
    stem: &'a str,
    jobs: usize,
    setup: &'a str,
    check: &'a str,
}

impl<'a> Scenario<'a> {
    fn parse(line: &'a str) -> Self {
        let mut fields = line.split('\t');
        let writers = fields.next().unwrap();
        let stem = fields.next().unwrap();
        let jobs = fields.next().unwrap().parse().unwrap();
        let setup = fields.next().unwrap();
        let check = fields.next().unwrap();
        assert!(fields.next().is_none());
        Self {
            writers,
            stem,
            jobs,
            setup,
            check,
        }
    }

    fn finish(&self, instance: &Realm<'_, Local>) {
        for _ in 0..self.jobs {
            assert!(run(instance.run_next_job()).unwrap());
        }
        assert!(!run(instance.run_next_job()).unwrap());
        let check = run(compile(
            &Local,
            self.check,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        assert_eq!(
            run(instance.execute(&check)).unwrap(),
            Value::Boolean(true),
            "{}",
            self.stem
        );
    }

    fn replay(&self, writer: u16) {
        let path = Path::new(DIRECTORY)
            .join(writer.to_string())
            .join(self.stem);
        let metadata = fs::read_to_string(path.with_extension("checkpoint")).unwrap();
        let fixed = fs::read(path.with_extension("fixed")).unwrap();
        let varint = fs::read(path.with_extension("varint")).unwrap();
        let history = Fixture::new(writer, &metadata, &fixed, &varint);
        let saved = history.checkpoint();
        let budget = history.budget();
        assert_eq!(history.origin(), saved.origin());
        assert_eq!(history.bytes(), saved.bytes());
        assert_eq!(budget.policy(), saved.budget().policy());
        for &resource in Resource::ALL {
            assert_eq!(budget.used(resource), saved.budget().used(resource));
        }
        assert!(budget.used(Resource::Fuel) > 0);
        assert_eq!(budget.used(Resource::Jobs), usize::from(self.jobs != 0));
        let setup = run(compile(
            &Local,
            self.setup,
            CompileOptions::default(),
            budget.policy(),
        ))
        .unwrap();
        let fresh = Realm::new(&Local, budget.policy());
        run(fresh.execute(&setup)).unwrap();
        for codec in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(codec);
            let modern = fresh.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &Local,
                budget.policy(),
                &modern,
                &mut out.input(),
            ))
            .unwrap();
            self.finish(&restored);
            Self::check_admission(&history, codec);
            // TODO(anp) Admit the earlier populated heaps once their
            // different intrinsic roots and references can be upgraded.
            if self.stem == "spent" || writer == 1306 {
                self.check_spent_limits(&history, codec);
                history.upgrade(codec, |realm| self.finish(realm)).unwrap();
            }
            if self.stem == "descriptor" && writer == 1306 {
                let other = Fixture::new(1307, &metadata, &fixed, &varint);
                assert!(matches!(
                    other.upgrade(codec, |_| panic!("unadmitted writer")),
                    Err(SnapshotError::Migration(SnapshotMigrationError::Record {
                        section: SnapshotSection::Realm,
                        at: 1307,
                        issue: SnapshotMigrationIssue::Schema,
                    }))
                ));
            }
        }
        self.finish(&fresh);
    }

    fn check_admission(history: &Fixture<'_>, codec: Encoding) {
        let checkpoint = history.checkpoint();
        let spent = history.budget().used(Resource::Fuel);
        let version = history.origin().version();
        let steps = std::iter::successors(version.next(), |v| v.next()).count();
        for (resource, ceiling) in [
            (Resource::Fuel, spent - 1),
            (Resource::SnapshotBytes, history.bytes() - 1),
            (Resource::SnapshotWork, steps),
        ] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(ceiling));
            let mut input = history.input(codec);
            let result = run(Realm::restore(&Local, &policy, &checkpoint, &mut input));
            assert!(
                matches!(result, Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource)
            );
            if resource != Resource::SnapshotWork {
                assert_eq!(input.read().unwrap(), Some(Atom::U32(version.number())));
            }
        }
        // No skipped, future or current schema can substitute for this producer.
        for forged in [
            6,
            7,
            10,
            u32::MAX,
            SnapshotOrigin::CURRENT.version().number(),
        ] {
            let mut image = Output::new(codec);
            image.write(Atom::U32(forged)).unwrap();
            let result = run(Realm::restore(
                &Local,
                &Policy::permissive(),
                &checkpoint,
                &mut image.input(),
            ));
            assert!(matches!(
                result,
                Err(SnapshotError::Migration(SnapshotMigrationError::HeaderMismatch { expected }))
                    if expected == version
            ));
        }
    }

    fn check_spent_limits(&self, history: &Fixture<'_>, codec: Encoding) {
        let checkpoint = history.checkpoint();
        let spent = history.budget().used(Resource::Fuel);
        assert_eq!(
            history.budget().used(Resource::MemoryBytes) == 0,
            self.stem == "spent"
        );
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(spent));
        let exhausted = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut history.input(codec),
        ))
        .unwrap();
        // The new checkpoint must carry the *stricter* ceiling even when
        // the next host changes codec and asks for unlimited execution.
        let other = alternate(codec);
        let mut out = Output::new(other);
        let restricted = exhausted.snapshot(&mut out).unwrap();
        assert_eq!(restricted.budget().used(Resource::Fuel), spent);
        assert_eq!(
            restricted.budget().policy().limit(Resource::Fuel),
            Limit::Finite(spent)
        );
        let resumed = run(Realm::restore(
            &Local,
            &Policy::permissive(),
            &restricted,
            &mut out.input(),
        ))
        .unwrap();
        let script = run(compile(
            &Local,
            self.check,
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        for instance in [&exhausted, &resumed] {
            assert!(matches!(
                run(instance.execute(&script)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        }

        // The historical size fits exactly but the additional current
        // fields do not. A failed export must leave the idle realm usable.
        assert!(restricted.bytes() > history.bytes());
        let mut policy = Policy::permissive();
        policy.set(Resource::SnapshotBytes, Limit::Finite(history.bytes()));
        let bounded = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut history.input(codec),
        ))
        .unwrap();
        assert!(matches!(
            bounded.snapshot(&mut Output::new(other)),
            Err(SnapshotError::Fault(Fault::Exhausted(
                Resource::SnapshotBytes
            )))
        ));
        self.finish(&bounded);
    }
}

struct LiveImage {
    fields: Vec<Atom>,
    checkpoint: Checkpoint,
    encoding: Encoding,
}

impl LiveImage {
    fn capture(realm: &Realm<'_, Local>, encoding: Encoding) -> Self {
        let mut out = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut out).unwrap();
        let mut input = out.input();
        let mut fields = Vec::new();
        while let Some(atom) = input.read().unwrap() {
            fields.push(atom);
        }
        Self {
            fields,
            checkpoint,
            encoding,
        }
    }

    fn relocated(codec: Encoding) -> Self {
        let realm = migrated_descriptor(codec, &Policy::default());
        let image = Self::capture(&realm, alternate(codec));
        assert_eq!(image.checkpoint.origin(), SnapshotOrigin::live(RELOCATED));
        assert_eq!(image.fields[0], MARKER);
        image
    }

    // Grant a matching byte extent so these adversarial controls reach
    // the section reader. Never derive trusted metadata this way in a host.
    fn frame(&self, fields: &[Atom], schema: RealmSchema) -> (Checkpoint, Output) {
        let mut out = Output::new(self.encoding);
        let mut bytes = 0;
        for &field in fields {
            out.write(field).unwrap();
            bytes += match field {
                Atom::U8(_) => 1,
                Atom::U16(_) => 2,
                Atom::U32(_) => 4,
                Atom::U64(_) => 8,
            };
        }
        let saved =
            Checkpoint::from_live_parts(&Local, self.checkpoint.budget(), bytes, schema).unwrap();
        (saved, out)
    }

    fn reject(
        &self,
        fields: &[Atom],
        schema: RealmSchema,
        section: SnapshotSection,
        issue: SnapshotMigrationIssue,
    ) {
        let (saved, out) = self.frame(fields, schema);
        let result = run(Realm::restore(
            &Local,
            &Policy::default(),
            &saved,
            &mut out.input(),
        ));
        let Err(SnapshotError::Migration(error)) = result else {
            panic!("unexpected admission result {:?}", result.err());
        };
        assert_eq!(
            error,
            SnapshotMigrationError::Live {
                schema,
                section,
                issue
            }
        );
    }

    fn reject_symbol(&self, fields: &[Atom]) {
        self.reject(
            fields,
            RELOCATED,
            SnapshotSection::IntlFallback,
            SnapshotMigrationIssue::Malformed,
        );
    }
}

fn migrated_descriptor(codec: Encoding, ceiling: &Policy) -> Realm<'static, Local> {
    let path = Path::new(DIRECTORY).join("1306/descriptor");
    let metadata = fs::read_to_string(path.with_extension("checkpoint")).unwrap();
    let fixed = fs::read(path.with_extension("fixed")).unwrap();
    let varint = fs::read(path.with_extension("varint")).unwrap();
    let history = Fixture::new(1306, &metadata, &fixed, &varint);
    run(Realm::restore(
        &Local,
        ceiling,
        &history.checkpoint(),
        &mut history.input(codec),
    ))
    .unwrap()
}

/// The original ancestry has images in every schema through V11. Its
/// successor is the separately authenticated integrated V12 writer.
#[test]
fn every_origin_has_an_image() {
    let mut versions = include_str!("versions.tsv").lines();
    assert_eq!(
        versions.next().unwrap(),
        "version\tintroduced\twriter\tcommit\tbytecode\toverlay"
    );
    let mut expected = SnapshotVersion::V1;
    let mut previous = None;
    let mut origins = Vec::new();
    for line in versions {
        let fields: Vec<_> = line.split('\t').collect();
        let [number, introduced, writer, sha, bytecode, overlay] = *fields.as_slice() else {
            panic!("invalid writer ledger")
        };
        let writer = writer.parse::<u16>().unwrap();
        let version = SnapshotOrigin::historical(writer).unwrap().version();
        assert_eq!(number.parse::<u32>().unwrap(), version.number());
        if previous != Some((version, introduced)) {
            assert_eq!(version, expected);
            expected = version.next().unwrap();
            previous = Some((version, introduced));
        }
        for hash in [introduced, sha] {
            assert_eq!(hash.len(), 40);
            assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
        assert!(bytecode.parse::<u32>().unwrap() > 0);
        assert_eq!(overlay, if writer == 796 { "format" } else { "none" });
        origins.push(writer);
    }
    assert!(origins.windows(2).all(|pair| pair[0] < pair[1]));
    let integrated = SnapshotOrigin::at(SnapshotAnchor::Integrated, 1418).unwrap();
    assert_eq!(expected, integrated.version());
    assert_eq!(expected, SnapshotVersion::V12);
    // TODO(anp) Add the authenticated V12 images in the integrated history.
    assert_eq!(expected.next(), Some(SnapshotOrigin::CURRENT.version()));
    let mut covered = Vec::new();
    for entry in include_str!("cases.tsv").lines() {
        let case = Scenario::parse(entry);
        for writer in case.writers.split(',') {
            let writer = writer.parse::<u16>().unwrap();
            assert!(origins.contains(&writer));
            if case.stem == "spent" {
                covered.push(writer);
            }
        }
    }
    assert_eq!(origins, covered);
}

/// Every receipt preserves old counters and rejects a forged header or
/// insufficient budget. Empty realms and the first schema-11 descriptor
/// must also survive migration, a codec change and guest execution.
#[test]
fn historical_scenarios() {
    for entry in include_str!("cases.tsv").lines() {
        let case = Scenario::parse(entry);
        for writer in case.writers.split(',') {
            case.replay(writer.parse().unwrap());
        }
    }
}

/// Both codecs can agree on a malformed V1 heap-presence flag.
/// Preserve the precise restore error and never invoke the continuation.
#[test]
fn an_invalid_historical_flag_cannot_publish_a_realm() {
    let metadata = fs::read_to_string(Path::new(DIRECTORY).join("266/spent.checkpoint")).unwrap();
    let mut fixed = Output::new(Encoding::Fixed);
    let mut varint = Output::new(Encoding::Varint);
    for field in [Atom::U32(1), Atom::U8(2), Atom::U32(0), Atom::U32(0)] {
        fixed.write(field).unwrap();
        varint.write(field).unwrap();
    }
    let forged = Fixture::new(266, &metadata, fixed.bytes(), varint.bytes());
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let result = forged.upgrade(codec, |_| panic!("invalid image reached continuation"));
        assert!(matches!(
            result,
            Err(SnapshotError::Record(SnapshotRecordError::Flag))
        ));
    }
}

/// Both codecs must agree with trusted variant and size metadata. A
/// standard realm, including an empty one, has no relocated symbol.
#[test]
fn schema_selection_requires_a_matching_image() {
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &Policy::default());
        let script = run(compile(
            &Local,
            "const o={}; o.self=o; o===o.self",
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        for initialized in [false, true] {
            if initialized {
                assert_eq!(run(realm.execute(&script)).unwrap(), Value::Boolean(true));
            }
            let mut image = LiveImage::capture(&realm, codec);
            assert_eq!(image.fields[0], Atom::U32(13));
            assert_eq!(image.checkpoint.origin(), SnapshotOrigin::CURRENT);
            image.fields[0] = MARKER;
            image.reject_symbol(&image.fields);
        }
        let image = LiveImage::relocated(codec);
        let (saved, out) = image.frame(&image.fields, RELOCATED);
        assert_eq!(saved.bytes(), image.checkpoint.bytes());
        let mut policy = Policy::default();
        policy.set(Resource::SnapshotBytes, Limit::Finite(saved.bytes() - 1));
        let mut input = out.input();
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &saved, &mut input)),
            Err(SnapshotError::Fault(Fault::Exhausted(
                Resource::SnapshotBytes
            )))
        ));
        assert_eq!(input.read().unwrap(), Some(MARKER));
        policy.set(Resource::SnapshotBytes, Limit::Finite(saved.bytes()));
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        let replay = LiveImage::capture(&restored, codec);
        assert_eq!(replay.fields, image.fields);
        for &resource in Resource::ALL {
            assert_eq!(
                replay.checkpoint.budget().used(resource),
                saved.budget().used(resource)
            );
        }
        let standard =
            Checkpoint::from_trusted_parts(&Local, saved.budget(), saved.bytes()).unwrap();
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &standard, &mut out.input())),
            Err(SnapshotError::Version)
        ));
        let mut other = image.fields.clone();
        for forged in [Atom::U32(15), Atom::U32(u32::MAX), Atom::U32(13)] {
            other[0] = forged;
            image.reject(
                &other,
                RELOCATED,
                SnapshotSection::Realm,
                SnapshotMigrationIssue::WriterMismatch,
            );
        }
        image.reject(
            &other,
            RealmSchema::Standard,
            SnapshotSection::IntlFallback,
            SnapshotMigrationIssue::WriterMismatch,
        );
    }
}

/// A marker must be unique and reciprocal with the original Intl root.
/// No ordinary, dangling or forged symbol can supply this private identity.
#[test]
fn relocated_symbols_require_exact_reciprocal_links() {
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let image = LiveImage::relocated(codec);
        let marker = [Atom::U8(92), Atom::U32(246), Atom::U32(4906)];
        let slot = image.fields.windows(3).position(|w| w == marker).unwrap();
        for (offset, values) in [(1, [0, 245, 4907, u32::MAX]), (2, [0, 246, 4907, u32::MAX])] {
            for value in values {
                let mut fields = image.fields.clone();
                fields[slot + offset] = Atom::U32(value);
                image.reject_symbol(&fields);
            }
        }
        let mut duplicate = image.fields.clone();
        let count = duplicate
            .iter()
            .position(|field| *field == Atom::U32(4908))
            .unwrap();
        duplicate[count] = Atom::U32(4909);
        duplicate.splice(slot + 3..slot + 3, marker);
        image.reject_symbol(&duplicate);
        let mut ordinary = image.fields.clone();
        ordinary[slot] = Atom::U8(2);
        ordinary[slot + 1] = Atom::U8(1);
        image.reject_symbol(&ordinary);
        let mut other = image.fields.clone();
        let key = other
            .windows(2)
            .position(|w| w == [Atom::U8(84), Atom::U32(4907)])
            .unwrap();
        other[key + 1] = Atom::U32(245);
        image.reject_symbol(&other);
        let description: Vec<_> = "IntlLegacyConstructedSymbol"
            .encode_utf16()
            .map(Atom::U16)
            .collect();
        let mut wrong = image.fields.clone();
        let name = wrong
            .windows(description.len())
            .position(|w| w == description)
            .unwrap();
        wrong[name] = Atom::U16(u16::from(b'U'));
        image.reject_symbol(&wrong);
    }
}

/// Legacy formatters retain one unregistered key even after the global
/// Intl binding changes. Guest properties keyed by it survive both codecs.
#[test]
fn legacy_formatters_share_the_migrated_symbol() {
    let setup = run(compile(
        &Local,
        r"
        var N = Intl.NumberFormat, first = Object.create(N.prototype);
        N.call(first, 'en', {minimumFractionDigits: 1});
        var legacy = Object.getOwnPropertySymbols(first)[0];
        b[legacy] = first;
        Intl = {};
        legacy.description === 'IntlLegacyConstructedSymbol' &&
            Symbol.keyFor(legacy) === undefined && legacy !== Symbol(legacy.description)
        ",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        r"
        var second = Object.create(N.prototype);
        N.call(second, 'en', {minimumFractionDigits: 2});
        a[key] === b && b.read === b && b[legacy] === first &&
            Object.getOwnPropertySymbols(second)[0] === legacy &&
            first.format(7) === '7.0' && second.format(7) === '7.00'
        ",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for ceiling in [Policy::default(), Policy::permissive()] {
        for codec in [Encoding::Fixed, Encoding::Varint] {
            let migrated = migrated_descriptor(codec, &ceiling);
            assert_eq!(run(migrated.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut out = Output::new(alternate(codec));
            let checkpoint = migrated.snapshot(&mut out).unwrap();
            assert_eq!(checkpoint.origin(), SnapshotOrigin::live(RELOCATED));
            let resumed = run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for current in [&migrated, &resumed] {
                assert_eq!(run(current.execute(&check)).unwrap(), Value::Boolean(true));
            }
        }
    }
}
