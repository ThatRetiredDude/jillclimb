//! Native call argument behavior.
#![cfg(test)]
#![forbid(unsafe_code)]

use call::{Arguments, BuiltinStep, Call, CallStep, Source, WorkStep};
use value::{ObjectId, Value};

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
