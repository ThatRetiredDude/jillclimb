//! Realm snapshot schemas and the writers that selected them. A schema
//! identifies guest records independently of the embedder's codec.
#![no_std]

use core::error::Error;
use core::fmt;
use core::num::NonZeroU16;

use jillclimb_snapshot_layout::LayoutError;

// 0a8b205d9cce09ba1e4f197c7465f4b83d730692 on the Integrated history.
const FIRST_MODULE_WRITER: u16 = 1605;

/// Identifies the layout of every section, including changes made within a
/// single realm version. A known origin does not imply every record migrates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotOrigin {
    identity: Identity,
}

impl SnapshotOrigin {
    pub const CURRENT: Self = Self::live(RealmSchema::Standard);

    pub const fn live(schema: RealmSchema) -> Self {
        Self {
            identity: Identity::Live(schema),
        }
    }

    /// The embedder must authenticate the exact writer, the snapshot and its
    /// checkpoint together. The ordinal is the one-based first-parent index
    /// after c6f0a69 on the ancestry of 1dd79579. Counts on other branches
    /// and identifiers supplied by a guest stream cannot establish identity.
    pub fn historical(writer: u16) -> Result<Self, MigrationError> {
        Self::at(SnapshotAnchor::Original, writer)
    }

    /// The trusted host identifies the exact first-parent commit on the
    /// selected history. Recognizing a writer does not authorize its records.
    pub fn at(anchor: SnapshotAnchor, ordinal: u16) -> Result<Self, MigrationError> {
        let ordinal = NonZeroU16::new(ordinal).ok_or(MigrationError::UnknownWriter)?;
        let version = match (anchor, ordinal.get()) {
            (SnapshotAnchor::Original, 250..=313) => SnapshotVersion::V1,
            (SnapshotAnchor::Original, 314..=450) => SnapshotVersion::V2,
            (SnapshotAnchor::Original, 451..=542) => SnapshotVersion::V3,
            (SnapshotAnchor::Original, 543..=795) | (SnapshotAnchor::Stack, 743..=746) => {
                SnapshotVersion::V4
            }
            (SnapshotAnchor::Original, 796..=799) => SnapshotVersion::V5,
            (SnapshotAnchor::Original, 800..=1100) => SnapshotVersion::V8,
            (SnapshotAnchor::Original, 1101..=1305) => SnapshotVersion::V9,
            (SnapshotAnchor::Original, 1306..=1325)
            | (SnapshotAnchor::Realms, 1316..=1390)
            | (SnapshotAnchor::Integrated, 1326..=1417) => SnapshotVersion::V11,
            (SnapshotAnchor::Realms, 1391..=1465)
            | (SnapshotAnchor::Threaded, 1326..=1377)
            | (SnapshotAnchor::Integrated, 1418..=1463) => SnapshotVersion::V12,
            (SnapshotAnchor::Integrated, FIRST_MODULE_WRITER) => SnapshotVersion::V13,
            _ => return Err(MigrationError::UnknownWriter),
        };
        Ok(Self {
            identity: Identity::Historical(SnapshotRevision {
                anchor,
                ordinal,
                version,
            }),
        })
    }

    pub const fn key(self) -> Option<SnapshotRevision> {
        match self.identity {
            Identity::Live(_) => None,
            Identity::Historical(key) => Some(key),
        }
    }

    pub const fn schema(self) -> Option<RealmSchema> {
        match self.identity {
            Identity::Live(schema) => Some(schema),
            Identity::Historical(_) => None,
        }
    }

    /// Ordinal local to the authenticated anchor. Use the entire key to
    /// distinguish writers on histories that diverged before this index.
    pub const fn writer(self) -> Option<u16> {
        match self.key() {
            Some(writer) => Some(writer.ordinal()),
            None => None,
        }
    }

    /// Base section layouts. A live schema also selects its exact header
    /// and the permitted extensions to those layouts.
    pub const fn version(self) -> SnapshotVersion {
        match self.identity {
            Identity::Historical(writer) => writer.version(),
            Identity::Live(schema) => schema.version(),
        }
    }

