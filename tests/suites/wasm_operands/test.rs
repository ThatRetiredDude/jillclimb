//! The private Wasm bridge must agree with the JS bootstrap's operand encoding.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::Value::Number;
use jillclimb_extension_operands::{
    Decoded, Field, OPERAND_WORDS, TypeUse, grown, integer, number, pack, signature, ty, unpack,
};
use jillclimb_wasm_host::{Local, wat};
use willclimb::module::{HeapType, ValType};
use willclimb::{Error, Limits, Reference, Value, parse};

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

/// Only GC references use the high word to request an external wrapper.
#[test]
fn operand_layout() {
    for value in [
        Value::I32(i32::MIN),
        Value::I64(i64::MIN),
        Value::I64(-1),
        Value::I64(1 << u32::BITS),
        Value::F32((-0.0_f32).to_bits()),
        Value::F64(f64::INFINITY.to_bits()),
        Value::Ref(Reference::Null),
        Value::Ref(Reference::Func(7)),
        Value::Ref(Reference::Extern(u32::MAX)),
        Value::Ref(Reference::Host(0)),
        Value::Ref(Reference::I31(0x7fff_ffff)),
        Value::Ref(Reference::Struct(8)),
        Value::Ref(Reference::Array(9)),
        Value::Ref(Reference::Exn(5)),
    ] {
        let [tag, low, high] =
            [Field::Tag, Field::Low, Field::High].map(|field| Number(pack(value, field).unwrap()));
        assert_eq!(unpack(&[tag, low, high]), Ok(Decoded::Value(value)));
        if let Value::Ref(r) = value {
            let wrap = matches!(
                r,
                Reference::I31(_) | Reference::Struct(_) | Reference::Array(_)
            );
            assert_eq!(
                unpack(&[tag, low, Number(1.0)]),
                Ok(if wrap {
                    Decoded::Wrap(r)
                } else {
                    Decoded::Value(value)
                })
            );
        }
    }
    for (i, field) in [Field::Tag, Field::Low, Field::High]
        .into_iter()
        .enumerate()
    {
        assert_eq!(Field::try_from(i), Ok(field));
    }
    assert_eq!(Field::try_from(OPERAND_WORDS), Err(Error::Argument));
    assert_eq!(
        unpack(&[Number(0.0); OPERAND_WORDS - 1]),
        Err(Error::Argument)
    );
    assert_eq!(unpack(&[Number(0.0); OPERAND_WORDS]), Err(Error::Argument));
}

/// The global mutability bit doubles as the table width bit, not a signature flag.
#[test]
fn type_flags() {
    const FUNC: u16 = 0x70;
    const NON_NULL: u16 = 0x80;
    const CONTEXT: u16 = 0x100;
    const CONCRETE: u16 = 0x200;
    let module = parse(
        &Local::default(),
        &wat(include_str!("cases/concrete.wat")),
        Limits::default(),
    )
    .unwrap();
    let view = module.view();
    let concrete = ValType::reference(false, HeapType::Type(0));
    let code = FUNC | NON_NULL | CONCRETE;
    assert_eq!(
        signature(view, (&[concrete], &[]), 0, 0),
        Ok(f64::from(code))
    );
    assert_eq!(
        ty(view, concrete, TypeUse::Global { mutable: true }),
        Ok(f64::from(code | CONTEXT))
    );
    assert_eq!(
        ty(
            view,
            ValType::reference(true, HeapType::Func),
            TypeUse::Table { wide: true }
        ),
        Ok(f64::from(FUNC | CONTEXT))
    );
}

/// Only the all-ones result denotes failed growth for each address width.
#[test]
fn growth() {
    assert_eq!(grown(Value::I32(-1)), Ok(None));
    assert_eq!(grown(Value::I64(-1)), Ok(None));
    assert_eq!(grown(Value::I32(-2)), Ok(Some(f64::from(u32::MAX - 1))));
    assert_eq!(grown(Value::I64(0)), Ok(Some(0.0)));
}
