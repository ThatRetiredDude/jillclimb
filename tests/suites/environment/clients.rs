//! Paired external clients for the minimal scope provider contract.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A scope provider grants no other host services.
#[test]
fn storage_does_not_imply_ambient_authority() {
    check(
        r#"
        use jillclimb_environment::EnvironmentHost;
        use jillclimb_policy::Host;

        fn storage<T: EnvironmentHost>(_: &T) {}
        fn services<T: Host>(_: &T) {}
        fn client<T: EnvironmentHost>(provider: &T) {
            storage(provider);
        }
        "#,
        "storage(provider)",
        "services(provider)",
        "E0277",
    );
}

/// Admission requires a provider selector. A cancellation signal on its own
/// is sufficient for binding access but cannot grant storage.
#[test]
fn cancellation_cannot_select_storage() {
    check(
        r#"
        use jillclimb_environment::{EnvironmentAccess, EnvironmentId, Environments};
        use jillclimb_policy::{Budget, Cancellation};

        fn client<T: EnvironmentAccess>(
            scopes: &mut Environments<T>,
            signal: &impl Cancellation,
            services: &T,
            budget: &mut Budget,
        ) {
            let _ = scopes.nest_checked(signal, budget, EnvironmentId::GLOBAL);
            let _ = services.environment_provider();
        }
        "#,
        "services.environment_provider()",
        "signal.environment_provider()",
        "E0599",
    );
}

/// A standalone provider may lend its request to another thread even before
/// the first poll. Capturing thread-local state in that future is rejected.
#[test]
fn pending_scope_requests_must_be_send() {
    check(
        r#"
        use std::convert::Infallible;
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use jillclimb_environment::{EnvironmentHost, EnvironmentSlot};

        struct Request<T>(T);
        impl<T> Future for Request<T> {
            type Output = Result<[EnvironmentSlot; 1], Infallible>;
            fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
                Poll::Ready(Ok([EnvironmentSlot::default()]))
            }
        }

        struct Slots;
        impl EnvironmentHost for Slots {
            type Error = Infallible;
            type EnvironmentBuffer = [EnvironmentSlot; 1];
            fn environment_buffer(&self, _: usize) -> Request<std::sync::Arc<()>> {
                Request(Default::default())
            }
        }
        "#,
        "Request<std::sync::Arc<()>>",
        "Request<std::rc::Rc<()>>",
        "E0277",
    );
}

/// Read-only slots cannot satisfy the exclusive storage contract.
#[test]
fn a_shared_slice_cannot_back_the_arena() {
    check(
        r#"
        use jillclimb_environment::{EnvironmentSlot, ScopeBuffer};

        fn admit<B: ScopeBuffer>(_: B) {}
        fn client(slots: &mut [EnvironmentSlot]) {
            admit(slots);
        }
        "#,
        "admit(slots)",
        "admit(&*slots)",
        "E0277",
    );
}
