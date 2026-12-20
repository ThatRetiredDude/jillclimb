//! Fallible local storage for the shell and test hosts.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::Mutex;

use jillclimb::{FuelLock, Lock};

/// Share fallible, exclusively owned storage between hosts. Each host
/// provides its own capabilities and cancellation policy. The optional
/// `Host => storage` form calls a supplied macro with the associated buffer
/// name, request name and element type for every storage purpose.
/// Unlisted grants default to denial. A client supplying providers
/// adds their names, as in `; imports, realms, scripts, clock, entropy`.
/// In the storage form, `stack = custom` and `environments = custom`
/// select independent providers.
/// Include `callers`, `sources`, `bigints` or `json` to supply that provider separately.
#[macro_export]
macro_rules! implement_storage {
    ($host:ty $(; $($service:ident),+)?) => {
        $crate::implement_storage!($host => $crate::implement_storage,
            $crate::ADDRESSABLE_BYTES $(; $($service),+)?
        );
    };

    ($host:ty => $storage:path $(, $addressable:expr)? $(; $($service:ident $(= $mode:ident)?),+)?) => {
        impl jillclimb::MatchHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(MatchBuffer, regexp_match, jillclimb::MatchFrame);
        }

        $crate::implement_storage!(@parse $host => $storage);
        $crate::implement_storage!(@code $host => $storage);
        $crate::implement_storage!(@without_code $host => $storage $(, $addressable)? $(; $($service $(= $mode)?),+)?);
    };

    (@code $host:ty => $storage:path) => {
        impl jillclimb::PatternHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(PatternBuffer, regexp_pattern, jillclimb::PatternSlot);
        }

        impl jillclimb::LowerHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(LowerFrames, lower_frames, jillclimb::LowerFrame);
        }

        impl jillclimb::ImageHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(BytecodeBuffer, bytecode_buffer, u8);
        }

        impl jillclimb::VerificationHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(
                VerificationSlots,
                verification_slots,
                jillclimb::VerificationSlot
            );
        }
    };

    (@parse $host:ty => $storage:path) => {
        impl jillclimb::NodeHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(ParseNodes, parse_nodes, jillclimb::Node);
        }

        impl jillclimb::ParseFrameHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(ParseFrames, parse_frames, jillclimb::ParseFrame);
        }
    };

    (@without_code $host:ty => $storage:path $(, $addressable:expr)? $(; $($service:ident $(= $mode:ident)?),+)?) => {
        $($( $crate::implement_storage!(@service $service $(= $mode)?); )+)?
        $crate::implement_storage!(@entropy $host $($(; $service)+)?);
        $crate::implement_storage!(@clock $host $($(; $service)+)?);
        $crate::implement_storage!(@scripts $host $($(; $service)+)?);
        $crate::implement_storage!(@realms $host $($(; $service)+)?);
        $crate::implement_storage!(@imports $host $($(; $service)+)?);

        $crate::implement_storage!(@sources $host => $storage $($(; $service)+)?);

        impl jillclimb::HeapHost for $host {
            $storage!(HeapSlots, heap_slots, jillclimb::HeapSlot);
            $storage!(StringUnits, string_units, u16);
        }

        impl jillclimb::BufferHost for $host {
            $(const ADDRESSABLE_BYTES: usize = $addressable;)?
            $storage!(BufferBytes, buffer_bytes, u8);
            $storage!(
                BufferSlots,
                buffer_slots,
                jillclimb::BufferSlot<Self::BufferBytes>
            );
        }

        $crate::implement_storage!(@bigints $host => $storage $($(; $service)+)?);

        $crate::implement_storage!(@collections $host => $storage $($(; $service)+)?);

        $crate::implement_storage!(@environment $host => $storage $($(; $service)+)?);

        impl jillclimb::ModuleStateHost for $host {
            $storage!(ModuleStateBuffer,module_state_buffer,jillclimb::ModuleStateSlot);
        }

        impl jillclimb::ProgramHost for $host {
            $storage!(
                ProgramBuffer,
                program_buffer,
                jillclimb::ProgramSlot<Self::BytecodeBuffer>
            );
        }

        impl jillclimb::JobHost for $host {
            type RequestOwner = jillclimb::RequestOwner;
            $storage!(JobBuffer, job_buffer, jillclimb::JobSlot);

            fn request_arenas() -> &'static jillclimb::RequestArenas {
                static ARENAS: jillclimb::RequestArenas = jillclimb::RequestArenas::new();
                &ARENAS
            }
        }

        $crate::implement_storage!(@json $host => $storage $($(; $service)+)?);

        $crate::implement_storage!(@stack $host => $storage $($(; $service)+)?);
        $crate::implement_storage!(@callers $host => $storage $($(; $service)+)?);

        $crate::implement_storage!(@roots $host $($(; $service)+)?);
        $crate::implement_storage!(@runtime $host $($(; $service)+)?);
    };

    (@service roots) => {};
    (@roots $host:ty; roots $(; $rest:ident)*) => {};
    (@roots $host:ty; $skip:ident $(; $rest:ident)*) => {
        $crate::implement_storage!(@roots $host $(; $rest)*);
    };
    (@roots $host:ty) => {
        impl jillclimb::RootHost for $host {
            type Lock<T: Send> = $crate::RealmSlot<T>;
            type RootSlots = Vec<jillclimb::RootSlot>;

            fn root_slots(&self, len: usize) -> Result<Self::RootSlots, jillclimb::Fault<Self::Error>> {
                $crate::storage(len).map_err(|_| jillclimb::Fault::Capacity)
            }
        }
    };

    (@service runtime) => {};
    (@runtime $host:ty; runtime $(; $rest:ident)*) => {};
    (@runtime $host:ty; $skip:ident $(; $rest:ident)*) => {
        $crate::implement_storage!(@runtime $host $(; $rest)*);
    };
    (@runtime $host:ty) => {
        impl jillclimb::Runtime for $host {
            type GcSlots = Vec<jillclimb::GcSlot>;

            fn gc_slots(&self, len: usize) -> Result<Self::GcSlots, jillclimb::Fault<Self::Error>> {
                $crate::storage(len).map_err(|_| jillclimb::Fault::Capacity)
            }
        }
    };

    // A custom collection accessor selects a separately typed entry provider.
    (@service collections = custom) => {};
    (@collections $host:ty => $storage:path; collections $(; $rest:ident)*) => {};
    (@collections $host:ty => $storage:path; $skip:ident $(; $rest:ident)*) => {
        $crate::implement_storage!(@collections $host => $storage $(; $rest)*);
    };
    (@collections $host:ty => $storage:path) => {
        impl jillclimb::CollectionHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(
                CollectionBuffer,
                collection_buffer,
                jillclimb::CollectionSlot
            );
        }
    };

    (@sources $host:ty => $storage:path; sources $(; $rest:ident)*) => {};
    (@sources $host:ty => $storage:path; $skip:ident $(; $rest:ident)*) => {
        $crate::implement_storage!(@sources $host => $storage $(; $rest)*);
    };
    (@sources $host:ty => $storage:path) => {
        impl jillclimb::DynamicHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(SourceBuffer, source_buffer, u8);
        }
    };

    (@bigints $host:ty => $storage:path; bigints $(; $rest:ident)*) => {};
    (@bigints $host:ty => $storage:path) => {
        impl jillclimb::BigIntHost for $host {
            $storage!(BigIntBuffer, bigint_buffer, u32);
        }
    };
    (@json $host:ty => $storage:path; json $(; $rest:ident)*) => {};
    (@json $host:ty => $storage:path) => {
        impl jillclimb::JsonHost for $host {
            $storage!(JsonBuffer, json_buffer, jillclimb::JsonRecord);
        }
    };
    (@service json) => {};
    (@service bigints) => {};
    (@service sources) => {};
    (@service stack = custom) => {};
    (@service callers) => {};
    (@service environments = custom) => {};
    (@service entropy) => {};
    (@service clock) => {};
    (@service scripts) => {};
    (@service realms) => {};
    (@service imports) => {};

    (@entropy $host:ty; entropy $(; $rest:ident)*) => {};
    (@clock $host:ty; clock $(; $rest:ident)*) => {};
    (@imports $host:ty; imports $(; $rest:ident)*) => {};
    (@realms $host:ty; realms $(; $rest:ident)*) => {};
    (@scripts $host:ty; scripts $(; $rest:ident)*) => {};
    (@$grant:ident $host:ty; $skip:ident $(; $rest:ident)*) => {
        $crate::implement_storage!(@$grant $host $(; $rest)*);
    };

    (@imports $host:ty) => {
        impl jillclimb::ImportHost for $host {
            type Imports = jillclimb::NoImports;

            fn imports(&self) -> &Self::Imports {
                &jillclimb::NoImports
            }
        }
    };

    (@realms $host:ty) => {
        impl jillclimb::SecondaryRealmHost for $host {
            type Realms = jillclimb::NoSecondaryRealms;

            fn secondary_realms(&self) -> &Self::Realms {
                &jillclimb::NoSecondaryRealms
            }
        }
    };

    (@scripts $host:ty) => {
        impl jillclimb::StringCompilationHost for $host {
            type Compilation = jillclimb::NoStringCompilation;

            fn string_compilation(&self) -> &Self::Compilation {
                &jillclimb::NoStringCompilation
            }
        }
    };

    (@clock $host:ty) => {
        impl jillclimb::ClockHost<<Self as jillclimb::Host>::Error> for $host {
            type Clock = jillclimb::NoClock<<Self as jillclimb::Host>::Error>;

            fn clock(&self) -> &Self::Clock {
                &Self::Clock::DENIED
            }
        }
    };

    (@entropy $host:ty) => {
        impl jillclimb::EntropyHost<<Self as jillclimb::Host>::Error> for $host {
            type Entropy = jillclimb::NoEntropy<<Self as jillclimb::Host>::Error>;

            fn entropy(&self) -> &Self::Entropy {
                &Self::Entropy::DENIED
            }
        }
    };

    (@environment $host:ty => $storage:path) => {
        impl jillclimb::EnvironmentHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(
                EnvironmentBuffer,
                environment_buffer,
                jillclimb::EnvironmentSlot
            );
        }

        impl jillclimb::EnvironmentAccess for $host {
            type EnvironmentError = <Self as jillclimb::Host>::Error;
            type EnvironmentStorage = Self;

            fn environment_provider(&self) -> &Self::EnvironmentStorage {
                self
            }
        }
    };

    (@stack $host:ty => $storage:path; stack $(; $rest:ident)*) => {};
    (@callers $host:ty => $storage:path; stack $(; $rest:ident)*) => {};
    (@callers $host:ty => $storage:path; callers $(; $rest:ident)*) => {};
    (@environment $host:ty => $storage:path; environments $(; $rest:ident)*) => {};
    (@$provider:ident $host:ty => $storage:path; $skip:ident $(; $rest:ident)*) => {
        $crate::implement_storage!(@$provider $host => $storage $(; $rest)*);
    };

    (@callers $host:ty => $storage:path) => {
        impl<C: Copy + Send> jillclimb::StackHost<C> for $host {
            type Callers = Self;
            fn frame_provider(&self) -> &Self::Callers {
                self
            }
        }
    };

    (@stack $host:ty => $storage:path) => {
        impl<C> jillclimb::FrameHost<C> for $host
        where
            C: Copy + Send,
        {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(Frames, frames, jillclimb::Frame<C>);
        }

        impl jillclimb::RegisterHost for $host {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(Registers, registers, jillclimb::Value);
        }

        impl jillclimb::RegisterAccess for $host {
            type StackError = <Self as jillclimb::Host>::Error;
            type Values = Self;
            fn register_provider(&self) -> &Self::Values {
                self
            }
        }

        impl<C> jillclimb::SuspensionHost<C, jillclimb::RegisterBuffer<Self>> for $host
        where
            C: Copy + Send,
        {
            type Error = <Self as jillclimb::Host>::Error;
            $storage!(
                Suspensions,
                suspensions,
                jillclimb::SuspensionSlot<C, jillclimb::RegisterBuffer<Self>>
            );
        }

        impl<C: Copy + Send> jillclimb::SuspensionAccess<C> for $host {
            type Parked = Self;
            fn suspension_provider(&self) -> &Self::Parked {
                self
            }
        }
    };

    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;

        async fn $request(&self, count: usize) -> Result<Self::$buffer, Self::Error> {
            $crate::storage(count).map_err(Into::into)
        }
    };
}

