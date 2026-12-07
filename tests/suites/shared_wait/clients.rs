//! Typed scheduling rights and lifetimes in the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// Enrollment is exclusive. A realm cannot outlive its borrowed queue,
/// and two active queues cannot borrow the same slots.
#[test]
fn membership_is_exclusive_and_borrowed() {
    let client = r"
        use std::convert::Infallible;
        use jillclimb_interpreter::{BindError, Policy, Realm, Runtime, WaitQueue, WaitSlot};

        pub fn enroll<H: Runtime>(host: &H) -> Result<(), BindError<Infallible>> {
            let mut slots = [WaitSlot::default()];
            let mut spare = [WaitSlot::default()];
            let queue = WaitQueue::new(&mut slots);
            let other = WaitQueue::new(&mut spare);
            let mut realm = Realm::new(host, &Policy::default());
            realm.join_wait_queue(&queue)?;
            drop(realm); drop(queue);
            drop(other);
            Ok(())
        }
    ";
    check(
        client,
        "realm.join_wait_queue",
        "(&realm).join_wait_queue",
        "E0596",
    );
    check(
        client,
        "drop(realm); drop(queue)",
        "drop(queue); drop(realm)",
        "E0505",
    );
    check(client, "&mut spare", "&mut slots", "E0499");
}

/// The live notification flag may travel with the task. A host cannot
/// retain the signal after its registration might have been released.
#[test]
fn signal_cannot_escape_its_registration() {
    check(
        r"
        use jillclimb_interpreter::WaitSignal;
        pub fn static_signal(flag: WaitSignal<'static>) -> bool { flag.notified() }
        pub fn observe(signal: WaitSignal<'_>) -> bool {
            signal.notified()
        }
        ",
        "signal.notified()",
        "static_signal(signal)",
        "E0521",
    );
}

/// Changing only the scheduler's future from Send to thread-local must
/// reject the host implementation even if no concrete realm executes it.
#[test]
fn scheduler_future_must_be_send() {
    check(
        r"
        use std::collections::TryReserveError;
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use jillclimb_interpreter::{BufferHost, BufferSlot, Host, WaitSignal};

        struct Scheduler;
        impl Host for Scheduler {
            type Error = TryReserveError;
            fn cancelled(&self) -> bool { false }
        }
        struct Subscription<T>(T);
        impl<T> Future for Subscription<T> {
            type Output = Result<Option<()>, TryReserveError>;
            fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
                Poll::Ready(Ok(Some(())))
            }
        }
        impl BufferHost for Scheduler {
            type BufferBytes = Vec<u8>;
            type BufferSlots = Vec<BufferSlot<Self::BufferBytes>>;
            async fn buffer_bytes(&self, n: usize) -> Result<Self::BufferBytes, TryReserveError> {
                jillclimb_host::storage(n)
            }
            async fn buffer_slots(&self, n: usize) -> Result<Self::BufferSlots, TryReserveError> {
                jillclimb_host::storage(n)
            }
            fn suspend(&self, _: WaitSignal<'_>, _: Option<i64>) -> Subscription<std::sync::Arc<()>> {
                Subscription(Default::default())
            }
        }
        ",
        "Subscription<std::sync::Arc<()>>",
        "Subscription<std::rc::Rc<()>>",
        "E0277",
    );
}
