//! Historical test images. The fixture author supplies the trusted writer
//! identity and policy separately from the two untrusted snapshot streams.
#![forbid(unsafe_code)]

use jillclimb_host::Local;
use jillclimb_interpreter::{
    Atom, Budget, Checkpoint, Limit, Policy, Resource, SnapshotOrigin, SnapshotReader, Store,
    WriterLayout,
};
use jillclimb_snapshot_examples::Input;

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
