//! Schema transitions for the ordered scope and binding records.
#![no_std]

use core::num::NonZeroU8;

use jillclimb_snapshot_schema::{
    MigrationError, MigrationIssue, Section, SnapshotOrigin, SnapshotRevision, SnapshotVersion,
};

const CALLS_WRITER: u16 = 495;

/// The zero tag has two layouts distinguished by a flag after the parent.
/// The remaining tags have no such flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Prefix {
    Lexical,
    Receiver,
    Tagged(NonZeroU8),
}

impl Prefix {
    pub const fn tag(self) -> u8 {
        match self {
            Self::Lexical | Self::Receiver => 0,
            Self::Tagged(tag) => tag.get(),
        }
    }

    /// Advance only layouts whose remaining fields have the same meaning.
    /// The caller must still decode and check *every* field and external link.
    pub fn upgrade<E>(
        self,
        origin: SnapshotOrigin,
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Self, E>
    where
        E: From<MigrationError>,
    {
        let Some(revision) = origin.key() else {
            return Ok(self);
        };
        let writer = revision.ordinal();
        let mut schema = Schema::at(revision)?;
        if self.introduced(writer)? > schema {
            return Err(error(writer, MigrationIssue::WriterMismatch).into());
        }
        while let Some(next) = schema.next() {
            step()?;
            if self == Self::Receiver {
                match next {
                    // Old ordinary calls and modules shared tag zero. The
                    // receiver and new.target do not identify the callee.
                    Schema::Calls => {
                        return Err(error(CALLS_WRITER, MigrationIssue::LostInformation).into());
                    }
                    // TODO(anp) admit modules once retained program order is
                    // verified and supplies the missing module identity.
                    Schema::Modules => {
                        return Err(error(writer, MigrationIssue::LostInformation).into());
                    }
                    Schema::Bindings
                    | Schema::Eval
                    | Schema::Classes
                    | Schema::Derived
                    | Schema::Realms => {}
                }
            }
            schema = next;
        }
        Ok(self)
    }

    const fn introduced(self, writer: u16) -> Result<Schema, MigrationError> {
        match self {
            Self::Lexical | Self::Receiver => Ok(Schema::Bindings),
            Self::Tagged(tag) => match tag.get() {
                1..=4 => Ok(Schema::Bindings),
                5 => Ok(Schema::Eval),
                6..=8 => Ok(Schema::Calls),
                9 => Ok(Schema::Classes),
                10 => Ok(Schema::Derived),
                16 => Ok(Schema::Realms),
                11 | 12 | 17 => Ok(Schema::Modules),
                _ => Err(error(writer, MigrationIssue::Malformed)),
            },
        }
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Schema {
    Bindings,
    Eval,
    Calls,
    Classes,
    Derived,
    Realms,
    Modules,
}

impl Schema {
    /// The module layout assigns program and evaluation identities to the
    /// receiver prefix. Only its qualified writers can supply these fields.
    const fn at(revision: SnapshotRevision) -> Result<Self, MigrationError> {
        let writer = revision.ordinal();
        match revision.version() {
            SnapshotVersion::V1 if writer < 299 => Ok(Self::Bindings),
            SnapshotVersion::V1 | SnapshotVersion::V2 => Ok(Self::Eval),
            SnapshotVersion::V3 if writer < CALLS_WRITER => Ok(Self::Eval),
            SnapshotVersion::V3 => Ok(Self::Calls),
            SnapshotVersion::V4 if writer < 759 => Ok(Self::Calls),
            SnapshotVersion::V4 | SnapshotVersion::V5 => Ok(Self::Classes),
            SnapshotVersion::V8 if writer < 983 => Ok(Self::Classes),
            SnapshotVersion::V8 | SnapshotVersion::V9 | SnapshotVersion::V11 => Ok(Self::Derived),
            SnapshotVersion::V13 if revision.is_module_history() => Ok(Self::Modules),
            SnapshotVersion::V12 | SnapshotVersion::V13 | SnapshotVersion::V14 => {
                Err(error(writer, MigrationIssue::Schema))
            }
        }
    }

    const fn next(self) -> Option<Self> {
        match self {
            Self::Bindings => Some(Self::Eval),
            Self::Eval => Some(Self::Calls),
            Self::Calls => Some(Self::Classes),
            Self::Classes => Some(Self::Derived),
            Self::Derived => Some(Self::Realms),
            Self::Realms => Some(Self::Modules),
            Self::Modules => None,
        }
    }
}

const fn error(at: u16, issue: MigrationIssue) -> MigrationError {
    MigrationError::Record {
        section: Section::Environment,
        at,
        issue,
    }
}
