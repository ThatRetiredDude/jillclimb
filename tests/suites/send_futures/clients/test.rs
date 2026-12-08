//! Paired clients for the asynchronous embedding contract.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// An otherwise valid runtime cannot return a thread-local extension future.
/// Only the state inside the returned future changes between the two clients.
#[test]
fn extension_future_must_be_send() {
    check(
        r#"
        use std::collections::TryReserveError;
        use std::pin::Pin;
        use std::task::{Context, Poll};

        use jillclimb_interpreter::{ExtensionHost, ExtensionId, Host, HostCall, HostResult};

        struct Services;
        impl Host for Services {
            type Error = TryReserveError;
            fn cancelled(&self) -> bool { false }
        }
        jillclimb_host::implement_storage!(Services);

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

        use jillclimb_interpreter::{Atom, SnapshotReader};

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

/// An unpolled request still owns its admission closure even when the
/// future produced by that closure contains no thread-local data.
#[test]
fn admission_closure_must_be_send() {
    check(
        r#"
        use std::future::ready;

        use jillclimb_interpreter::{Budget, Host};

        fn schedule<H: Host>(budget: &mut Budget, host: &H) {
            let token = std::rc::Rc::new(());
            let _ = budget.host_call(host, || ready(Ok(())));
            drop(token);
        }
        "#,
        "|| ready(Ok(()))",
        "|| ready(Ok(*token))",
        "E0277",
    );
}

/// A request created after admission must also be Send. A thread-local
/// response inside a Ready future remains part of the future until polled.
#[test]
fn admitted_request_must_be_send() {
    check(
        r#"
        use std::future::ready;
        use std::sync::Arc;

        use jillclimb_interpreter::{Budget, Host};

        fn schedule<H: Host>(budget: &mut Budget, host: &H) {
            let _ = budget.host_call(host, || ready(Ok(Arc::new(()))));
        }
        "#,
        "budget.host_call(host, || ready(Ok(Arc::new(()))))",
        "budget.host_call(host, || ready(Ok(std::rc::Rc::new(()))))",
        "E0277",
    );
}
