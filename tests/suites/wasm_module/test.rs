//! Differential and resource boundary checks for decoding and validation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::pin::pin;
use std::sync::atomic::Ordering;
use std::task::{Context, Waker};

use jillclimb_wasm_host::{Damage, Local, run, wat};
use wasmparser::{Validator, WasmFeatures};
use willclimb::module::{
    Funding, HeapType, Layout, Span, ValType, decode, opcode as op, parse_funded, parse_sized,
};
use willclimb::{Limits, ParseError, parse};

const EXAMPLE: &str = include_str!("cases/example.wat");

struct AfterBytes<'a> {
    host: &'a Local,
    remaining: usize,
    damage: Damage,
}
impl Funding for AfterBytes<'_> {
    async fn fund(&mut self, work: usize, _: usize) -> Result<(), ParseError> {
        if work == 1 && self.remaining > 0 {
            self.remaining -= 1;
            if self.remaining == 0 {
                self.host.faults().next = Some(self.damage);
            }
        }
        Ok(())
    }
}

/// A module may move, but a host may not switch to other executable
/// bytes of exactly the same length after validation.
#[test]
fn retained_binary() {
    use climb_byte_location::AlignedLocation;
    use std::cell::Cell;
    use willclimb_sections::Binary;

    struct Bytes<'a, B> {
        selected: &'a Cell<usize>,
        images: [B; 2],
    }

    impl<B: AsRef<[u8]>> AsRef<[u8]> for Bytes<'_, B> {
        fn as_ref(&self) -> &[u8] {
            self.images[self.selected.get()].as_ref()
        }
    }

    fn exercise<B>(images: [B; 2])
    where
        B: AsRef<[u8]>,
    {
        let selected = Cell::new(0);
        let storage = Bytes {
            selected: &selected,
            images,
        };
        let original = storage.as_ref().to_vec();
        let targets = AlignedLocation::of(&(), &[]).unwrap();
        let sealed = Binary::seal(storage, original.len(), targets).unwrap();
        let moved = Box::new(sealed);
        assert_eq!(moved.read(), Some(original.as_slice()));
        selected.set(1);
        assert_eq!(moved.read(), None);
        selected.set(0);
        assert_eq!(moved.read(), Some(original.as_slice()));
    }

    let original = wat(include_str!("cases/exercise.wat"));
    let other = wat(include_str!("cases/exercise_2.wat"));
    assert_eq!(original.len(), other.len());
    exercise([original, other]);
    exercise([[42], [9]]);
    let targets = AlignedLocation::of(&(), &[]).unwrap();
    assert_eq!(
        Binary::seal([42], 2, targets).err(),
        Some(ParseError::Capacity)
    );
}

/// A shorter loan from the same address cannot pass the executable region check.
#[test]
fn retained_extent() {
    use climb_byte_location::Location;

    let bytes = [42, 9];
    let full = Location::of(&bytes, &bytes);
    assert!(Location::of(&bytes, &bytes[..1]) != full);
    let external = bytes.to_vec();
    let full = Location::of(&external, &external);
    assert!(Location::of(&external, &external[..1]) != full);
}

/// An inline entry table can move without selecting a different row.
#[test]
fn retained_function_rows() {
    use climb_byte_location::AlignedLocation;
    use willclimb::module::Func;

    let rows = [[Func::new(0, 0)], [Func::new(0, 1)]];
    let location = AlignedLocation::of(&rows, &rows[0]).unwrap();
    let moved = Box::new(rows);
    assert!(AlignedLocation::of(&*moved, &moved[0]).unwrap() == location);
    assert!(AlignedLocation::of(&*moved, &moved[1]).unwrap() != location);
    let external = moved[0].to_vec();
    assert!(AlignedLocation::of(&external, &external).unwrap() != location);
    // Unaligned bytes require the full-width location representation.
    assert!(AlignedLocation::of(&[0_u8], &[0_u8]).is_none());
}

/// Small seeds stay below the oracle's implementation limits. Vary
/// every byte, including sizes, indices, opcodes, immediates and delimiters.
#[test]
fn compare_all_single_byte_mutations() {
    compare_mutations(EXAMPLE);
    compare_mutations(include_str!("cases/shared_atomics.wat"));
    compare_mutations(include_str!("cases/legacy_exceptions.raw.wat"));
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
    let body = wat(include_str!(
        "cases/repeat_counts_do_not_expand_during_validation.wat"
    ));
    parse(&host, &body, limits).unwrap();
    let source=b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x0a\x01\x08\x01\xff\xff\xff\xff\x0f\x7f\x0b";
    let module = parse(&host, source, limits).unwrap();
    let v = *module.metadata().unwrap().view();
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
    let v = *module.metadata().unwrap().view();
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
                    assert_eq!(
                        recovered.metadata().unwrap().view().control(pc).unwrap(),
                        control
                    );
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
        include_str!("cases/array_as_struct.wat"),
        include_str!("cases/struct_as_array.wat"),
        include_str!("cases/missing_array_input.wat"),
        include_str!("cases/struct_as_function.wat"),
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
    let mut view = *module.metadata().unwrap().view();
    let mut types = view.types.to_vec();
    types[0].inheritance = willclimb::module::Inheritance::new(true, Some(0));
    view.types = &types;
    let ty = |n| ValType::reference(false, HeapType::Type(n));
    assert_eq!(view.matches(ty(0), ty(1)), Err(ParseError::Invalid));
}

