#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_bytecode::Cursor;
use jillclimb_policy::Fault;
use jillclimb_reference_slot::{read, write};
use jillclimb_value::{ObjectId, StringId, Value};

const NAME: StringId = StringId::new(17);

/// All scope IDs fit exactly, including the global environment and the
/// largest representable index. Missing names have a distinct encoding.
#[test]
fn round_trip() {
    let mut registers = [Value::Undefined; 4];
    for base in [None, Some(0), Some(1), Some(1 << 31), Some(u32::MAX)] {
        write::<()>(&mut registers, Cursor(1), NAME, base).unwrap();
        assert_eq!(read::<()>(&registers, Cursor(1)).unwrap(), (NAME, base));
        assert_eq!(registers[0], Value::Undefined);
        assert_eq!(registers[3], Value::Undefined);
    }
}

/// An overlapping reference or a for-in cursor invalidates the old
/// pair. Writes through an incomplete pair cannot change any register.
#[test]
fn crossed_pairs() {
    let mut registers = [Value::Undefined; 3];
    for (first, second) in [(Cursor(0), Cursor(1)), (Cursor(1), Cursor(0))] {
        write::<()>(&mut registers, first, NAME, Some(42)).unwrap();
        write::<()>(&mut registers, second, StringId::new(2), None).unwrap();
        assert_eq!(read::<()>(&registers, first), Err(Fault::InvalidState));
        registers[1] = Value::Object(ObjectId::new(9));
        assert_eq!(read::<()>(&registers, second), Err(Fault::InvalidState));
    }
    let original = registers;
    for key in [Cursor(2), Cursor(u32::MAX)] {
        assert_eq!(
            write::<()>(&mut registers, key, NAME, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(registers, original);
    }
    assert_eq!(read::<()>(&[], Cursor(0)), Err(Fault::InvalidState));
}

/// Only canonical non-negative u32 numbers or Null can be targets.
/// Reject malformed and uninitialized slots before realm validation.
#[test]
fn invalid_targets() {
    let mut registers = [Value::Undefined; 2];
    assert_eq!(read::<()>(&registers, Cursor(0)), Err(Fault::InvalidState));
    write::<()>(&mut registers, Cursor(0), NAME, None).unwrap();
    for target in [
        Value::Undefined,
        Value::Boolean(false),
        Value::String(NAME),
        Value::Number(-0.0),
        Value::Number(-1.0),
        Value::Number(0.5),
        Value::Number(f64::from(u32::MAX) + 1.0),
        Value::Number(f64::MAX),
        Value::Number(f64::NAN),
        Value::Number(f64::INFINITY),
        Value::Number(f64::NEG_INFINITY),
    ] {
        registers[0] = target;
        assert_eq!(read::<()>(&registers, Cursor(0)), Err(Fault::InvalidState));
    }
}
