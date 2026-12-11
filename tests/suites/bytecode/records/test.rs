#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt::Debug;
use std::io::{ErrorKind, Write};

use jillclimb_records::{
    CONSTANT_BYTES, Constant, Encoding, FUNCTION_BYTES, Function, INSTRUCTION_BYTES, Instruction,
    Limbs, MODULE_ENTRY_BYTES, ModuleEntry, Text,
};

/// All admitted opcode/selector pairs and operand bits round-trip exactly.
#[test]
fn all_instruction_encodings() {
    let mut count = 0;
    for header in 0..=u16::MAX {
        let mut bytes = [0; INSTRUCTION_BYTES];
        bytes[..2].copy_from_slice(&header.to_le_bytes());
        let Some(mut instruction) = Instruction::decode(&bytes) else {
            continue;
        };
        // Distinct high bits expose truncation or reordering. Unused
        // words are padding and their nonzero encodings must be rejected.
        for (offset, word) in [(2, u32::MAX), (6, 0x8123_4567), (10, 0x7654_3210)] {
            let mut trial = bytes;
            trial[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
            if let Some(decoded) = Instruction::decode(&trial) {
                bytes = trial;
                instruction = decoded;
            }
        }
        let mut encoded = [0xff; INSTRUCTION_BYTES];
        instruction.encode(&mut encoded).unwrap();
        assert_eq!(encoded, bytes);
        count += 1;
    }
    assert_eq!(count, 164);
}

/// Every function kind preserves its name, strictness, entry and source range.
#[test]
fn functions() {
    for tag in 0..=12 {
        let mut bytes = [0; FUNCTION_BYTES];
        bytes[..2].copy_from_slice(&[tag, 3]);
        for (word, value) in bytes[2..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip([8u32, 4, 2, 1, 6, 17])
        {
            *word = value.to_le_bytes();
        }
        let function = Function::decode(&bytes).unwrap();
        let mut encoded = [0xff; FUNCTION_BYTES];
        function.encode(&mut encoded).unwrap();
        assert_eq!(encoded, bytes);
    }
}

/// Only module bindings carry declaration selectors. Other rows require zero padding.
#[test]
fn module_rows() {
    for tag in 0..=9 {
        for selector in 0..=8 {
            let mut bytes = [0; MODULE_ENTRY_BYTES];
            bytes[..2].copy_from_slice(&[tag, selector]);
            if tag != 8 && selector != 0 {
                assert!(ModuleEntry::decode(&bytes).is_none());
                continue;
            }
            let entry = ModuleEntry::decode(&bytes).unwrap();
            let mut encoded = [0xff; MODULE_ENTRY_BYTES];
            entry.encode(&mut encoded).unwrap();
            assert_eq!(encoded, bytes);
        }
    }
}

/// Compare bits so a NaN payload or negative zero cannot silently change.
/// Pool ranges retain their respective UTF-16 and limb units.
#[test]
fn constants() {
    for value in [
        Constant::Undefined,
        Constant::Null,
        Constant::Boolean(true),
        Constant::Number(f64::from_bits(0xfff8_0000_0000_0123)),
        Constant::Number(-0.0),
        Constant::String(Text { start: 3, len: 7 }),
        Constant::BigInt(Limbs { start: 5, len: 2 }),
    ] {
        let mut original = [0; CONSTANT_BYTES];
        value.encode(&mut original).unwrap();
        let decoded = Constant::decode(&original).unwrap();
        let mut encoded = [0xff; CONSTANT_BYTES];
        decoded.encode(&mut encoded).unwrap();
        assert_eq!(encoded, original);
    }
}

fn check_slot<T>(record: T, width: usize)
where
    T: Encoding + Copy + PartialEq + Debug,
{
    let mut encoded = vec![0xff; width + 1];
    record.encode(&mut encoded[..width]).unwrap();
    assert_eq!(T::decode(&encoded[..width]), Some(record));
    for len in (0..width).chain([width + 1]) {
        assert_eq!(T::decode(&encoded[..len]), None);
        let mut destination = vec![0xff; len];
        assert_eq!(record.encode(&mut destination), None);
        assert_eq!(destination, vec![0xff; len]);
    }
}

/// Reject both truncated and oversized views before touching the output.
/// A pool length must come from the same record as its offset.
#[test]
fn exact_slots() {
    assert_eq!((INSTRUCTION_BYTES, MODULE_ENTRY_BYTES), (14, 10));
    assert_eq!((FUNCTION_BYTES, CONSTANT_BYTES), (26, 9));
    check_slot(Instruction::EnterScope, INSTRUCTION_BYTES);
    check_slot(ModuleEntry::ExportStar, MODULE_ENTRY_BYTES);
    check_slot(
        Function::decode(&[0; FUNCTION_BYTES]).unwrap(),
        FUNCTION_BYTES,
    );
    check_slot(Constant::String(Text { start: 3, len: 7 }), CONSTANT_BYTES);
    check_slot(Constant::BigInt(Limbs { start: 5, len: 2 }), CONSTANT_BYTES);
}

/// An absent operand or name must have zero payload. Flag and constant
/// encodings must be canonical even when no guest uses their values.
#[test]
fn malformed_fields() {
    let mut instruction = [0; INSTRUCTION_BYTES];
    instruction[0] = 3; // Return has only one operand.
    instruction[6] = 1;
    assert_eq!(Instruction::decode(&instruction), None);
    let mut request = [0; MODULE_ENTRY_BYTES];
    request[6] = 1;
    assert_eq!(ModuleEntry::decode(&request), None);
    let mut function = [0; FUNCTION_BYTES];
    function[14] = 7;
    for flags in 0..=u8::MAX {
        function[1] = flags;
        assert_eq!(
            Function::decode(&function).is_some(),
            matches!(flags, 2 | 3)
        );
    }
    for (kind, invalid) in [(0, 1), (1, 1), (2, 2), (6, 0), (255, 0)] {
        let mut bytes = [0; CONSTANT_BYTES];
        bytes[0] = kind;
        bytes[1] = invalid;
        assert_eq!(Constant::decode(&bytes), None);
    }
}

/// Diagnostics preserve operand types and selectors without resolving
/// pool IDs. A bounded output sink must report a short write.
#[test]
fn diagnostics() {
    use jillclimb_records::{Condition, ConstantId, Declaration, Register, Target};

    let branch = Instruction::Branch {
        test: Register(2),
        target: Target(4),
        when: Condition::Nullish,
    };
    let binding = ModuleEntry::Binding {
        name: ConstantId(7),
        kind: Declaration::Let,
    };
    assert_eq!(
        format!("{branch:?}"),
        "Branch { test: Register(2), target: Target(4), when: Nullish }"
    );
    assert_eq!(
        format!("{binding:?}"),
        "Binding { name: ConstantId(7), kind: Let }"
    );
    assert_eq!(format!("{:?}", ModuleEntry::ExportStar), "ExportStar");
    let mut prefix = [0; 12];
    assert_eq!(
        write!(&mut prefix[..], "{branch:?}").unwrap_err().kind(),
        ErrorKind::WriteZero
    );
    assert_eq!(&prefix, b"Branch { tes");
}