/// The decoder produces ordered, addressable limits in pages or table elements.
/// Shared limits require a maximum and are only legal in memory declarations.
#[test]
fn declaration_limits() {
    use willclimb::module::{MemoryBounds, PAGE_BYTES, Reader, TableBounds};

    let pages32 = 1_u64 << (u32::BITS - PAGE_BYTES.trailing_zeros());
    let pages64 = 1_u64 << (u64::BITS - PAGE_BYTES.trailing_zeros());
    for (wide, pages) in [(false, pages32), (true, pages64)] {
        assert_eq!(
            MemoryBounds::new(wide, pages, None).unwrap().ceiling(),
            pages
        );
        assert_eq!(
            MemoryBounds::new(wide, pages + 1, None),
            Err(ParseError::Invalid)
        );
        assert_eq!(
            MemoryBounds::new_shared(wide, 0, pages + 1),
            Err(ParseError::Invalid)
        );
        TableBounds::new(wide, pages + 1, None).unwrap();
    }
    TableBounds::new(true, u64::MAX, None).unwrap();
    assert_eq!(
        TableBounds::new(false, u64::MAX, None),
        Err(ParseError::Invalid)
    );

    let reversed = [1, 2, 1];
    assert_eq!(
        Reader::new(&reversed).table_bounds(),
        Err(ParseError::Invalid)
    );
    assert_eq!(
        Reader::new(&reversed).memory_bounds(),
        Err(ParseError::Invalid)
    );
    let shared = [3, 0, 0];
    let memory = Reader::new(&shared).memory_bounds().unwrap();
    assert!(memory.shared());
    assert_eq!(memory.maximum(), Some(0));
    assert_eq!(
        Reader::new(&shared).table_bounds(),
        Err(ParseError::Malformed)
    );
    assert_eq!(
        Reader::new(&[2, 0]).memory_bounds(),
        Err(ParseError::Malformed)
    );
}

/// Invalid bounds cannot suppress a syntax error in a later section.
#[test]
fn bounds_after_syntax() {
    const UNKNOWN_SECTION: u8 = 0xff;
    let host = Local::default();
    for program in [
        include_str!("cases/invalid_memory_bounds.wat"),
        include_str!("cases/invalid_shared_bounds.wat"),
        include_str!("cases/invalid_table_bounds.wat"),
        include_str!("cases/invalid_initialized_bounds.wat"),
        include_str!("cases/invalid_imported_memory_bounds.wat"),
        include_str!("cases/invalid_imported_table_bounds.wat"),
    ] {
        let mut source = wat(program);
        assert_eq!(
            parse(&host, &source, Limits::default()).err(),
            Some(ParseError::Invalid)
        );
        source.push(UNKNOWN_SECTION);
        assert_eq!(
            parse(&host, &source, Limits::default()).err(),
            Some(ParseError::Malformed)
        );
    }
}

/// Start index zero is present. An impossible index cannot encode absence
/// or mask malformed syntax later in the binary.
#[test]
fn retained_start() {
    const UNKNOWN_SECTION: u8 = 0xff;
    let host = Local::default();
    for (program, expected) in [
        (include_str!("cases/import_without_start.wat"), None),
        (include_str!("cases/import_start_zero.wat"), Some(0)),
    ] {
        let source = wat(program);
        let module = parse(&host, &source, Limits::default()).unwrap();
        let image = module.checked_image(&host).unwrap();
        assert_eq!(image.view().start, expected);
    }
    let mut source = wat(&format!(
        include_str!("cases/retained_start_2.wat.in"),
        u32::MAX
    ));
    assert_eq!(
        parse(&host, &source, Limits::default()).err(),
        Some(ParseError::Invalid)
    );
    source.push(UNKNOWN_SECTION);
    assert_eq!(
        parse(&host, &source, Limits::default()).err(),
        Some(ParseError::Malformed)
    );
}

/// A nested section retains absolute offsets but can consume only its own bytes.
#[test]
fn nested_sections() {
    use willclimb::module::{Error, Reader};
    let bytes = [4, 2, 1, b'a', b'b', b'c'];
    assert!(Reader::at(&bytes, usize::MAX).is_err());
    assert!(Reader::at(&bytes, bytes.len()).unwrap().done());
    let mut reader = Reader::new(&bytes);
    let mut outer = reader.section().unwrap();
    let mut inner = outer.section().unwrap();
    assert_eq!(inner.position(), 2);
    assert_eq!(inner.remaining(), &[1, b'a']);
    assert_eq!(inner.take(usize::MAX).unwrap_err(), Error::Malformed);
    assert_eq!(inner.name().unwrap().slice(&bytes).unwrap(), b"a");
    assert_eq!(inner.position(), 4);
    assert_eq!(inner.byte(), Err(Error::Malformed));
    assert_eq!(outer.byte().unwrap(), b'b');
    assert_eq!(reader.byte().unwrap(), b'c');
}

/// All final LEB128 bytes obey the sign and range of the consuming operand.
#[test]
fn leb_padding() {
    use willclimb::module::{Block, Error, Immediate, Reader};
    for last in u8::MIN..=u8::MAX {
        let narrow = [0x41, 0xff, 0xff, 0xff, 0xff, last];
        let wide = [
            0x42, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, last,
        ];
        assert_eq!(
            decode(&narrow, 0).is_ok(),
            matches!(last, 0..=7 | 120..=127)
        );
        assert_eq!(decode(&wide, 0).is_ok(), matches!(last, 0 | 127));
        let load = [
            0x28, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, last,
        ];
        assert_eq!(decode(&load, 0).is_ok(), last <= 1);
        assert_eq!(Reader::new(&narrow[1..]).u32().is_ok(), last <= 15);
        assert_eq!(Reader::new(&narrow[1..]).block().is_ok(), last <= 15);
    }
    assert!(matches!(
        decode(&[0x41, 0x7f], 0).unwrap().arg,
        Immediate::I32(-1)
    ));
    let last = [0xff, 0xff, 0xff, 0xff, 0x0f];
    assert!(matches!(
        Reader::new(&last).block(),
        Ok(Block::Type(u32::MAX))
    ));
    let negative = [0xff, 0x7f];
    assert_eq!(
        Reader::new(&negative).block().unwrap_err(),
        Error::Malformed
    );
    assert_eq!(Reader::new(&negative).u32().unwrap(), 16_383);
}

