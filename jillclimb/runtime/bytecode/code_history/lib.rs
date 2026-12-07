//! Persisted versions of the instruction set and the records it accepts.
//! The embedder chooses and versions the transport encoding independently.
#![no_std]

use core::error::Error;
use core::fmt;

use jillclimb_snapshot_schema::{SnapshotAnchor, SnapshotRevision};

// Only edges between actual writers. Keep identities and instruction sites
// stable across these upgrades. Never infer an edge across a missing version.
macro_rules! edges {
    ($($name:ident : $from:literal => $to:literal,)+) => {
        const EDGES: &[Step] = &[$(Step::$name,)+];

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Step {
            $($name,)+
        }

        impl Step {
            pub const fn from(self) -> u32 {
                match self { $(Self::$name => $from,)+ }
            }

            pub const fn to(self) -> u32 {
                match self { $(Self::$name => $to,)+ }
            }
        }
    };
}

pub const BYTECODE_VERSION: u32 = 15;
const FIRST_IMAGE: u32 = 2;
const FIRST_CACHE: u32 = 4;

edges! {
    References: 2 => 3,
    LexicalDepth: 3 => 4,
    PrivateNames: 4 => 5,
    ModuleOrigin: 5 => 6,
    StrictAssignments: 6 => 7,
    SuperProperties: 7 => 8,
    DerivedClasses: 8 => 9,
    PrivateMethods: 9 => 10,
    RegExpValidation: 10 => 11,
    DynamicImports: 11 => 12,
    AssignmentTargets: 12 => 13,
    ScriptScopes: 13 => 15,
}

impl Step {
    pub const fn incompatible(self, record: CodeRecord) -> CodeMigrationError {
        CodeMigrationError::Incompatible { step: self, record }
    }

    pub const fn malformed(self, record: CodeRecord) -> CodeMigrationError {
        CodeMigrationError::Malformed { step: self, record }
    }
}

/// A path to the current instruction set. Importers charge for each step
/// on each migrated record, then run current structural verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Upgrade {
    steps: &'static [Step],
}

impl Upgrade {
    pub fn cache(version: u32) -> Result<Self, CodeMigrationError> {
        if version < FIRST_CACHE {
            return Err(CodeMigrationError::UnknownVersion);
        }
        Self::image(version)
    }

    pub fn image(version: u32) -> Result<Self, CodeMigrationError> {
        if version < FIRST_IMAGE {
            return Err(CodeMigrationError::UnknownVersion);
        }
        if version > BYTECODE_VERSION {
            return Err(CodeMigrationError::FutureVersion);
        }
        if version == BYTECODE_VERSION {
            return Ok(Self { steps: &[] });
        }
        let mut steps = EDGES;
        while let Some((first, rest)) = steps.split_first() {
            if first.from() == version {
                break;
            }
            steps = rest;
        }
        let mut next = version;
        for step in steps {
            if step.from() != next || step.to() <= next {
                return Err(CodeMigrationError::MissingStep);
            }
            next = step.to();
        }
        if next != BYTECODE_VERSION {
            return Err(CodeMigrationError::MissingStep);
        }
        Ok(Self { steps })
    }

    pub const fn steps(self) -> &'static [Step] {
        self.steps
    }

    /// Until writer 362, a v2 root function and a var initialized
    /// with a function could have identical records. Standalone v2
    /// carries no provenance that can disambiguate those roles.
    pub const fn uncertain_declarations(self, epoch: Option<ImageEpoch>) -> bool {
        matches!(self.steps.first(), Some(Step::References))
            && !matches!(
                epoch,
                Some(ImageEpoch(
                    Additions::Declarations
                        | Additions::AsyncIteration
                        | Additions::Fields
                        | Additions::Eval
                ))
            )
    }

    /// Apply a record type's local, fallible rule once for every prepaid
    /// edge. No intermediate result has executable authority.
    pub fn apply<T>(
        self,
        mut record: T,
        next: impl Fn(T, Step) -> Result<T, CodeMigrationError>,
    ) -> Result<T, CodeMigrationError> {
        for &step in self.steps {
            record = next(record, step)?;
        }
        Ok(record)
    }
}

/// The additions in a retained image. Only a writer paired with the
/// correct code version can establish which declarations were preserved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageEpoch(Additions);

