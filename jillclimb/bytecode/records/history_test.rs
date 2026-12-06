#![forbid(unsafe_code)]
#![cfg(test)]

use code_history::{CodeRecord, Upgrade};
use records::{
    CONSTANT_BYTES, Constant, Encoding, FUNCTION_BYTES, Function, INSTRUCTION_BYTES, Instruction,
    Limbs, MODULE_ENTRY_BYTES, ModuleEntry, Text,
};

// (Writer, last tag, compatible tag/selector pairs) from the record
// declarations at the end of each version. V2 added tags without bumping
// the version. Four of its 114 encodings used single-slot references.
const WRITERS: &[(u32, u8, usize)] = &[
    (2, 61, 110),
    (3, 66, 123),
    (4, 66, 123),
    (5, 70, 128),
    (6, 71, 129),
    (7, 71, 129),
    (8, 75, 134),
    (9, 82, 143),
    (10, 84, 150),
    (11, 84, 150),
    (12, 85, 151),
    (13, 86, 152),
];

/// Every representable header traverses each compatible path unchanged.
/// Future tags and selectors must fail at the first edge, even on old tags.
#[test]
fn all_instruction_encodings() {
    let mut records = Vec::new();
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
        records.push((bytes, instruction));
    }
    for &(version, last_tag, count) in WRITERS {
        let steps = Upgrade::image(version).unwrap().steps();
        let mut admitted = 0;
        for &(original, mut instruction) in &records {
            let [opcode, selector, ..] = original;
            if opcode > last_tag
                || (version == 2 && (56..=58).contains(&opcode))
                || (version < 5 && (opcode, selector) == (8, 8))
                || (version < 9 && (opcode, selector) == (65, 4))
            {
                let step = steps[0];
                assert_eq!(
                    instruction.upgrade(step),
                    Err(step.incompatible(CodeRecord::Instruction))
                );
                continue;
            }
            for &step in steps {
                instruction = instruction.upgrade(step).unwrap();
                let mut encoded = [0xff; INSTRUCTION_BYTES];
                instruction.encode(&mut encoded).unwrap();
                assert_eq!(encoded, original);
            }
            admitted += 1;
        }
        assert_eq!(admitted, count, "writer {version}");
    }
}

/// V9 derived constructors must never be smuggled through an older
/// function table. Preserve entry, name, strictness and source positions.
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
        for &step in Upgrade::image(2).unwrap().steps() {
            if tag == 12 && step.from() < 9 {
                assert_eq!(
                    function.upgrade(step),
                    Err(step.incompatible(CodeRecord::Function))
                );
            } else {
                assert_eq!(function.upgrade(step).unwrap(), function);
            }
        }
    }
}

/// Module bindings admit only var, let and const. Later instruction
/// selectors on the same Declaration enum cannot change that set.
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
            for &step in Upgrade::image(2).unwrap().steps() {
                if selector > 2 {
                    assert_eq!(
                        entry.upgrade(step),
                        Err(step.incompatible(CodeRecord::ModuleEntry))
                    );
                } else {
                    assert_eq!(entry.upgrade(step).unwrap(), entry);
                }
            }
        }
    }
}

/// Compare bits so a NaN payload or negative zero cannot silently change.
/// Pool ranges retain their respective UTF-16 and limb units at each edge.
#[test]
fn constants() {
    for mut value in [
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
        for &step in Upgrade::image(2).unwrap().steps() {
            value = value.upgrade(step).unwrap();
            let mut encoded = [0xff; CONSTANT_BYTES];
            value.encode(&mut encoded).unwrap();
            assert_eq!(encoded, original);
        }
    }
}