/// Abandoning a parked parse cannot reuse already granted work. The
/// ungranted request is not debited, and retry still honors the allowance.
#[test]
fn abandoned_parse_keeps_granted_work() {
    struct Once(bool);
    impl Funding for Once {
        async fn fund(&mut self, _: usize, _: usize) -> Result<(), ParseError> {
            if self.0 {
                return pending().await;
            }
            self.0 = true;
            Ok(())
        }
    }
    let host = Local::default();
    let bytes = wat(EXAMPLE);
    let mut left = Limits {
        work: bytes.len() + 1,
        ..Limits::default()
    };
    let layout = Layout::default();
    let mut funding = Once(false);
    {
        let mut future = pin!(parse_funded(
            &host,
            &bytes,
            &mut left,
            &layout,
            &mut funding
        ));
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    assert_eq!(left.work, 1);
    assert_eq!(left.bytes, Limits::default().bytes);
    assert!(matches!(parse(&host, &bytes, left), Err(ParseError::Limit)));
}

/// Parsing and validating GC and control instructions fits the native
/// stack of a small worker. Compile the fixture off the measured stack.
#[test]
fn small_worker_stack() {
    let bytes = wat(EXAMPLE);
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let host = Local::default();
            parse(&host, &bytes, Limits::default()).unwrap();
            let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
            jillclimb_wasm_host::run(store.parse(&bytes, &mut Limits::default()))
                .unwrap()
                .unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A parser must not validate a binary different from the one it retains.
#[test]
fn exchanged_bytes() {
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let host = Local::default();
    for damage in [Damage::ReversePair, Damage::SwapPrefix] {
        host.faults().next = Some(damage);
        assert_eq!(
            parse(&host, &bytes, Limits::default()).err(),
            Some(ParseError::Capacity)
        );
        assert!(host.faults().next.is_none());
        assert_eq!(
            parse(&host, &bytes, Limits::default())
                .unwrap()
                .metadata()
                .unwrap()
                .view()
                .bytes,
            bytes
        );
    }
}

/// The host may swap earlier storage while appending. That must not change
/// a guest load, the destination of an indirect call, or the signature of a
/// function. These modules make each relevant array reach three rows first.
#[test]
fn exchanged_section_rows() {
    let host = Local::default();
    for (source, expected) in [
        (include_str!("cases/exchanged_section_rows.wat"), 66),
        (include_str!("cases/exchanged_section_rows_2.wat"), 7),
        (include_str!("cases/exchanged_section_rows_3.wat"), 7),
        (include_str!("cases/exchanged_section_rows_4.wat"), 1),
        (include_str!("cases/exchanged_closed_branches.wat"), 7),
        (include_str!("cases/exchanged_section_rows_6.wat"), 7),
        (include_str!("cases/exchanged_section_rows_7.wat"), 9),
        (include_str!("cases/exchanged_section_rows_8.wat"), 7),
        (include_str!("cases/exchanged_section_rows_9.wat"), 7),
    ] {
        let bytes = wat(source);
        let clean = parse(&host, &bytes, Limits::default()).unwrap();
        let mut funding = AfterBytes {
            host: &host,
            remaining: bytes.len(),
            damage: Damage::SwapPrefix,
        };
        let changed = run(parse_funded(
            &host,
            &bytes,
            &mut Limits::default(),
            &Layout::default(),
            &mut funding,
        ))
        .unwrap();
        assert!(host.faults().next.is_none(), "{source}");
        let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
        let instance = run(store.instantiate(&changed, |_, _, _| None)).unwrap();
        let f = store.entry(instance, "read").unwrap();
        assert_eq!(
            run(store.invoke(f, &[])).unwrap().raw(),
            [willclimb::Value::I32(expected)],
            "{source}"
        );
        assert_eq!(
            changed.metadata().unwrap().view(),
            clean.metadata().unwrap().view(),
            "{source}"
        );
    }
}

/// An append callback cannot permute definitions, signatures, fields, tags or
/// names, whether parsing from scratch or using exact cache reservations.
#[test]
fn exchanged_declarations() {
    let host = Local::default();
    for source in [
        include_str!("cases/exchanged_declarations.wat"),
        include_str!("cases/exchanged_declarations_2.wat"),
        include_str!("cases/exchanged_declarations_3.wat"),
        include_str!("cases/exchanged_declarations_4.wat"),
        include_str!("cases/exchanged_declarations_5.wat"),
        include_str!("cases/exchanged_declarations_6.wat"),
    ] {
        let bytes = wat(source);
        let clean = parse(&host, &bytes, Limits::default()).unwrap();
        for layout in [
            Layout::default(),
            Layout::from_view(clean.metadata().unwrap().view()),
        ] {
            for damage in [Damage::SwapPrefix, Damage::ReversePair] {
                let mut funding = AfterBytes {
                    host: &host,
                    remaining: bytes.len(),
                    damage,
                };
                let changed = run(parse_funded(
                    &host,
                    &bytes,
                    &mut Limits::default(),
                    &layout,
                    &mut funding,
                ))
                .unwrap();
                assert!(host.faults().next.is_none(), "{source}");
                assert_eq!(
                    changed.metadata().unwrap().view(),
                    clean.metadata().unwrap().view(),
                    "{source}"
                );
            }
        }
    }
}

/// Swapping two live validation operands used to admit a function whose
/// result types are reversed. Growth must never pass those values to the host.
#[test]
fn exchanged_operands() {
    let bytes = wat(include_str!("cases/exchanged_operands.wat"));
    let host = Local::default();
    assert_eq!(
        parse(&host, &bytes, Limits::default()).err(),
        Some(ParseError::Invalid)
    );
    for damage in [Damage::SwapPrefix, Damage::SwapPair] {
        let mut funding = AfterBytes {
            host: &host,
            remaining: bytes.len(),
            damage,
        };
        let parsed = run(parse_funded(
            &host,
            &bytes,
            &mut Limits::default(),
            &Layout::default(),
            &mut funding,
        ));
        assert_eq!(parsed.err(), Some(ParseError::Invalid), "{damage:?}");
        let fault = host.faults().next.take();
        if damage == Damage::SwapPair {
            assert_eq!(fault, Some(damage));
        } else {
            assert_eq!(fault, None);
        }
    }
}

/// Reusing reserved storage cannot redirect previously initialized rows.
#[test]
fn shuffled_writable_declarations() {
    for source in [
        // Ordinals alone cannot detect reordered parameter and result rows.
        include_str!("cases/shuffled_writable_declarations.wat"),
        include_str!("cases/shuffled_writable_declarations_2.wat"),
        // A struct's mutability and storage types belong to specific fields.
        include_str!("cases/shuffled_writable_declarations_3.wat"),
        // Distinct type groups cannot be exchanged by the host.
        include_str!("cases/shuffled_writable_declarations_4.wat"),
        // Members of one recursion group share a span but have distinct signatures.
        include_str!("cases/shuffled_writable_declarations_5.wat"),
        // A body and export must keep their original signature.
        include_str!("cases/shuffled_writable_declarations_6.wat"),
        include_str!("cases/shuffled_writable_declarations_7.wat"),
        // Import-only functions have no code section to reveal a swap.
        include_str!("cases/shuffled_writable_declarations_8.wat"),
        // Equal types must not allow reordered initializers.
        include_str!("cases/shuffled_writable_declarations_9.wat"),
        // Names determine observable import resolution order.
        include_str!("cases/shuffled_writable_declarations_10.wat"),
        // A reordered memory cannot acquire an earlier export or minimum.
        include_str!("cases/shuffled_writable_declarations_11.wat"),
        // Without exports, validation still checks bounded memory positions.
        include_str!("cases/shuffled_writable_declarations_12.wat"),
        // Implicit initializers preserve table.size at each ordinal.
        include_str!("cases/shuffled_writable_declarations_13.wat"),
        // Observable export order includes aliases and empty names.
        include_str!("cases/shuffled_writable_declarations_14.wat"),
        // Empty element vectors can have independent targets.
        include_str!("cases/shuffled_writable_declarations_15.wat"),
        // Overlapping writes must retain their order.
        include_str!("cases/shuffled_writable_declarations_16.wat"),
        // Both initializer encodings retain the order of their references.
        include_str!("cases/shuffled_writable_declarations_17.wat"),
        include_str!("cases/shuffled_writable_declarations_18.wat"),
        // Reversing these segments would publish a callable instead of null.
        include_str!("cases/shuffled_writable_declarations_19.wat"),
    ] {
        let host = Local::default();
        let bytes = wat(source);
        host.faults().next = Some(Damage::SwapOnReuse);
        let changed = parse(&host, &bytes, Limits::default());
        assert!(host.faults().next.is_none(), "{source}");
        assert_eq!(changed.err(), Some(ParseError::Capacity), "{source}");
        parse(&host, &bytes, Limits::default()).unwrap();
    }
}

/// Closing a block cannot invalidate the index used to find earlier branches.
#[test]
fn exchanged_closed_branches() {
    use willclimb::{Policy, Store, Value};

    let host = Local::default();
    let bytes = wat(include_str!("cases/exchanged_closed_branches.wat"));
    host.faults().next = Some(Damage::SwapOnReuse);
    let changed = parse(&host, &bytes, Limits::default());
    assert!(host.faults().next.is_none());
    assert_eq!(changed.err(), Some(ParseError::Capacity));
    let retry = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&retry, |_, _, _| None)).unwrap();
    let read = store.entry(instance, "read").unwrap();
    assert_eq!(run(store.invoke(read, &[])).unwrap().raw(), [Value::I32(7)]);
}