impl ImageEpoch {
    /// The enclosing authenticated checkpoint identifies the history.
    /// Ordinals on divergent histories can name different writers.
    /// Writer 313 exported standalone images only.
    pub const fn retained(
        version: u32,
        writer: Option<SnapshotRevision>,
    ) -> Result<Self, CodeMigrationError> {
        let (expected, epoch) = match writer {
            None => (BYTECODE_VERSION, Additions::Later),
            Some(key) => match key.anchor() {
                SnapshotAnchor::Original => match key.ordinal() {
                    314..=361 => (2, Additions::Original),
                    362..=365 => (2, Additions::Declarations),
                    366 => (2, Additions::AsyncIteration),
                    367..=369 => (2, Additions::Fields),
                    370..=455 => (2, Additions::Eval),
                    456 => (3, Additions::Later),
                    457..=619 => (4, Additions::Later),
                    620 => (5, Additions::Later),
                    621..=686 => (6, Additions::Later),
                    687..=879 => (7, Additions::Later),
                    880..=982 => (8, Additions::Later),
                    983..=1124 => (9, Additions::Later),
                    1125..=1141 => (10, Additions::Later),
                    1142..=1203 => (11, Additions::Later),
                    1204 => (12, Additions::Later),
                    1205..=1325 => (13, Additions::Later),
                    _ => return Err(CodeMigrationError::UnknownWriter),
                },
                // The first S13 writer retains v15 even if the current version changes.
                SnapshotAnchor::Integrated if key.is_module_history() => (15, Additions::Later),
                // TODO(anp) Admit other histories with their paired schema evidence.
                SnapshotAnchor::Realms
                | SnapshotAnchor::Threaded
                | SnapshotAnchor::Stack
                | SnapshotAnchor::Integrated => {
                    return Err(CodeMigrationError::UnsupportedHistory(key.anchor()));
                }
            },
        };
        if version != expected {
            return Err(CodeMigrationError::WriterMismatch);
        }
        Ok(Self(epoch))
    }

    /// Check only the additions within v2. Each record's upgrade still
    /// checks the original version and its entire selector domain.
    pub const fn admit(self, kind: CodeRecord, tag: u8) -> Result<(), CodeMigrationError> {
        let present = match kind {
            CodeRecord::Goal => tag != 2 || matches!(self.0, Additions::Eval | Additions::Later),
            CodeRecord::Function => {
                tag != 11
                    || matches!(
                        self.0,
                        Additions::Fields | Additions::Eval | Additions::Later
                    )
            }
            CodeRecord::Instruction => match self.0 {
                Additions::Original | Additions::Declarations => tag <= 49,
                Additions::AsyncIteration => tag <= 55,
                Additions::Fields | Additions::Eval | Additions::Later => true,
            },
            CodeRecord::Constant | CodeRecord::ModuleEntry => true,
        };
        if present {
            Ok(())
        } else {
            Err(Step::References.incompatible(kind))
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Additions {
    Original,
    Declarations,
    AsyncIteration,
    Fields,
    Eval,
    Later,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodeRecord {
    Goal,
    Constant,
    Function,
    ModuleEntry,
    Instruction,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodeMigrationError {
    UnknownVersion,
    FutureVersion,
    MissingStep,
    UnknownWriter,
    UnsupportedHistory(SnapshotAnchor),
    WriterMismatch,
    Malformed { step: Step, record: CodeRecord },
    Incompatible { step: Step, record: CodeRecord },
}

impl fmt::Display for CodeMigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::UnknownVersion => f.write_str("unknown bytecode version"),
            Self::FutureVersion => f.write_str("future bytecode version"),
            Self::MissingStep => f.write_str("missing bytecode upgrade step"),
            Self::UnknownWriter => f.write_str("unknown retained bytecode writer"),
            Self::UnsupportedHistory(anchor) => {
                write!(f, "unsupported retained bytecode history {anchor:?}")
            }
            Self::WriterMismatch => f.write_str("bytecode version disagrees with realm writer"),
            Self::Malformed { step, record } => write!(
                f,
                "malformed {record:?} during bytecode upgrade {} to {}",
                step.from(),
                step.to()
            ),
            Self::Incompatible { step, record } => write!(
                f,
                "incompatible {record:?} during bytecode upgrade {} to {}",
                step.from(),
                step.to()
            ),
        }
    }
}

impl Error for CodeMigrationError {}
