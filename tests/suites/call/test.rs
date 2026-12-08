//! Native call argument behavior.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::future::{pending, poll_fn, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, Source, WorkStep};
use jillclimb_value::{ObjectId, Value};

/// A missing argument reads as undefined but does not extend the argument list.
#[test]
fn missing_argument() {
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[Value::Undefined],
    };
    assert_eq!(call.arg(0), Value::Undefined);
    assert_eq!(call.arg(usize::MAX), Value::Undefined);
    assert_eq!(call.args.len(), 1);
}

/// Widening a continuation preserves receiver, identity and argument order.
#[test]
fn callback_mapping() {
    let target = ObjectId::new(13);
    let values = [
        Value::Null,
        Value::Boolean(false),
        Value::Undefined,
        Value::Object(target),
    ];
    let step = CallStep::Call {
        callee: target,
        receiver: Value::Number(42.0),
        args: Arguments::Four(values),
        resume: 5u8,
    };
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step.map_resume(Some)
    else {
        panic!("lost callback")
    };
    assert_eq!(callee, target);
    assert_eq!(receiver, Value::Number(42.0));
    assert_eq!(args.as_ref(), values);
    assert_eq!(resume, Some(5));
}

/// A completed guest throw does not register a continuation.
#[test]
fn no_callback_on_completion() {
    let step: CallStep<()> = CallStep::Complete(BuiltinStep::Throw(Value::Null));
    let mapped: CallStep<()> = step.map_resume(|()| panic!("unexpected continuation"));
    assert!(matches!(
        mapped,
        CallStep::Complete(BuiltinStep::Throw(Value::Null))
    ));
}

/// Forwarding a constructor retains both identities and the unevaluated argument source.
#[test]
fn forward_construction() {
    let target = ObjectId::new(1);
    let alternate = ObjectId::new(2);
    let args = ObjectId::new(3);
    let step = CallStep::Forward {
        callee: target,
        receiver: Value::Undefined,
        new_target: Some(alternate),
        args: Source::ArrayLike(args),
        resume: 9u8,
    };
    let CallStep::Forward {
        callee,
        new_target,
        args: Source::ArrayLike(object),
        resume,
        ..
    } = step.map_resume(Some)
    else {
        panic!("lost forwarded call")
    };
    assert_eq!(callee, target);
    assert_eq!(new_target, Some(alternate));
    assert_eq!(object, args);
    assert_eq!(resume, Some(9));
}

/// Mapping a work request retains its exact size, including an empty window.
#[test]
fn map_register_request() {
    for size in [0, 1, usize::MAX] {
        let step = WorkStep::Prepare {
            slots: size,
            resume: 3u8,
        };
        let WorkStep::Prepare { slots, resume } = step.map_resume(Some) else {
            panic!("lost work request");
        };
        assert_eq!(slots, size);
        assert_eq!(resume, Some(3));
    }
    let step: WorkStep<()> = WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(Value::Null)));
    assert!(matches!(
        step.map_resume(|()| panic!("unexpected continuation")),
        WorkStep::<()>::Run(CallStep::Complete(BuiltinStep::Throw(Value::Null)))
    ));
}

/// An unfinished operation does not overwrite the caller's slot.
/// A host error propagates unchanged without mapping a continuation.
#[test]
fn wrap_result_slot() {
    let mut context = Context::from_waker(Waker::noop());
    let mut output = Err(12u16);
    {
        let future = jillclimb_call::wrap(pending(), Some::<u8>, &mut output);
        assert_eq!(pin!(future).poll(&mut context), Poll::Pending);
    }
    assert!(matches!(output, Err(12)));
    {
        let future = jillclimb_call::wrap(
            ready(Err(13)),
            |()| panic!("unexpected guest return"),
            &mut output,
        );
        assert_eq!(pin!(future).poll(&mut context), Poll::Ready(()));
    }
    assert!(matches!(output, Err(13)));
}

/// A work request is converted once, after its final poll. The
/// requested register count survives an intervening suspension.
#[test]
fn resumed_work_slot() {
    let converted = Cell::new(false);
    let mut output = Err(12u16);
    let mut waiting = true;
    {
        let request = poll_fn(|_| {
            if waiting {
                waiting = false;
                return Poll::Pending;
            }
            Poll::Ready(Ok(WorkStep::Prepare {
                slots: 17,
                resume: 5u8,
            }))
        });
        let mut context = Context::from_waker(Waker::noop());
        let mut future = pin!(jillclimb_call::map_into(
            request,
            |step| {
                assert!(!converted.replace(true));
                step.map_resume(Some)
            },
            &mut output
        ));
        assert_eq!(future.as_mut().poll(&mut context), Poll::Pending);
        assert!(!converted.get());
        assert_eq!(future.poll(&mut context), Poll::Ready(()));
    }
    assert!(converted.get());
    assert!(matches!(
        output,
        Ok(WorkStep::Prepare {
            slots: 17,
            resume: Some(5)
        })
    ));
}