/// A caller checking validity must propagate host stops and recover before retrying.
#[test]
fn funded_validity() {
    let host = Local::default();
    let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let mut remaining = Limits::default();
    let mut valid =
        |input: &[u8]| run(store.parse(input, &mut remaining)).map(|module| module.is_ok());
    host.faults().next = Some(Damage::CancelLimits);
    assert_eq!(valid(&bytes), Err(willclimb::Error::Cancelled));
    host.cancelled.store(false, Ordering::SeqCst);
    host.faults().next = Some(Damage::RefuseReserve);
    assert_eq!(valid(&bytes), Err(willclimb::Error::Allocation));
    assert_eq!(valid(&[]), Ok(false));
    assert_eq!(valid(&bytes), Ok(true));
}

/// Lending a source or declaration slot can cancel before its writer receives data.
#[test]
fn parser_vacancy() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/parser_vacancy.wat"));
    for slot in [0, bytes.len()] {
        host.faults().cancel_append = Some((
            slot,
            jillclimb_wasm_host::AppendStop::Vacancy,
            std::sync::Arc::clone(&host.cancelled),
        ));
        assert_eq!(
            parse(&host, &bytes, Limits::default()).err(),
            Some(ParseError::Cancelled)
        );
        assert!(host.cancelled.swap(false, Ordering::SeqCst));
        parse(&host, &bytes, Limits::default()).unwrap();
    }
}