    /// Reject records whose first writer belongs to a newer schema.
    /// Section readers still check every field and link.
    pub fn require_since(
        self,
        section: Section,
        first: SnapshotVersion,
    ) -> Result<(), MigrationError> {
        if let Some(writer) = self.key()
            && writer.version() < first
        {
            return Err(MigrationError::Record {
                section,
                at: writer.ordinal(),
                issue: MigrationIssue::WriterMismatch,
            });
        }
        Ok(())
    }

    /// Check the stream before interpreting any section layout.
    pub const fn check_header(self, header: u32) -> Result<(), MigrationError> {
        let expected = self.version();
        if header == expected.number() {
            Ok(())
        } else {
            Err(MigrationError::HeaderMismatch { expected })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Identity {
    Live(RealmSchema),
    Historical(SnapshotRevision),
}

/// A host must authenticate the complete schema with its checkpoint
/// and stream. A live schema never grants a historical writer identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RealmSchema {
    Standard,
    /// An upgraded primary realm owns a later, reciprocal Intl symbol.
    RelocatedIntl,
}

impl RealmSchema {
    /// An absent heap has the standard layout. A different variant
    /// requires its corresponding records in the validated heap.
    pub fn check_heap(self, observed: Self) -> Result<(), MigrationError> {
        if self != observed {
            return Err(self.error(Section::IntlFallback, MigrationIssue::Malformed));
        }
        Ok(())
    }

    pub const fn version(self) -> SnapshotVersion {
        match self {
            Self::Standard => SnapshotVersion::V13,
            Self::RelocatedIntl => SnapshotVersion::V14,
        }
    }

    /// Final optional edge for a verified historical primary root. It
    /// must be taken once, after the ordinary section upgrades through S13.
    pub const fn relocate(self) -> Result<Self, MigrationError> {
        match self {
            Self::Standard => Ok(Self::RelocatedIntl),
            Self::RelocatedIntl => {
                Err(self.error(Section::IntlFallback, MigrationIssue::Malformed))
            }
        }
    }

    pub const fn error(self, section: Section, issue: MigrationIssue) -> MigrationError {
        MigrationError::Live {
            schema: self,
            section,
            issue,
        }
    }
}

/// A checked index and the immutable history that gives it meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotRevision {
    ordinal: NonZeroU16,
    anchor: SnapshotAnchor,
    version: SnapshotVersion,
}

impl SnapshotRevision {
    pub const fn ordinal(self) -> u16 {
        self.ordinal.get()
    }

    pub const fn anchor(self) -> SnapshotAnchor {
        self.anchor
    }

    pub const fn version(self) -> SnapshotVersion {
        self.version
    }

    /// Identify the exact first writer of retained module jobs. Each
    /// section must still decide whether its records can be migrated.
    pub const fn is_module_history(self) -> bool {
        matches!(
            (self.anchor, self.version, self.ordinal.get()),
            (
                SnapshotAnchor::Integrated,
                SnapshotVersion::V13,
                FIRST_MODULE_WRITER
            )
        )
    }
}

/// Each anchor ends one first-parent history after c6f0a69. Shared prefixes
/// belong to their original anchor. The codec cannot select a history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotAnchor {
    /// 1dd79579bc17772adb3db37d49ca1a6e68c29527
    Original,
    /// bbee48faf9e501eab268909b8355bd640bd8c3b2
    Realms,
    /// e8e644d9b655f8aa59b5a245945e549ac9613c69
    Threaded,
    /// 609d80e910302d82d7c5e97ed00380bc870d59f1
    Stack,
    /// Primary first-parent history through 0a8b205d9cce09ba1e4f197c7465f4b83d730692.
    /// The earlier interval ends at ef0f5bf2c9493a24518ba9c78a27fab34089ca6e.
    /// Its prefix through 3ab8de89077e8d790056a0341a5f25b18ae000f1 ends at ordinal 1429.
    Integrated,
}

/// Ordered by the first realm writer. A section may impose additional
/// conditions and must validate the resulting current records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SnapshotVersion {
    V1,
    V2,
    V3,
    V4,
    V5,
    V8,
    V9,
    V11,
    V12,
    /// Retained referrers, module namespaces, evaluation and import jobs.
    V13,
    /// Relocated primary Intl key, with current layouts for all other sections.
    V14,
}

impl SnapshotVersion {
    pub const fn number(self) -> u32 {
        self.entry().0
    }

