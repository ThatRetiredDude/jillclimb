//! Immediate test host with explicit shared-memory grants and one-shot
//! faults at the two storage requests used by shared operations.
#![forbid(unsafe_code)]

use std::future::poll_fn;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;

use jillclimb_interpreter::{ExtensionHost, Host, SharedId, SharedMemory};

macro_rules! storage {
    (BufferBytes, buffer_bytes, $element:ty) => {
        type BufferBytes = Vec<u8>;

        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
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

/// Keys zero and one deliberately alias. Key two addresses another block.
pub struct Probe<'a> {
    first: &'a SharedMemory<'a>,
    second: &'a SharedMemory<'a>,
    plan: Mutex<Option<(Purpose, Action)>>,
    cancelled: AtomicBool,
    revoked: AtomicBool,
    retargeted: AtomicBool,
    cancel_lookup: AtomicBool,
    imports: bool,
}

impl<'a> Probe<'a> {
    pub const fn new(first: &'a SharedMemory<'a>, second: &'a SharedMemory<'a>) -> Self {
        Self {
            first,
            second,
            plan: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
            retargeted: AtomicBool::new(false),
            cancel_lookup: AtomicBool::new(false),
            imports: false,
        }
    }

    /// Permit queued dynamic requests. Each still needs a separate loader.
    pub fn with_imports(mut self) -> Self {
        self.imports = true;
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

    fn allow_dynamic_import(&self) -> bool {
        self.imports
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl ExtensionHost for Probe<'_> {}

jillclimb_host::implement_storage!(Probe<'_> => storage);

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
