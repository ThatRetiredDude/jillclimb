//! Realm snapshot schemas and the writers that selected them. A schema
//! identifies guest records independently of the embedder's codec.
#![no_std]

use core::error::Error;
use core::fmt;
use core::num::NonZeroU16;

use jillclimb_snapshot_layout::LayoutError;

/// Identifies the layout of every section, including changes made within a
/// single realm version. A known origin does not imply every record migrates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotOrigin {
    writer: Option<NonZeroU16>,
    version: SnapshotVersion,
}

impl SnapshotOrigin {
    pub const CURRENT: Self = Self {
        writer: None,
        version: SnapshotVersion::V12,
    };

    /// The embedder must authenticate the exact writer, the snapshot and its
    /// checkpoint together. The ordinal is the one-based first-parent index
    /// after c6f0a69 on the ancestry of 1dd79579. Counts on other branches
    /// and identifiers supplied by a guest stream cannot establish identity.
    pub fn historical(writer: u16) -> Result<Self, MigrationError> {
        let writer = NonZeroU16::new(writer).ok_or(MigrationError::UnknownWriter)?;
        let version = match writer.get() {
            250..=313 => SnapshotVersion::V1,
            314..=450 => SnapshotVersion::V2,
            451..=542 => SnapshotVersion::V3,
            543..=795 => SnapshotVersion::V4,
            796..=799 => SnapshotVersion::V5,
            800..=1100 => SnapshotVersion::V8,
            1101..=1305 => SnapshotVersion::V9,
            1306..=1325 => SnapshotVersion::V11,
            _ => return Err(MigrationError::UnknownWriter),
        };
        Ok(Self {
            writer: Some(writer),
            version,
        })
    }

    pub const fn writer(self) -> Option<u16> {
        match self.writer {
            Some(writer) => Some(writer.get()),
            None => None,
        }
    }

    pub const fn version(self) -> SnapshotVersion {
        self.version
    }

    /// Check the stream before interpreting any section layout.
    pub const fn check_header(self, header: u32) -> Result<(), MigrationError> {
        if header == self.version.number() {
            Ok(())
        } else {
            Err(MigrationError::HeaderMismatch {
                expected: self.version,
            })
        }
    }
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
            Self::V12 => (12, None),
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationError {
    UnknownWriter,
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
