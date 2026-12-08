//! Historical test images. The fixture author supplies the trusted writer
//! identity and policy separately from the two untrusted snapshot streams.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::io;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Budget, Checkpoint, Limit, Policy, Realm, RealmSchema, Resource, SnapshotError,
    SnapshotOrigin, SnapshotReader, Store, WriterLayout,
};
use jillclimb_snapshot_examples::{Input, Output};

pub use jillclimb_snapshot_examples::Encoding;

pub struct Fixture<'a> {
    origin: SnapshotOrigin,
    budget: Budget,
    bytes: usize,
    layout: WriterLayout,
    fixed: &'a [u8],
    varint: &'a [u8],
}

impl<'a> Fixture<'a> {
    /// Require both images to match the producer's schema and byte count
    /// and to contain exactly the same fields. Metadata is test data only.
    ///
    /// # Panics
    /// Fails the test if the declared writer, sidecar or encodings disagree.
    pub fn new(writer: u16, metadata: &str, fixed: &'a [u8], varint: &'a [u8]) -> Self {
        let origin = SnapshotOrigin::historical(writer).unwrap();
        let mut lines = metadata.lines();
        let bytes = lines
            .next()
            .unwrap()
            .strip_prefix("bytes\t")
            .unwrap()
            .parse()
            .unwrap();
        let budget = budget(&mut lines);
        let layout = layout(lines);
        let fixture = Self {
            origin,
            budget,
            bytes,
            layout,
            fixed,
            varint,
        };
        fixture.compare();
        fixture
    }

    pub fn budget(&self) -> &Budget {
        &self.budget
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn origin(&self) -> SnapshotOrigin {
        self.origin
    }

    pub fn input(&self, encoding: Encoding) -> Input<'_> {
        let bytes = match encoding {
            Encoding::Fixed => self.fixed,
            Encoding::Varint => self.varint,
        };
        Input::new(encoding, bytes)
    }

    /// Supply the saved counters, layout and writer separately from guest data.
    ///
    /// # Panics
    /// Fails the test if the declared checkpoint cannot be reconstructed.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint::from_historical_parts(
            &Local,
            &self.budget,
            self.bytes,
            self.origin,
            self.layout.clone(),
        )
        .unwrap()
    }

    /// Upgrade an authentic image and reopen it using the other codec.
    /// Run the same continuation on each realm and compare their final states.
    ///
    /// # Errors
    /// Returns the historical restore error before running either continuation.
    ///
    /// # Panics
    /// After a successful restore, fails the test on any unsuccessful step
    /// or change in accounting apart from a nonempty heap's live storage size.
    pub fn upgrade(
        &self,
        encoding: Encoding,
        follow: impl Fn(&Realm<'_, Local>),
    ) -> Result<(), SnapshotError<TryReserveError, io::Error>> {
        let upgraded = restore(&self.checkpoint(), self.input(encoding))?;
        self.check_round_trip(&upgraded, encoding, follow);
        Ok(())
    }

    fn check_round_trip(
        &self,
        upgraded: &Realm<'_, Local>,
        encoding: Encoding,
        follow: impl Fn(&Realm<'_, Local>),
    ) {
        let mut current = Output::new(alternate(encoding));
        let saved = upgraded.snapshot(&mut current).unwrap();
        let schema =
            if self.origin.writer() == Some(1306) && self.budget.used(Resource::MemoryBytes) != 0 {
                RealmSchema::RelocatedIntl
            } else {
                RealmSchema::Standard
            };
        assert_eq!(saved.origin(), SnapshotOrigin::live(schema));
        assert_eq!(saved.budget().policy(), self.budget.policy());
        for &resource in Resource::ALL {
            let original = self.budget.used(resource);
            if resource != Resource::MemoryBytes || original == 0 {
                assert_eq!(saved.budget().used(resource), original, "{resource:?}");
            }
        }
        let resumed = restore(&saved, current.input()).unwrap();
        follow(upgraded);
        follow(&resumed);
        let mut first = Output::new(encoding);
        let before = upgraded.snapshot(&mut first).unwrap();
        let mut second = Output::new(encoding);
        let after = resumed.snapshot(&mut second).unwrap();
        assert_eq!(first.bytes(), second.bytes());
        assert_eq!(before.bytes(), after.bytes());
        assert_eq!(before.budget().policy(), after.budget().policy());
        for &resource in Resource::ALL {
            assert_eq!(
                before.budget().used(resource),
                after.budget().used(resource),
                "{resource:?}"
            );
        }
    }

    fn compare(&self) {
        let mut fixed = self.input(Encoding::Fixed);
        let mut varint = self.input(Encoding::Varint);
        let header = Some(Atom::U32(self.origin.version().number()));
        assert_eq!(fixed.read().unwrap(), header);
        assert_eq!(varint.read().unwrap(), header);
        let mut bytes = 4;
        while let Some(field) = fixed.read().unwrap() {
            assert_eq!(varint.read().unwrap(), Some(field));
            bytes += match field {
                Atom::U8(_) => 1,
                Atom::U16(_) => 2,
                Atom::U32(_) => 4,
                Atom::U64(_) => 8,
            };
        }
        assert!(varint.read().unwrap().is_none());
        assert_eq!(bytes, self.bytes);
    }
}

/// Use the other example codec without changing the schema or authority.
pub const fn alternate(encoding: Encoding) -> Encoding {
    match encoding {
        Encoding::Fixed => Encoding::Varint,
        Encoding::Varint => Encoding::Fixed,
    }
}

// Poll one restore at a time. Even an unlimited request must retain the
// authenticated writer's policy.
fn restore(
    saved: &Checkpoint,
    mut input: Input<'_>,
) -> Result<Realm<'static, Local>, SnapshotError<TryReserveError, io::Error>> {
    run(Realm::restore(
        &Local,
        &Policy::permissive(),
        saved,
        &mut input,
    ))
}

