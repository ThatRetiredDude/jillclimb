//! Differential and resource boundary checks for decoding and validation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering;

use jillclimb_wasm_host::{Local, wat};
use wasmparser::{Validator, WasmFeatures};
use willclimb::module::{HeapType, Layout, Span, ValType, decode, opcode as op, parse_sized};
use willclimb::{Limits, ParseError, parse};

const EXAMPLE: &str = r#"(module
    (type $pair (struct (field (mut i32)) (field f32)))
    (type $vec (array i8))
    (memory 1 2)
    (data (i32.const 0) "a")
    (table 1 funcref)
    (elem (i32.const 0) func 0)
    (tag (param i32))
    (func (export "f") (param i32) (result i32)
        (local i32)
        local.get 0
        if (result i32)
            struct.new_default $pair
            struct.get $pair 0
        else
            i32.const 0
            array.new_default $vec
            array.len
        end))"#;

/// Small seeds stay below the oracle's implementation limits. Vary
/// every byte, including sizes, indices, opcodes, immediates and delimiters.
#[test]
fn compare_all_single_byte_mutations() {
    compare_mutations(EXAMPLE);
    compare_mutations(
        "(module (memory 1 2 shared)
            (func (result i64) atomic.fence i32.const 0 i64.const 2 i64.atomic.rmw16.add_u))",
    );
    compare_mutations(
        "(module (tag (param i32)) (func try try i32.const 1 throw 0 delegate 0
            catch 0 drop catch_all rethrow 0 end))",
    );
}

fn compare_mutations(example: &str) {
    let host = Local::default();
    let features = WasmFeatures::WASM3.union(WasmFeatures::LEGACY_EXCEPTIONS);
    let mut bytes = wat(example);
    parse(&host, &bytes, Limits::default()).unwrap();
    for i in 0..bytes.len() {
        let saved = bytes[i];
        for byte in 0..=255 {
            bytes[i] = byte;
            let actual = parse(&host, &bytes, Limits::default()).map(|_| ());
            let reference = Validator::new_with_features(features)
                .validate_all(&bytes)
                .map(|_| ());
            assert_eq!(
                actual.is_ok(),
                reference.is_ok(),
                "offset {i} byte {byte}, willclimb {actual:?}, wasmparser {reference:?}"
            );
        }
        bytes[i] = saved;
    }
}

/// Sparse local declarations and polymorphic array inputs cost space
/// proportional to the binary even when their repeat count is `u32::MAX`.
#[test]
fn repeat_counts_do_not_expand_during_validation() {
    let host = Local::default();
    let limits = Limits {
        bytes: 4096,
        work: 4096,
    };
    let body =
        wat("(module (type $a (array i32)) (func unreachable array.new_fixed $a 4294967295 drop))");
    parse(&host, &body, limits).unwrap();
    let source=b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x0a\x01\x08\x01\xff\xff\xff\xff\x0f\x7f\x0b";
    let module = parse(&host, source, limits).unwrap();
    let v = module.view();
    assert_eq!(v.locals.len(), 1);
    assert_eq!(v.locals[0].count, u32::MAX);
}

/// SIMD subcode 256 must neither wrap to SIMD zero nor carry into atomic
/// zero. Unlike either zero, it consumes no memory immediate.
#[test]
fn prefix_and_subcode_select_the_instruction() {
    for (bytes, expected) in [
        (&[0xfd, 0x80, 2][..], op::I8X16_RELAXED_SWIZZLE),
        (&[0xfd, 0, 4, 0], op::V128_LOAD),
        (&[0xfe, 0, 2, 0], op::MEMORY_ATOMIC_NOTIFY),
        (&[0xfe, 3, 0], op::ATOMIC_FENCE),
    ] {
        let instruction = decode(bytes, 0).unwrap();
        assert_eq!(instruction.op, expected);
        assert_eq!(instruction.next, bytes.len());
    }
}

