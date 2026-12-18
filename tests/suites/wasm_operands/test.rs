//! Type, address and growth conversions at the WebAssembly boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::Value::Number;
use jillclimb_extension_operands::{grown, integer, number, ty};
use jillclimb_wasm_host::{Local, wat};
use willclimb::module::{HeapType, ValType};
use willclimb::{Error, Limits, Value, parse};

/// Reject imprecise addresses in both directions without rejecting negative zero.
#[test]
fn safe_integer() {
    const MAX: usize = 9_007_199_254_740_991;
    let max = number(MAX).unwrap();
    assert_eq!(integer(&Number(0.0)), Ok(0));
    assert_eq!(integer(&Number(-0.0)), Ok(0));
    assert_eq!(integer(&Number(max)), Ok(i64::try_from(MAX).unwrap()));
    assert_eq!(integer(&Number(-max)), Ok(-i64::try_from(MAX).unwrap()));
    assert_eq!(number(MAX + 1), Err(Error::Overflow));
    for n in [max + 1.0, -max - 1.0, 0.5, f64::INFINITY, f64::NAN] {
        assert_eq!(integer(&Number(n)), Err(Error::Argument));
    }
}

/// A concrete function reference keeps its nullability at the JS boundary.
#[test]
fn function_type() {
    use jillclimb_extension_operands::{NON_NULL, Tag};
    let module = parse(
        &Local::default(),
        &wat(include_str!("cases/concrete.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = module.view();
    let concrete = ValType::reference(false, HeapType::Type(0));
    assert_eq!(ty(view, concrete), Ok(Tag::FUNC.0 | NON_NULL));
    assert_eq!(
        ty(view, ValType::reference(true, HeapType::Func)),
        Ok(Tag::FUNC.0)
    );
}

/// Only the all-ones result denotes failed growth for each address width.
#[test]
fn growth() {
    assert_eq!(grown(Value::I32(-1)), Ok(None));
    assert_eq!(grown(Value::I64(-1)), Ok(None));
    assert_eq!(
        grown(Value::I32(-2)),
        Ok(Some(usize::try_from(u32::MAX - 1).unwrap()))
    );
    assert_eq!(grown(Value::I64(0)), Ok(Some(0)));
}