/// Cancellation at the final source byte takes precedence over a malformed section.
#[test]
fn cancelled_section() {
    let host = Local::default();
    let mut bytes = wat(include_str!("cases/empty_module.wat"));
    host.faults().cancel_append = Some((
        bytes.len(),
        jillclimb_wasm_host::AppendStop::Write,
        std::sync::Arc::clone(&host.cancelled),
    ));
    bytes.push(0xff);
    assert_eq!(
        parse(&host, &bytes, Limits::default()).err(),
        Some(ParseError::Cancelled)
    );
    assert!(host.cancelled.swap(false, Ordering::SeqCst));
    assert_eq!(
        parse(&host, &bytes, Limits::default()).err(),
        Some(ParseError::Malformed)
    );
}

/// Losing any source borrow through final admission is a host failure, not invalid input.
#[test]
fn funded_source_extent() {
    let host = Local::default();
    let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let mut remaining = Limits::default();
    let mut valid = || run(store.parse(&bytes, &mut remaining)).map(|module| module.is_ok());
    for skip in 0.. {
        host.faults().short_read = Some((bytes.len(), skip));
        let result = valid();
        if host.faults().short_read.take().is_some() {
            assert!(skip > 0);
            assert_eq!(result, Ok(true));
            break;
        }
        assert_eq!(result, Err(willclimb::Error::Overflow), "borrow {skip}");
        assert_eq!(valid(), Ok(true));
    }
}

/// A grant can revoke the executable binary. Never publish a module
/// admitted against a slice lent before the last funding callback.
#[test]
fn revoked_final_grant() {
    struct Revoke<'a>(&'a Local, usize);

    impl Funding for Revoke<'_> {
        async fn fund(&mut self, work: usize, peak: usize) -> Result<(), ParseError> {
            if work == 0 && peak == 0 {
                self.0.faults().short_once = Some(self.1);
            }
            Ok(())
        }
    }

    let host = Local::default();
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let layout = Layout::default();
    let mut revoked = Limits::default();
    let result = run(parse_funded(
        &host,
        &bytes,
        &mut revoked,
        &layout,
        &mut Revoke(&host, bytes.len()),
    ));
    assert_eq!(result.err(), Some(ParseError::Capacity));
    let mut clean = Limits::default();
    willclimb::module::parse_metered(&host, &bytes, &mut clean, &layout).unwrap();
    assert_eq!((clean.work, clean.bytes), (revoked.work, revoked.bytes));
}

/// A faulty writable loan cannot exchange live validation operands
/// even when growing the stack requires no new allocation.
#[test]
fn shuffled_writable_operands() {
    for source in [
        include_str!("cases/reused_operands_end.wat.in"),
        include_str!("cases/reused_operands_branch.wat.in"),
    ] {
        let host = Local::default();
        for (types, valid) in [("i64 i32", false), ("i32 i64", true)] {
            let bytes = wat(&source.replace("@types@", types));
            host.faults().next = Some(Damage::SwapOnReuse);
            let changed = parse(&host, &bytes, Limits::default());
            assert!(host.faults().next.is_none());
            assert_eq!(changed.err(), Some(ParseError::Capacity));
            let retry = parse(&host, &bytes, Limits::default());
            assert_eq!(retry.err(), (!valid).then_some(ParseError::Invalid));
        }
    }
}

/// A spare signature cannot erase an export before the matching body arrives.
#[test]
fn spare_function_cannot_erase_a_declaration() {
    // These grants precede the first body edit after declaring function 2.
    const WITHOUT_REF: usize = 47;
    const WITH_REF: usize = 50;
    let host = Local::default();
    for (source, remaining) in [
        (include_str!("cases/spare_export.wat"), WITHOUT_REF),
        (include_str!("cases/spare_export_ref.wat"), WITH_REF),
    ] {
        let bytes = wat(source);
        Validator::new().validate_all(&bytes).unwrap();
        let mut funding = AfterBytes {
            host: &host,
            remaining,
            damage: Damage::SwapLast,
        };
        let changed = run(parse_funded(
            &host,
            &bytes,
            &mut Limits::default(),
            &Layout::default(),
            &mut funding,
        ));
        assert_eq!(funding.remaining, 0);
        assert!(host.faults().next.is_none());
        assert_eq!(changed.err(), Some(ParseError::Capacity));
        let retry = parse(&host, &bytes, Limits::default()).unwrap();
        assert!(retry.metadata().unwrap().view().funcs[2].declared());
    }
}

/// Spare cells cannot replay a popped operand, a completed block result
/// or the assignment of a non-defaultable local in a skipped block.
#[test]
fn spare_rows_cannot_validate_a_bad_type() {
    // These single-unit admissions precede the push to the fourth cell.
    // The third was reused, leaving either padding or an expired local
    // beside it. Exchanging the pair used to admit all three bad modules.
    const PUSH_OPERAND: usize = 66;
    const PUSH_LABEL: usize = 80;
    const SET_LOCAL: usize = 129;
    let host = Local::default();
    for (source, remaining) in [
        (include_str!("cases/spare_operand.wat.in"), PUSH_OPERAND),
        (include_str!("cases/spare_label.wat.in"), PUSH_LABEL),
        (include_str!("cases/spare_assignment.wat.in"), SET_LOCAL),
    ] {
        for (ty, local, valid) in [("i64", "3", false), ("i32", "4", true)] {
            let bytes = wat(&source.replace("@ty@", ty).replace("@local@", local));
            assert_eq!(Validator::new().validate_all(&bytes).is_ok(), valid);
            let mut funding = AfterBytes {
                host: &host,
                remaining,
                damage: Damage::SwapLast,
            };
            let changed = run(parse_funded(
                &host,
                &bytes,
                &mut Limits::default(),
                &Layout::default(),
                &mut funding,
            ));
            assert_eq!(funding.remaining, 0);
            assert!(host.faults().next.is_none());
            assert_eq!(changed.err(), Some(ParseError::Capacity), "{remaining}");
            let retry = parse(&host, &bytes, Limits::default());
            assert_eq!(retry.err(), (!valid).then_some(ParseError::Invalid));
        }
    }
}

