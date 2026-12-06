#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use cursor::Cursor;
use environment::{EnvironmentHost, EnvironmentSlot, Environments};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};

struct Local;

impl Host for Local {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        false
    }
}

impl EnvironmentHost for Local {
    type EnvironmentBuffer = Vec<EnvironmentSlot>;

    async fn environment_buffer(
        &self,
        slots: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        Ok(vec![EnvironmentSlot::default(); slots])
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

/// Handler unwinding crosses only the scopes pushed in this frame, even
/// when its base has a parent. Failed unwinds do not change the scope.
#[test]
fn bounded_unwind() {
    let mut scopes = Environments::new();
    let mut budget = Budget::new(&Policy::default());
    ready(scopes.reserve(&Local, &mut budget, 3)).unwrap();
    let mut cursor = Cursor::script();
    cursor.base = scopes.nest(cursor.current).unwrap();
    cursor.current = cursor.base;
    ready(cursor.enter(&Local, &mut budget, &mut scopes)).unwrap();
    let outer = cursor.current;
    ready(cursor.enter(&Local, &mut budget, &mut scopes)).unwrap();
    let inner = cursor.current;
    assert_eq!(
        cursor.unwind(&Local, &mut budget, &scopes, 3),
        Err(Fault::InvalidState)
    );
    let mut limited = Policy::default();
    limited.set(Resource::Fuel, Limit::Finite(1));
    assert_eq!(
        cursor.unwind(&Local, &mut Budget::new(&limited), &scopes, 0),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert_eq!(cursor.current, inner);
    cursor.unwind(&Local, &mut budget, &scopes, 1).unwrap();
    assert_eq!(cursor.current, outer);
    cursor.leave(&scopes).unwrap();
    assert_eq!(cursor.leave(&scopes), Err(Fault::InvalidState));
    assert_eq!(cursor.current, cursor.base);
    cursor.pc.0 = u32::MAX;
    assert_eq!(cursor.advance::<Infallible>(), Err(Fault::Overflow));
}
