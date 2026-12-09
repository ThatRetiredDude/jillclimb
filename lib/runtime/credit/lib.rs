//! Interpreter quotas and host credit requests.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroUsize;
use core::task::Poll;

// Keep the inventory, finite defaults and exhaustive field access in sync.
// New resources automatically participate in both presets and boundary tests.
macro_rules! resources {
    ($( $(#[doc = $doc:literal])+ $name:ident, $field:ident, $bounded:expr; )+) => {
        /// Independently configurable quotas, identified by their units and scope.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Resource {
            $( $(#[doc = $doc])+ $name, )+
        }

        impl Resource {
            pub const ALL: &[Self] = &[$(Self::$name,)+];

            /// Name for host configuration and reports.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($field),)+
                }
            }

            /// Units and lifetime of the quota, for host interfaces.
            pub const fn description(self) -> &'static str {
                match self {
                    $(Self::$name => concat!($($doc),+).trim_ascii_start(),)+
                }
            }
        }

        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct Entries<T> {
            $($field: T,)+
        }

        impl<T: Copy> Entries<T> {
            pub const fn uniform(value: T) -> Self {
                Self { $($field: value,)+ }
            }

            pub const fn get(&self, resource: Resource) -> T {
                match resource {
                    $(Resource::$name => self.$field,)+
                }
            }

            pub const fn set(&mut self, resource: Resource, value: T) {
                match resource {
                    $(Resource::$name => self.$field = value,)+
                }
            }
        }

        impl Policy {
            /// Finite host policy for untrusted inputs. Each quota is independent.
            pub fn bounded() -> Self {
                Self { limits: Entries { $($field: Limit::Finite($bounded),)+ } }
            }
        }
    };
}

/// Additional credit needed for the next stage of a running task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub resource: Resource,
    pub minimum: NonZeroUsize,
    pub maximum: NonZeroUsize,
}

/// A broken scheduling contract. Running out of credit is never an error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PumpError {
    Busy,
    Overflow,
    InvalidState,
}

/// Initial execution credit and bounds on other resources.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Policy {
    limits: Entries<Limit>,
}

impl Policy {
    /// Trusted code only. Execution may never finish or may exhaust process resources.
    pub const fn permissive() -> Self {
        Self {
            limits: Entries::uniform(Limit::Unlimited),
        }
    }

    pub const fn set(&mut self, resource: Resource, limit: Limit) {
        self.limits.set(resource, limit);
    }

    pub const fn limit(&self, resource: Resource) -> Limit {
        self.limits.get(resource)
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self::bounded()
    }
}

/// Ordered from most restrictive to least restrictive.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Limit {
    /// Initial credit for execution fuel and live realm bytes. For other
    /// resources and standalone operations, an inclusive maximum.
    Finite(usize),
    /// Representation bounds, cancellation and capability checks still apply.
    Unlimited,
}

resources! {
    /// UTF-8 source bytes per compilation or cache import. Guest-initiated
    /// compilations share a cumulative allowance over the realm lifetime.
    SourceBytes, source_bytes, usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    /// Scanner and parser work units per compilation or over all guest-initiated
    /// compilations in a realm.
    ParseWork, parse_work, 8_388_608;
    /// Lowering and emission work units per compilation or over all guest-initiated
    /// compilations in a realm.
    CompileWork, compile_work, 8_388_608;
    /// Program storage bytes per compilation or cache import. Guest-initiated
    /// compilations share a cumulative allowance over the realm lifetime.
    BytecodeBytes, bytecode_bytes, 16_777_216;
    /// Logical input bytes per cache import, including its header.
    ImportBytes, import_bytes, 16_777_216;
    /// Structural verification work units per compilation or import. Guest-initiated
    /// compilations share a cumulative allowance over the realm lifetime.
    VerifyWork, verify_work, 16_777_216;
    /// Dispatched instructions and metered builtin work units over the realm lifetime.
    Fuel, fuel, 10_000_000;
    /// Simultaneously reserved guest and scratch bytes per compilation, import or realm.
    MemoryBytes, memory_bytes, 67_108_864;
    /// Live guest stack frames per realm.
    Frames, frames, 1024;
    /// Retained modules per realm.
    Modules, modules, 1024;
    /// Ready jobs, async generator requests and pending atomic timeouts per realm.
    Jobs, jobs, 4096;
    /// Simultaneously outstanding host operations per compilation, import or realm.
    HostOperations, host_operations, 64;
    /// Snapshot bytes per export or restore.
    SnapshotBytes, snapshot_bytes, 67_108_864;
}

impl Resource {
    /// Live resources may be released. Cumulative work is never refunded.
    pub const fn is_live(self) -> bool {
        matches!(
            self,
            Self::MemoryBytes | Self::Frames | Self::Modules | Self::Jobs | Self::HostOperations
        )
    }
}

/// Check before a host can commit an effect and again before accepting a
/// result. A host that keeps returning Pending must still be cancellable.
pub fn checked_poll<T, E>(
    mut check: impl FnMut() -> Result<(), E>,
    poll: impl FnOnce() -> Poll<Result<T, E>>,
) -> Poll<Result<T, E>> {
    check()?;
    let result = poll();
    check()?;
    result
}