/// Reusing a label stack cannot exchange a block and its function signature.
#[test]
fn shuffled_writable_labels() {
    let host = Local::default();
    let layout = Layout {
        controls: 3,
        ..Layout::default()
    };
    for (inner, outer, valid) in [("i64", "i32", false), ("i32", "i64", true)] {
        let bytes = wat(&format!(
            include_str!("cases/reused_labels.wat.in"),
            inner = inner,
            outer = outer
        ));
        host.faults().next = Some(Damage::SwapOnReuse);
        let changed = parse_sized(&host, &bytes, Limits::default(), &layout);
        assert!(host.faults().next.is_none());
        assert_eq!(changed.err(), Some(ParseError::Capacity));
        let retry = parse_sized(&host, &bytes, Limits::default(), &layout);
        assert_eq!(retry.err(), (!valid).then_some(ParseError::Invalid));
    }
}

/// A skipped block cannot initialize its local by exchanging an assignment
/// with one established outside the block.
#[test]
fn shuffled_writable_assignments() {
    let host = Local::default();
    for (local, valid) in [(1, true), (2, false)] {
        let bytes = wat(&format!(
            include_str!("cases/reused_assignments.wat.in"),
            local = local
        ));
        host.faults().next = Some(Damage::SwapOnReuse);
        let changed = parse(&host, &bytes, Limits::default());
        assert!(host.faults().next.is_none());
        assert_eq!(changed.err(), Some(ParseError::Capacity));
        let retry = parse(&host, &bytes, Limits::default());
        assert_eq!(retry.err(), (!valid).then_some(ParseError::Invalid));
    }
}

/// An exchanged declaration cannot make an immutable import writable.
#[test]
fn imported_global_permissions() {
    let bytes = wat(include_str!("cases/imported_permissions.wat"));
    let host = Local::default();
    assert!(Validator::new().validate_all(&bytes).is_err());
    host.faults().next = Some(Damage::SwapOnReuse);
    let changed = parse(&host, &bytes, Limits::default());
    assert!(host.faults().next.is_none());
    assert_eq!(changed.err(), Some(ParseError::Capacity));
    assert_eq!(
        parse(&host, &bytes, Limits::default()).err(),
        Some(ParseError::Invalid)
    );
}

/// Imported and defined exception signatures cannot authorize an invalid throw.
#[test]
fn exchanged_tag_signatures() {
    for source in [
        include_str!("cases/tag_defined.wat"),
        include_str!("cases/tag_imported.wat"),
        include_str!("cases/tag_mixed.wat"),
    ] {
        let bytes = wat(source);
        let host = Local::default();
        assert!(Validator::new().validate_all(&bytes).is_err());
        host.faults().next = Some(Damage::SwapOnReuse);
        let changed = parse(&host, &bytes, Limits::default());
        assert!(host.faults().next.is_none());
        assert_eq!(changed.err(), Some(ParseError::Capacity));
        assert_eq!(
            parse(&host, &bytes, Limits::default()).err(),
            Some(ParseError::Invalid)
        );
    }
}

/// A reused writable loan cannot redefine local.get by exchanging two runs.
#[test]
fn exchanged_local_runs() {
    let host = Local::default();
    for (result, valid) in [("i32", false), ("i64", true)] {
        for source in [
            include_str!("cases/local_runs.wat.in"),
            include_str!("cases/local_runs_across_bodies.wat.in"),
        ] {
            let bytes = wat(&source.replace("@result@", result));
            host.faults().next = Some(Damage::SwapOnReuse);
            let changed = parse(&host, &bytes, Limits::default());
            assert!(host.faults().next.is_none());
            assert_eq!(changed.err(), Some(ParseError::Capacity));
            let retry = parse(&host, &bytes, Limits::default());
            assert_eq!(retry.err(), (!valid).then_some(ParseError::Invalid));
        }
    }
}

/// Empty segments have equal item spans but their reference types may differ.
#[test]
fn exchanged_empty_segments() {
    let host = Local::default();
    for (first, second, valid) in [
        ("externref", "funcref", false),
        ("funcref", "declare externref", true),
    ] {
        let bytes = wat(&format!(
            include_str!("cases/empty_element_types.wat.in"),
            first = first,
            second = second
        ));
        host.faults().next = Some(Damage::SwapOnReuse);
        let changed = parse(&host, &bytes, Limits::default());
        assert!(host.faults().next.is_none());
        assert_eq!(changed.err(), Some(ParseError::Capacity));
        let retry = parse(&host, &bytes, Limits::default());
        assert_eq!(retry.err(), (!valid).then_some(ParseError::Invalid));
    }
}

