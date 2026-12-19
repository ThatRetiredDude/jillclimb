//! Interpreter quotas and host credit requests.
#![no_std]
#![forbid(unsafe_code)]

#[expect(clippy::inline_modules, reason = "seal units within the credit crate")]
mod private {
    pub trait Sealed {}
}

#[expect(
    clippy::inline_modules,
    reason = "keep live units in the single crate root"
)]
pub mod live {
    //! Units that can be reserved and returned. Cumulative work cannot be refunded.

    pub trait Unit: super::private::Sealed + Copy {
        fn resource(self) -> super::Resource;
    }

    #[derive(Clone, Copy, Debug)]
    pub struct MemoryBytes;

    #[derive(Clone, Copy, Debug)]
    pub struct Frames;

    #[derive(Clone, Copy, Debug)]
    pub struct Modules;

    #[derive(Clone, Copy, Debug)]
    pub struct Jobs;
}

use core::num::NonZeroUsize;
use core::task::Poll;

// Keep the inventory, finite defaults and exhaustive field access in sync.
// New resources automatically participate in both presets and boundary tests.
macro_rules! resources {
    (work { $( $(#[doc = $work_doc:literal])+ $work:ident, $counter:ident, $limit:expr; )+ }
     live { $( $(#[doc = $live_doc:literal])+ $live:ident, $gauge:ident, $bound:expr; )+ }) => {
        resources! {
            $( $(#[doc = $work_doc])+ $work, $counter, $limit; )+
            $( $(#[doc = $live_doc])+ $live, $gauge, $bound; )+
        }

        impl Resource {
            /// Cumulative work carried forward across snapshot restoration.
            pub const WORK: &[Self] = &[$(Self::$work,)+];

            pub const fn is_live(self) -> bool {
                match self {
                    $(Self::$work => false,)+
                    $(Self::$live => true,)+
                }
            }
        }

        $(
            impl private::Sealed for live::$live {}

            impl live::Unit for live::$live {
                fn resource(self) -> Resource {
                    Resource::$live
                }
            }
        )+
    };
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
            pub const fn bounded() -> Self {
                Self { limits: Entries { $($field: Limit::Finite($bounded),)+ } }
            }
        }
    };
}

/// Additional credit needed for the next stage of a running task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    kind: Refillable,
    minimum: NonZeroUsize,
    extra: usize,
}

impl Request {
    /// No request exists when the allowance already covers the target.
    /// The capacity beyond the target stays fixed across partial grants.
    pub fn shortfall(kind: Refillable, allowance: usize, target: usize) -> Option<Self> {
        Some(Self {
            kind,
            minimum: NonZeroUsize::new(target.saturating_sub(allowance))?,
            extra: usize::MAX.saturating_sub(target),
        })
    }

    pub const fn resource(self) -> Resource {
        self.kind.resource()
    }

    pub const fn minimum(self) -> NonZeroUsize {
        self.minimum
    }

    pub const fn maximum(self) -> NonZeroUsize {
        // minimum <= target, so the sum fits even before a partial grant.
        self.minimum.saturating_add(self.extra)
    }

    /// Apply a grant within the request's capacity. A partial grant
    /// reduces both bounds by the same amount.
    pub fn remaining(self, amount: NonZeroUsize) -> Result<Option<Self>, ExcessGrant> {
        if amount > self.maximum() {
            return Err(ExcessGrant);
        }
        let minimum = NonZeroUsize::new(self.minimum.get().saturating_sub(amount.get()));
        Ok(minimum.map(|minimum| Self { minimum, ..self }))
    }
}

/// The proposed payment exceeds the capacity of this request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExcessGrant;

/// Only these policy entries may grow during execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refillable {
    Fuel,
    MemoryBytes,
}

impl Refillable {
    pub const fn resource(self) -> Resource {
        match self {
            Self::Fuel => Resource::Fuel,
            Self::MemoryBytes => Resource::MemoryBytes,
        }
    }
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
    work {
        /// Scanner and parser work units per compilation or over all guest-initiated
        /// compilations in a realm.
        ParseWork, parse_work, 8_388_608;
        /// Lowering and emission work units per compilation or over all guest-initiated
        /// compilations in a realm.
        CompileWork, compile_work, 8_388_608;
        /// Structural verification work units per compilation or import. Guest-initiated
        /// compilations share a cumulative allowance over the realm lifetime.
        VerifyWork, verify_work, 16_777_216;
        /// Dispatched instructions and metered builtin work units over the realm lifetime.
        Fuel, fuel, 10_000_000;
    }
    live {
        /// Simultaneously reserved guest and scratch bytes per compilation, import or realm.
        MemoryBytes, memory_bytes, 67_108_864;
        /// Live frames, including suspended JavaScript activations.
        Frames, frames, 1024;
        /// Retained JavaScript modules per realm or WebAssembly instances per store.
        Modules, modules, 1024;
        /// Ready jobs, async generator requests and pending atomic timeouts per realm.
        Jobs, jobs, 4096;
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
