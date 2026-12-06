//! Persisted versions of the instruction set and the records it accepts.
//! The embedder chooses and versions the transport encoding independently.
#![no_std]

use core::error::Error;
use core::fmt;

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

pub const BYTECODE_VERSION: u32 = 13;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodeRecord {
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
    Malformed { step: Step, record: CodeRecord },
    Incompatible { step: Step, record: CodeRecord },
}

impl fmt::Display for CodeMigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::UnknownVersion => f.write_str("unknown bytecode version"),
            Self::FutureVersion => f.write_str("future bytecode version"),
            Self::MissingStep => f.write_str("missing bytecode upgrade step"),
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