/// Re-exporting an immutable import must preserve its slot without
/// turning it into an initializer. Source positions never alias slots.
#[test]
fn global_origin_and_export() {
    use willclimb::module::Global;

    let mut imported = Global::imported(0, ValType::I32, false).unwrap();
    imported.expose(1).unwrap();
    assert_eq!(imported.export(), Some(1));
    assert!(imported.init().is_none());
    assert_eq!(imported.check_import(0), Ok(()));
    assert_eq!(imported.check_import(1), Err(ParseError::Capacity));

    let roots = Default::default();
    let pc = isize::MAX.unsigned_abs();
    let mut defined = Global::defined(ValType::I32, false, pc, &roots).unwrap();
    defined.expose(0).unwrap();
    assert_eq!(defined.export(), Some(0));
    assert_eq!(defined.init().unwrap().pc(), pc);
    assert_eq!(defined.check_import(0), Err(ParseError::Capacity));
    for invalid in [0, isize::MIN.unsigned_abs(), usize::MAX] {
        assert_eq!(
            Global::defined(ValType::I32, false, invalid, &roots),
            Err(ParseError::Capacity)
        );
    }
}

/// An exhausted scratch budget cannot refund its paid prefix to another
/// meter. Reuse under the original meter still needs no new capacity.
#[test]
fn scratch_growth_keeps_its_budget() {
    use willclimb_sections::{Meter, Rows};

    struct Grants(usize);
    impl Funding for Grants {
        async fn fund(&mut self, _: usize, _: usize) -> Result<(), ParseError> {
            self.0 += 1;
            Ok(())
        }
    }

    let host = Local::default();
    let peer = Local::default();
    for other in [&host, &peer] {
        let mut budget = Limits {
            work: 2,
            bytes: size_of::<u32>(),
        };
        let mut foreign = Limits::default();
        let (mut issued, mut unused) = (Grants(0), Grants(0));
        {
            let mut payer = Meter::new(&host, &mut budget, &mut issued);
            let mut second = Meter::new(other, &mut foreign, &mut unused);
            let mut rows = Rows::new(&payer).unwrap();
            run(rows.push(&mut payer, 17u32)).unwrap();
            assert_eq!(run(rows.push(&mut second, 23)), Err(ParseError::Capacity));
            assert_eq!(rows.pop(), Ok(17));
            assert_eq!(run(rows.push(&mut second, 23)), Err(ParseError::Capacity));
            run(rows.push(&mut payer, 42)).unwrap();
            assert_eq!(rows.pop(), Ok(42));
        }
        assert_eq!((budget.work, budget.bytes), (0, 0));
        assert_eq!(unused.0, 0);
        assert_eq!(
            (foreign.work, foreign.bytes),
            (Limits::default().work, Limits::default().bytes)
        );
    }
}

/// Rejected replacements keep the original scratch rows and byte allowance.
/// The retry pays for the work and the same two-buffer peak again.
#[test]
fn scratch_growth_retries_after_short_loan() {
    use willclimb_sections::{Meter, Rows};

    #[derive(Default)]
    struct Peaks(Vec<usize>);
    impl Funding for Peaks {
        async fn fund(&mut self, _: usize, peak: usize) -> Result<(), ParseError> {
            if peak != 0 {
                self.0.push(peak);
            }
            Ok(())
        }
    }

    let host = Local::default();
    let mut grants = Peaks::default();
    let cell = size_of::<u32>();
    let peak = 3 * cell;
    let mut limits = Limits {
        bytes: peak,
        work: 5,
    };
    {
        let mut meter = Meter::new(&host, &mut limits, &mut grants);
        let mut rows = Rows::new(&meter).unwrap();
        run(rows.push(&mut meter, 17u32)).unwrap();
        host.faults().next = Some(Damage::OmitFirst);
        assert_eq!(run(rows.push(&mut meter, 23)), Err(ParseError::Capacity));
        assert_eq!(rows.slice().unwrap(), [17]);
        run(rows.push(&mut meter, 42)).unwrap();
        assert_eq!(rows.slice().unwrap(), [17, 42]);
    }
    assert_eq!(grants.0, [cell, peak, peak]);
    assert_eq!((limits.work, limits.bytes), (0, cell));
}

/// Exchanging the third declaration with its spare copy while appending
/// the fourth cannot replay a provisional cost and skip comparison work.
#[test]
fn spare_type_preserves_comparison_cost() {
    const FOURTH_TYPE: usize = 136;
    let host = Local::default();
    let bytes = wat(EXAMPLE);
    let layout = Layout::default();
    let mut control = Limits::default();
    let original = willclimb::module::parse_metered(&host, &bytes, &mut control, &layout).unwrap();
    let mut grants = AfterBytes {
        host: &host,
        remaining: FOURTH_TYPE,
        damage: Damage::SwapLast,
    };
    let mut limits = Limits::default();
    let replay = run(parse_funded(
        &host,
        &bytes,
        &mut limits,
        &layout,
        &mut grants,
    ))
    .unwrap();
    assert_eq!(grants.remaining, 0);
    assert!(host.faults().next.is_none());
    assert_eq!((limits.work, limits.bytes), (control.work, control.bytes));
    assert_eq!(
        replay.metadata().unwrap().view(),
        original.metadata().unwrap().view()
    );
}

/// Replaying an unfinished catch must not turn a handled throw into an
/// uncaught exception. Retry must reach the second handler.
#[test]
fn spare_row_cannot_skip_a_handler() {
    const CATCH_ALL: usize = 99;
    let bytes = wat(include_str!("cases/spare_handler.raw.wat"));
    let host = Local::default();
    let mut grants = AfterBytes {
        host: &host,
        remaining: CATCH_ALL,
        damage: Damage::SwapLast,
    };
    let changed = run(parse_funded(
        &host,
        &bytes,
        &mut Limits::default(),
        &Layout::default(),
        &mut grants,
    ));
    assert_eq!(grants.remaining, 0);
    assert!(host.faults().next.is_none());
    assert_eq!(changed.err(), Some(ParseError::Capacity));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.entry(instance, "f").unwrap();
    assert_eq!(
        run(store.invoke(entry, &[])).unwrap().raw(),
        [willclimb::Value::I32(8)]
    );
}