/// Read one line of typed fields from an archived record producer.
///
/// # Panics
/// Fails the test if the width or numeric value is invalid.
pub fn record_fields(line: &str) -> Vec<Atom> {
    let mut fields = Vec::new();
    for unit in line.split_ascii_whitespace() {
        let (tag, number) = unit.strip_suffix(')').unwrap().split_once('(').unwrap();
        fields.push(match tag {
            "U8" => Atom::U8(number.parse().unwrap()),
            "U16" => Atom::U16(number.parse().unwrap()),
            "U32" => Atom::U32(number.parse().unwrap()),
            "U64" => Atom::U64(number.parse().unwrap()),
            _ => panic!("unexpected archive field"),
        });
    }
    fields
}

fn budget(lines: &mut std::str::Lines<'_>) -> Budget {
    let mut policy = Policy::default();
    let mut usage = Vec::new();
    for &resource in Resource::ALL {
        let mut entry = lines.next().unwrap().split('\t');
        assert_eq!(entry.next().unwrap(), format!("{resource:?}"));
        let used = entry.next().unwrap().parse().unwrap();
        let limit = match entry.next().unwrap() {
            "unlimited" => Limit::Unlimited,
            n => Limit::Finite(n.parse().unwrap()),
        };
        assert!(entry.next().is_none());
        policy.set(resource, limit);
        usage.push((resource, used));
    }
    let mut budget = Budget::new(&policy);
    for (resource, used) in usage {
        budget.charge(&Local, resource, used).unwrap();
    }
    assert_eq!(budget.used(Resource::HostOperations), 0);
    budget
}

fn layout(lines: std::str::Lines<'_>) -> WriterLayout {
    let mut layout = WriterLayout::empty();
    for entry in lines {
        let (name, size) = entry.split_once('\t').unwrap();
        let store = match name {
            "HeapSlot" => Store::Heap,
            "EnvironmentSlot" => Store::Environment,
            "JobSlot" => Store::Jobs,
            "ProgramSlot" => Store::Programs,
            "Value" => Store::Values,
            "BufferSlot" => Store::Buffers,
            "CollectionSlot" => Store::Collections,
            "SuspensionSlot" => Store::Frames,
            _ => panic!("unknown writer layout field"),
        };
        let width = size.parse().unwrap();
        assert_eq!(layout.width(store), 0);
        assert!(width > 0);
        layout.set(store, width);
    }
    for required in [
        Store::Heap,
        Store::Environment,
        Store::Jobs,
        Store::Programs,
        Store::Values,
    ] {
        assert!(layout.width(required) > 0);
    }
    layout
}
