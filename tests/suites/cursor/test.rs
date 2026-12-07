#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::FunctionId;
use jillclimb_call::ErrorKind;
use jillclimb_cursor::{Cursor, Receiver};
use jillclimb_environment::{EnvironmentHost, EnvironmentId, EnvironmentSlot, Environments};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_value::{ObjectId, Value};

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
    cursor.base = scopes
        .nest_checked(&Local, &mut budget, cursor.current)
        .unwrap();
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

fn function(scopes: &mut Environments<Local>, budget: &mut Budget) -> Cursor {
    ready(scopes.reserve(&Local, budget, 1)).unwrap();
    let base = scopes
        .nest_checked(&Local, budget, EnvironmentId::GLOBAL)
        .unwrap();
    Cursor {
        base,
        current: base,
        variable_scope: base,
        function: Some(FunctionId(0)),
        ..Cursor::script()
    }
}

/// Body entry rejects script frames and unexpected parameter depths.
/// Unwinding across the body restores the original variable environment.
#[test]
fn body_entry() {
    let mut scopes = Environments::new();
    let mut budget = Budget::new(&Policy::default());
    assert_eq!(
        ready(Cursor::script().enter_body(&Local, &mut budget, &mut scopes, false, false)),
        Err(Fault::InvalidState)
    );
    for strict in [false, true] {
        let mut cursor = function(&mut scopes, &mut budget);
        if !strict {
            assert_eq!(
                ready(cursor.enter_body(&Local, &mut budget, &mut scopes, strict, true)),
                Err(Fault::InvalidState)
            );
            ready(cursor.enter(&Local, &mut budget, &mut scopes)).unwrap();
            assert_eq!(
                ready(cursor.enter_body(&Local, &mut budget, &mut scopes, strict, false)),
                Err(Fault::InvalidState)
            );
        }
        let parameters = cursor.current;
        let depth = cursor.depth;
        ready(cursor.enter_body(&Local, &mut budget, &mut scopes, strict, true)).unwrap();
        let body = cursor.current;
        assert_ne!(body, parameters);
        assert_eq!(cursor.variable_scope, body);
        assert_eq!(
            ready(cursor.enter_body(&Local, &mut budget, &mut scopes, strict, true)),
            Err(Fault::InvalidState)
        );
        ready(cursor.enter(&Local, &mut budget, &mut scopes)).unwrap();
        cursor.unwind(&Local, &mut budget, &scopes, depth).unwrap();
        assert_eq!(cursor.current, parameters);
        assert_eq!(cursor.variable_scope, cursor.base);
    }
}

/// Failure to reserve the body environment must preserve the parameter
/// scope and the frame's original variable environment.
#[test]
fn body_growth_failure() {
    let mut policy = Policy::permissive();
    let bytes = 2 * size_of::<EnvironmentSlot>();
    policy.set(Resource::MemoryBytes, Limit::Finite(bytes));
    let mut budget = Budget::new(&policy);
    let mut scopes = Environments::new();
    ready(scopes.reserve(&Local, &mut budget, 2)).unwrap();
    let mut cursor = function(&mut scopes, &mut budget);
    ready(cursor.enter(&Local, &mut budget, &mut scopes)).unwrap();
    let parameters = cursor.current;
    assert_eq!(
        ready(cursor.enter_body(&Local, &mut budget, &mut scopes, false, true)),
        Err(Fault::Exhausted(Resource::MemoryBytes))
    );
    assert_eq!(cursor.depth, 1);
    assert_eq!(cursor.current, parameters);
    assert_eq!(cursor.variable_scope, cursor.base);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
}

/// A derived constructor can return a replacement without initializing
/// its receiver. Only an undefined result consults the retained binding.
#[test]
fn derived_returns() {
    let mut budget = Budget::new(&Policy::default());
    let mut scopes = Environments::new();
    ready(scopes.reserve(&Local, &mut budget, 2)).unwrap();
    let class = ObjectId::new(1);
    let object = ObjectId::new(2);
    let base = scopes
        .nest_derived(&Local, &mut budget, EnvironmentId::GLOBAL, class, class)
        .unwrap();
    let arrow = scopes.nest_checked(&Local, &mut budget, base).unwrap();
    let cursor = Cursor {
        base,
        callee: Some(class),
        construct: Some(Receiver::Derived),
        ..Cursor::script()
    };
    for bound in [false, true] {
        if bound {
            assert!(
                scopes
                    .bind_receiver(&Local, &mut budget, arrow, class, object)
                    .unwrap()
            );
        }
        let implicit = if bound {
            Ok(Value::Object(object))
        } else {
            Err(ErrorKind::Reference)
        };
        for (value, expected) in [
            (Value::Undefined, implicit),
            (Value::Null, Err(ErrorKind::Type)),
            (Value::Number(0.0), Err(ErrorKind::Type)),
            (Value::Object(class), Ok(Value::Object(class))),
        ] {
            assert_eq!(
                cursor
                    .returned(&Local, &mut budget, &scopes, value)
                    .unwrap(),
                expected
            );
        }
    }
}