/// Moving both openers back at END cannot hide an ELSE linked to the
/// wrong IF. The inner false branch must still return 8 on retry.
#[test]
fn restored_opener_order_cannot_redirect_an_alternative() {
    const BEFORE_ELSE: usize = 65;
    let bytes = wat(include_str!("cases/nested_alternative.wat"));
    let host = Local::default();
    let mut grants = AfterBytes {
        host: &host,
        remaining: BEFORE_ELSE,
        damage: Damage::SwapLastTwice,
    };
    let changed = run(parse_funded(
        &host,
        &bytes,
        &mut Limits::default(),
        &Layout::default(),
        &mut grants,
    ));
    assert_eq!(grants.remaining, 0);
    assert_eq!(changed.err(), Some(ParseError::Capacity));
    assert_eq!(host.faults().next.take(), Some(Damage::SwapLast));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.entry(instance, "f").unwrap();
    assert_eq!(
        run(store.invoke(entry, &[])).unwrap().raw(),
        [willclimb::Value::I32(8)]
    );
}

/// A misplaced global.get must fail the host storage loan without
/// issuing a guest module rejection. The same store can retry.
#[test]
fn misplaced_global_is_not_an_invalid_initializer() {
    let bytes = wat(include_str!("cases/dependent_globals.wat"));
    let host = Local::default();
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
    host.faults().next = Some(Damage::SwapOnReuse);
    let changed = run(store.parse(&bytes, &mut Limits::default()));
    assert!(host.faults().next.is_none());
    assert_eq!(
        changed.map(|result| result.map(|_| ())),
        Err(willclimb::Error::Overflow)
    );
    let retry = run(store.parse(&bytes, &mut Limits::default()))
        .unwrap()
        .unwrap();
    assert_eq!(
        retry.metadata().unwrap().view(),
        module.metadata().unwrap().view()
    );
}

/// The merged loan supplies the decoder's header and opcodes. Reordering
/// bytes there is a host fault even when the header looks malformed.
#[test]
fn exchanged_segmented_bytes() {
    let bytes = wat(include_str!("cases/nested_alternative.wat"));
    let host = Local::default();
    let mut store = willclimb::Store::new(&host, willclimb::Policy::default());
    let parts = [&bytes[..1], &[], &bytes[1..]];
    host.faults().next = Some(Damage::SwapPrefix);
    let changed = run(store.parse_parts(&parts, &mut Limits::default()));
    assert!(host.faults().next.is_none());
    assert_eq!(
        changed.map(|result| result.map(|_| ())),
        Err(willclimb::Error::Overflow)
    );
    let retry = run(store.parse_parts(&parts, &mut Limits::default()))
        .unwrap()
        .unwrap();
    assert_eq!(retry.metadata().unwrap().view().bytes, bytes);
}

/// An unknown target in a later declaration cannot hide a host exchange.
/// Once the host stops exchanging rows, validation reaches the guest error
/// with exactly the original work and byte allowance.
#[test]
fn host_order_before_guest_targets() {
    for source in [
        include_str!("cases/missing_export_target.wat"),
        include_str!("cases/missing_data_target.wat"),
        include_str!("cases/missing_element_target.wat"),
    ] {
        let bytes = wat(source);
        assert!(Validator::new().validate_all(&bytes).is_err());
        let host = Local::default();
        let mut original = Limits::default();
        let layout = Layout::default();
        let result = willclimb::module::parse_metered(&host, &bytes, &mut original, &layout);
        assert_eq!(result.err(), Some(ParseError::Invalid));
        host.faults().next = Some(Damage::SwapOnReuse);
        let changed = parse(&host, &bytes, Limits::default());
        assert!(host.faults().next.is_none());
        assert_eq!(changed.err(), Some(ParseError::Capacity));
        let short = Limits {
            work: usize::MAX - original.work - 1,
            ..Limits::default()
        };
        assert_eq!(parse(&host, &bytes, short).err(), Some(ParseError::Limit));
        let mut retry = Limits::default();
        let result = willclimb::module::parse_metered(&host, &bytes, &mut retry, &layout);
        assert_eq!(result.err(), Some(ParseError::Invalid));
        assert_eq!((retry.work, retry.bytes), (original.work, original.bytes));
    }
}

/// Restoring the order of the tables before the last export cannot
/// conceal an exchange while recording the second name for table 0.
#[test]
fn table_export_includes_its_last_alias() {
    struct Exchange<'a>(&'a Local, usize);

    impl Funding for Exchange<'_> {
        async fn fund(&mut self, work: usize, _: usize) -> Result<(), ParseError> {
            if work == 1 {
                self.1 += 1;
                match self.1 {
                    // Move the tables at the second name. Exchange two
                    // identical padding cells, then move the tables back.
                    38 => self.0.faults().next = Some(Damage::SwapLast),
                    39 => self.0.faults().next = Some(Damage::SwapLastTwice),
                    _ => {}
                }
            }
            Ok(())
        }
    }

    let bytes = wat(include_str!("cases/aliased_tables.wat"));
    let host = Local::default();
    let result = run(parse_funded(
        &host,
        &bytes,
        &mut Limits::default(),
        &Layout::default(),
        &mut Exchange(&host, 0),
    ));
    assert!(host.faults().next.is_none());
    assert_eq!(result.err(), Some(ParseError::Capacity));
    let retry = parse(&host, &bytes, Limits::default()).unwrap();
    let tables = retry.metadata().unwrap().view().tables;
    assert_eq!(tables[0].export(), Some(1));
    assert_eq!(tables[1].export(), Some(2));
}