/// Vec uses no high-address mmap hint. Linux x86-64 therefore retains its
/// 47-bit userspace window even with five-level paging
/// (docs.kernel.org/arch/x86/x86_64/5level-paging.html).
pub const ADDRESSABLE_BYTES: usize = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    (1usize << 47) - 1
} else {
    usize::MAX
};

/// The interpreter never holds this lock across a callback or suspension.
pub struct RealmSlot<T>(Mutex<T>);

impl<T> Lock<T> for RealmSlot<T> {
    fn occupied(value: T) -> Self {
        Self(Mutex::new(value))
    }

    fn with(&self, edit: impl FnOnce(&mut T)) {
        edit(&mut self.0.lock().expect("poisoned realm slot"))
    }
}

/// Uses a separate realm slot for each scheduler.
pub struct RealmFuel;

impl FuelLock for RealmFuel {
    type Slot<S: Send> = RealmSlot<S>;

    fn occupied<S>(state: S) -> RealmSlot<S>
    where
        S: Send,
    {
        RealmSlot::occupied(state)
    }

    fn with<S, T>(slot: &RealmSlot<S>, edit: impl FnOnce(&mut S) -> T) -> T
    where
        S: Send,
    {
        edit(&mut slot.0.lock().expect("poisoned realm slot"))
    }
}

/// Allocate exactly the requested number of initialized slots.
pub fn storage<T>(length: usize) -> Result<Vec<T>, TryReserveError>
where
    T: Default,
{
    let mut slots = Vec::new();
    slots.try_reserve_exact(length)?;
    slots.resize_with(length, T::default);
    Ok(slots)
}
