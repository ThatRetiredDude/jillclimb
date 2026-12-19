//! Immediate test host with explicit shared-memory grants and one-shot
//! faults at the two storage requests used by shared operations.
#![forbid(unsafe_code)]

use std::future::poll_fn;
use std::io;
use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;

use jillclimb::{
    ExtensionHost, FuelPump, Host, PumpError, Request, SharedEscrow, SharedId, SharedMemory,
    SharedToken,
};
use jillclimb_host::RealmFuel;

macro_rules! storage {
    (BufferBytes, buffer_bytes, $element:ty) => {
        type BufferBytes = Vec<u8>;

        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
            // A later callback can hide an observable permission withdrawal.
            if self.asked_to_authorize() {
                self.looked_up.store(true, Ordering::SeqCst);
            }
            if self.cancel_lookup.swap(false, Ordering::SeqCst) {
                self.cancel();
            }
            if self.revoked.load(Ordering::SeqCst) {
                return None;
            }
            match key.index() {
                0 if self.retargeted.load(Ordering::SeqCst) => Some(self.second),
                0 | 1 => Some(self.first),
                2 => Some(self.second),
                _ => None,
            }
        }

        fn escrow_shared(&self, key: SharedId) -> io::Result<Option<SharedEscrow<'_>>> {
            if !self.escrow {
                return Ok(None);
            }
            let key = if self.stale_escrow {
                SharedId::new(1)
            } else {
                key
            };
            Ok(self.shared_memory(key).map(|block| {
                let token = SharedToken::new(if std::ptr::eq(block, self.first) {
                    u64::MAX
                } else {
                    0
                });
                SharedEscrow::new(block, token)
            }))
        }

        fn authorize_shared(&self, token: SharedToken) -> io::Result<Option<SharedId>> {
            self.asked.store(true, Ordering::SeqCst);
            Ok((self.escrow && token.get() == u64::MAX).then_some(SharedId::new(0)))
        }

        async fn buffer_bytes(&self, count: usize) -> io::Result<Self::BufferBytes> {
            self.request(Purpose::Buffer, count).await
        }
    };
    (BigIntBuffer, bigint_buffer, $element:ty) => {
        type BigIntBuffer = Vec<u32>;
        async fn bigint_buffer(&self, count: usize) -> io::Result<Self::BigIntBuffer> {
            self.request(Purpose::BigInt, count).await
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;
        async fn $request(&self, count: usize) -> io::Result<Self::$buffer> {
            jillclimb_host::storage(count).map_err(io::Error::other)
        }
    };
}

pub const CREATE_CHILD: jillclimb::ExtensionId = jillclimb::ExtensionId::new(1);

#[derive(Clone, Copy, Debug)]
pub enum ChildGrant {
    Denied,
    Granted,
    RegrantOnMemoryLookup,
    UntilSharedAuthorization,
}

/// Keys zero and one deliberately alias. Key two addresses another block.
pub struct Probe<'a> {
    pub pump: FuelPump<RealmFuel>,
    first: &'a SharedMemory<'a>,
    second: &'a SharedMemory<'a>,
    plan: Mutex<Option<(Purpose, Action)>>,
    cancelled: AtomicBool,
    revoked: AtomicBool,
    retargeted: AtomicBool,
    cancel_lookup: AtomicBool,
    imports: jillclimb_host::Imports,
    escrow: bool,
    stale_escrow: bool,
    child_grant: ChildGrant,
    asked: AtomicBool,
    looked_up: AtomicBool,
}

impl<'a> Probe<'a> {
    pub fn new(first: &'a SharedMemory<'a>, second: &'a SharedMemory<'a>) -> Self {
        Self {
            pump: FuelPump::default(),
            first,
            second,
            plan: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
            retargeted: AtomicBool::new(false),
            cancel_lookup: AtomicBool::new(false),
            imports: jillclimb_host::Imports::new(false),
            escrow: false,
            stale_escrow: false,
            child_grant: ChildGrant::Denied,
            asked: AtomicBool::new(false),
            looked_up: AtomicBool::new(false),
        }
    }

    /// Name the fixture blocks and authorize only the first for restore.
    /// Restore maps both of its aliases to key zero.
    pub const fn with_escrow(mut self) -> Self {
        self.escrow = true;
        self
    }

    /// Simulate a retained registry that still resolves to the old block.
    pub const fn stale_escrow(mut self) -> Self {
        self.stale_escrow = true;
        self
    }

    pub const fn with_child_grant(mut self, grant: ChildGrant) -> Self {
        self.child_grant = grant;
        self
    }

    pub fn asked_to_authorize(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// Permit queued dynamic requests. Each still needs a separate loader.
    pub fn with_imports(self) -> Self {
        self.imports.set(true);
        self
    }

    /// Inject one fault at the next request of this purpose.
    ///
    /// # Panics
    /// A poisoned mutex or an unconsumed request is a test error.
    pub fn arm(&self, purpose: Purpose, action: Action) {
        let old = self.plan.lock().unwrap().replace((purpose, action));
        assert!(old.is_none(), "unconsumed request: {old:?}");
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst);
    }

    pub fn retarget(&self) {
        self.retargeted.store(true, Ordering::SeqCst);
    }

    pub fn cancel_lookup(&self) {
        self.cancel_lookup.store(true, Ordering::SeqCst);
    }

    pub fn reset_cancellation(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
    }

    async fn request<T>(&self, purpose: Purpose, count: usize) -> io::Result<Vec<T>>
    where
        T: Default,
    {
        let plan = self
            .plan
            .lock()
            .unwrap()
            .take_if(|(target, _)| *target == purpose);
        let count = match plan {
            None | Some((_, Action::Pause)) => count,
            Some((_, Action::Short)) => count.checked_sub(1).unwrap_or(1),
            Some((_, Action::Long)) => count.checked_add(1).unwrap(),
            Some((_, Action::Refuse)) => return Err(io::ErrorKind::OutOfMemory.into()),
        };
        let storage = jillclimb_host::storage(count).map_err(io::Error::other)?;
        if matches!(plan, Some((_, Action::Pause))) {
            let mut first = true;
            poll_fn(|cx| {
                if first {
                    first = false;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        Ok(storage)
    }
}

impl Host for Probe<'_> {
    type Error = io::Error;

    async fn refill(&self, request: Request) -> Result<NonZeroUsize, PumpError> {
        self.pump.refill(request).await
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl jillclimb::SecondaryRealmHost for Probe<'_> {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(match self.child_grant {
            ChildGrant::Denied => false,
            ChildGrant::Granted => true,
            ChildGrant::UntilSharedAuthorization => !self.asked_to_authorize(),
            ChildGrant::RegrantOnMemoryLookup => {
                !self.asked_to_authorize() || self.looked_up.load(Ordering::SeqCst)
            }
        })
    }
}

impl ExtensionHost for Probe<'_> {
    async fn extension(
        request: jillclimb::HostDispatch<'_, Self>,
    ) -> io::Result<Option<jillclimb::HostResult<'_, Self>>> {
        static SETUP: jillclimb::RealmSetup = jillclimb::RealmSetup::new(None, &[]);
        let (_, id, _) = request.into_parts();
        Ok((id == CREATE_CHILD).then_some(jillclimb::HostResult::CreateRealm(&SETUP)))
    }
}

impl jillclimb::ImportHost for Probe<'_> {
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
        &self.imports
    }
}

jillclimb_host::implement_storage!(Probe<'_> => storage; imports, realms);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    Buffer,
    BigInt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Pause,
    Refuse,
    Short,
    Long,
}
