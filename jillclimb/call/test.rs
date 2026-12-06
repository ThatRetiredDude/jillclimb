//! Native call argument behavior.
#![cfg(test)]
#![forbid(unsafe_code)]

use call::Call;
use value::Value;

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