/// Reserved immediate flags, opcode holes and malformed control must fail
/// during decoding, even if the module also has an invalid type index.
#[test]
fn decode_before_validation() {
    let host = Local::default();
    for b in [
        &[0x1f, 0x40, 1, 4][..],
        &[0x27],
        &[0xfb, 0x18, 4],
        &[0xfc, 0x12],
        &[0xfd, 0xbb, 1],
        // Both subcodes would select i8x16.swizzle after truncation.
        &[0xfd, 0x8e, 0x80, 4],
        &[0xfd, 0x8e, 0x80, 0x80, 0x80, 0x10],
        &[0xfe, 3, 1], // atomic.fence requires a reserved zero byte.
        &[0xfe, 4],
    ] {
        assert_eq!(decode(b, 0), Err(ParseError::Malformed), "{b:?}");
    }
    for sections in [
        &[7, 4, 1, 0, 5, 0][..],
        &[11, 2, 1, 3],
        &[13, 3, 1, 1, 0],
        &[4, 3, 1, 0x40, 1],
        &[9, 2, 1, 8],
        &[9, 3, 1, 1, 1],
        &[3, 2, 1, 5, 10, 5, 1, 3, 0, 0x0b, 0],
        &[3, 2, 1, 5, 10, 9, 1, 7, 0, 4, 0x40, 5, 5, 0x0b, 0x0b],
        &[3, 2, 1, 5, 10, 8, 1, 6, 0, 2, 0x40, 5, 0x0b, 0x0b],
    ] {
        let mut bytes = b"\0asm\x01\0\0\0".to_vec();
        bytes.extend_from_slice(sections);
        assert_eq!(
            parse(&host, &bytes, Limits::default()).err(),
            Some(ParseError::Malformed),
            "{bytes:?}"
        );
    }
}

/// A fresh attempt after any bounded failure reconstructs the same
/// control ranges. Exercise every partial reservation and work allowance.
#[test]
fn retry_partial_validation() {
    let host = Local::default();
    let bytes = wat(EXAMPLE);
    let limits = Limits {
        bytes: usize::MAX,
        work: usize::MAX,
    };
    let module = parse(&host, &bytes, limits).unwrap();
    let v = module.view();
    assert_eq!(v.name(v.exports[0].name).unwrap(), "f");
    assert_eq!(v.controls.len(), 1);
    let pc = v.controls[0].0;
    let control = v.control(pc).unwrap();
    assert_eq!(decode(v.bytes, pc).unwrap().op, op::IF);
    assert_eq!(
        decode(v.bytes, control.otherwise.unwrap()).unwrap().op,
        op::ELSE
    );
    assert_eq!(decode(v.bytes, control.end).unwrap().op, op::END);
    assert_eq!(v.control(control.end), Err(ParseError::Invalid));
    assert_eq!(
        v.group_cost(Span { start: 0, len: 0 }),
        Err(ParseError::Invalid)
    );
    for storage in [true, false] {
        let mut complete = false;
        for n in 0..=16_384 {
            let limited = if storage {
                Limits { bytes: n, ..limits }
            } else {
                Limits { work: n, ..limits }
            };
            match parse(&host, &bytes, limited) {
                Ok(recovered) => {
                    assert!(n > 0);
                    assert_eq!(recovered.view().control(pc).unwrap(), control);
                    complete = true;
                    break;
                }
                Err(error) => assert_eq!(error, ParseError::Limit),
            }
        }
        assert!(complete);
    }
    host.cancelled.store(true, Ordering::SeqCst);
    assert_eq!(
        parse(&host, &bytes, limits).err(),
        Some(ParseError::Cancelled)
    );
    host.cancelled.store(false, Ordering::SeqCst);
    let forged = Layout {
        controls: usize::MAX,
        ..Layout::default()
    };
    assert_eq!(
        parse_sized(&host, &bytes, limits, &forged).err(),
        Some(ParseError::Capacity)
    );
    let refused = Local {
        capacity_bytes: 0,
        ..Local::default()
    };
    let error = parse(&refused, &bytes, limits).err().unwrap();
    assert_eq!(error, ParseError::Allocation);
    assert!(error.to_string().contains("Allocation"));
}

/// Having the right numeric index is insufficient when the referenced
/// type has the wrong composite shape or a required operand is absent.
#[test]
fn wrong_composite_and_missing_inputs() {
    let host = Local::default();
    for source in [
        "(module (type $a (array i8)) (func struct.new_default $a drop))",
        "(module (type $s (struct)) (func i32.const 0 array.new_default $s drop))",
        "(module (type $a (array i8)) (func array.new_fixed $a 1 drop))",
        "(module (type $s (struct)) (func ref.null $s call_ref $s))",
    ] {
        assert_eq!(
            parse(&host, &wat(source), Limits::default()).err(),
            Some(ParseError::Invalid),
            "{source}"
        );
    }
}

/// Module views are plain borrowed data. Subtype checks reject cycles
/// even if a caller substitutes unvalidated type descriptors.
#[test]
fn supertype_traversal_is_bounded() {
    let host = Local::default();
    let module = parse(&host, &wat(EXAMPLE), Limits::default()).unwrap();
    let mut view = module.view();
    let mut types = view.types.to_vec();
    types[0].supertype = Some(0);
    view.types = &types;
    let ty = |n| ValType::reference(false, HeapType::Type(n));
    assert_eq!(view.matches(ty(0), ty(1)), Err(ParseError::Invalid));
}