    /// The one admissible next step, ending at the current writer.
    pub const fn next(self) -> Option<Self> {
        self.entry().1
    }

    const fn entry(self) -> (u32, Option<Self>) {
        match self {
            Self::V1 => (1, Some(Self::V2)),
            Self::V2 => (2, Some(Self::V3)),
            Self::V3 => (3, Some(Self::V4)),
            Self::V4 => (4, Some(Self::V5)),
            Self::V5 => (5, Some(Self::V8)),
            Self::V8 => (8, Some(Self::V9)),
            Self::V9 => (9, Some(Self::V11)),
            Self::V11 => (11, Some(Self::V12)),
            Self::V12 => (12, Some(Self::V13)),
            Self::V13 => (13, None),
            Self::V14 => (14, None),
        }
    }
}

/// First writer of a section's local representation. This metadata
/// cannot authorize a writer or establish the validity of any fields.
#[derive(Clone, Copy)]
pub struct RecordStep {
    section: Section,
    first: u16,
}

impl RecordStep {
    pub const fn new(section: Section, first: u16) -> Self {
        Self { section, first }
    }

    pub const fn first(self) -> u16 {
        self.first
    }

    /// A historical writer must already have supported this section.
    /// Return its ordinal for local selection of the applicable layout.
    pub const fn admit(self, origin: SnapshotOrigin) -> Result<Option<u16>, MigrationError> {
        let writer = origin.writer();
        if let Some(at) = writer
            && at < self.first
        {
            return Err(MigrationError::Record {
                section: self.section,
                at,
                issue: MigrationIssue::WriterMismatch,
            });
        }
        Ok(writer)
    }

    pub const fn error(self, issue: MigrationIssue) -> MigrationError {
        MigrationError::Record {
            section: self.section,
            at: self.first,
            issue,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Realm,
    Heap,
    Intrinsics,
    Programs,
    BigInts,
    Buffers,
    Collections,
    Jobs,
    Environment,
    Suspensions,
    FormatFunction,
    IntlFallback,
    DateTimeFormat,
    NumberFormat,
    PluralRules,
    DurationFormat,
    RelativeTimeFormat,
    ListFormat,
    DisplayNames,
    Collator,
    Locale,
    Segmenter,
    Temporal,
    IteratorHelper,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationError {
    UnknownWriter,
    Live {
        schema: RealmSchema,
        section: Section,
        issue: MigrationIssue,
    },
    Layout {
        at: u16,
        cause: LayoutError,
    },
    HeaderMismatch {
        expected: SnapshotVersion,
    },
    Incompatible {
        section: Section,
        from: SnapshotVersion,
    },
    /// `at` identifies the first writer of the failing local step, or the
    /// authorized writer if the section has no admissible step.
    Record {
        section: Section,
        at: u16,
        issue: MigrationIssue,
    },
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Live {
                schema,
                section,
                issue,
            } => {
                write!(f, "snapshot {schema:?} {section:?} has {issue}")
            }
            Self::Layout { at, cause } => write!(f, "snapshot storage at writer {at}: {cause}"),
            Self::UnknownWriter => f.write_str("unknown snapshot writer"),
            Self::HeaderMismatch { expected } => write!(f, "expected snapshot {expected:?}"),
            Self::Incompatible { section, from } => {
                write!(f, "cannot upgrade snapshot {section:?} from {from:?}")
            }
            Self::Record { section, at, issue } => {
                write!(f, "snapshot {section:?} at writer {at} has {issue}")
            }
        }
    }
}

impl Error for MigrationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Layout { cause, .. } => Some(cause),
            Self::UnknownWriter
            | Self::Live { .. }
            | Self::HeaderMismatch { .. }
            | Self::Incompatible { .. }
            | Self::Record { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationIssue {
    Schema,
    DataVersion,
    LostInformation,
    Malformed,
    WriterMismatch,
}

impl fmt::Display for MigrationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Schema => "an unsupported schema",
            Self::DataVersion => "incompatible pinned data",
            Self::LostInformation => "insufficient information for a lossless upgrade",
            Self::Malformed => "a malformed record",
            Self::WriterMismatch => "a record inconsistent with the authorized writer",
        })
    }
}
