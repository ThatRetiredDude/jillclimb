//! Paired clients for the asynchronous embedding contract.
#![forbid(unsafe_code)]
#![cfg(test)]

use compile_fail::check;

/// An otherwise valid runtime cannot return a thread-local extension future.
/// Only the state inside the returned future changes between the two clients.
#[test]
fn extension_future_must_be_send() {
    check(
        r#"
        use std::collections::TryReserveError;
        use std::pin::Pin;
        use std::task::{Context, Poll};

        use jillclimb::{ExtensionHost, ExtensionId, Host, HostCall, HostResult};

        struct Services;
        impl Host for Services {
            type Error = TryReserveError;
            fn cancelled(&self) -> bool { false }
        }
        host::implement_storage!(Services);

        struct Operation<T>(T);
        impl<T> Future for Operation<T> {
            type Output = Result<Option<HostResult>, TryReserveError>;
            fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
                Poll::Ready(Ok(None))
            }
        }
        impl ExtensionHost for Services {
            fn extension(&self, _: ExtensionId, _: HostCall<'_, Self>) -> Operation<std::sync::Arc<()>> {
                Operation(Default::default())
            }
        }
        "#,
        "Operation<std::sync::Arc<()>>",
        "Operation<std::rc::Rc<()>>",
        "E0277",
    );
}

/// Restore borrows a mutable codec exclusively. Its fields may be !Sync,
/// but a codec tied to one thread could not move with a pending restore.
#[test]
fn snapshot_reader_needs_send_only() {
    check(
        r#"
        use std::cell::Cell;
        use std::convert::Infallible;

        use jillclimb::{Atom, SnapshotReader};

        struct Input<T>(T);
        impl SnapshotReader for Input<Cell<u8>> {
            type Error = Infallible;
            fn read(&mut self) -> Result<Option<Atom>, Infallible> {
                Ok(Some(Atom::U8(self.0.get())))
            }
        }
        "#,
        "Input<Cell<u8>>",
        "Input<std::rc::Rc<Cell<u8>>>",
        "E0277",
    );
}
