//! Type, address and growth conversions at the WebAssembly boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::Value::Number;
use jillclimb_extension_operands::{
    Decoded, Field, OPERAND_WORDS, Signature, SignatureSlot, address, bind, global_type, grown,
    import_type, integer, native_global, native_table, number, pack, table_type, unpack,
};
use jillclimb_extension_snapshot::{Catalog, ParseMode, Parsed};
use jillclimb_wasm_host::{Local, run, wat};
use jillclimb_wasm_js_host::Wasm;
use willclimb::module::Item;
use willclimb::{
    Binding, EqRef, Error, Extern, FuncAddr, GlobalAddr, Growth, I31, Limits, MemoryAddr, Policy,
    Reference, SignatureAddr, Step, Store, TableAddr, TagId, Value, parse,
};

const PARAMETERS: &str = include_str!("cases/parameters.wat");
const PAIR: FuncAddr = FuncAddr(0);
const SINGLE: FuncAddr = FuncAddr(1);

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
    let host = Local::default();
    let store = Store::new(&host, Policy::default());
    for value in [
        Value::I32(i32::MIN),
        Value::I64(i64::MIN),
        Value::I64(-1),
        Value::I64(1 << u32::BITS),
        Value::F32((-0.0_f32).to_bits()),
        Value::F64(f64::INFINITY.to_bits()),
        Value::Ref(Reference::Null),
        Value::Ref(Reference::Func(willclimb::FuncAddr(7))),
        Value::Ref(Reference::Extern(u32::MAX)),
        Value::Ref(Reference::Host(0)),
        Value::Ref(Reference::Eq(EqRef::I31(I31::from_i32(-1)))),
        Value::Ref(Reference::Eq(EqRef::Struct(8))),
        Value::Ref(Reference::Eq(EqRef::Array(9))),
        Value::Ref(Reference::Exn(willclimb::ExceptionId(5))),
    ] {
        let [tag, low, high] = [Field::Tag, Field::Low, Field::High]
            .map(|field| Number(pack(&store, value, field).unwrap()));
        assert_eq!(unpack(&[tag, low, high]), Ok(Decoded::Value(value)));
        if let Value::Ref(r) = value {
            assert_eq!(
                unpack(&[tag, low, Number(1.0)]),
                Ok(if let Reference::Eq(r) = r {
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

/// Re-exports use the defining type space even when index zero changes kind.
/// The global mutability bit doubles as the table width bit, not a signature flag.
#[test]
fn type_flags() {
    const FUNC: u16 = 0x70;
    const NON_NULL: u16 = 0x80;
    const CONTEXT: u16 = 0x100;
    const CONCRETE: u16 = 0x200;
    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/concrete.wat")),
        Limits::default(),
    )
    .unwrap();
    let forward = parse(
        &host,
        &wat(include_str!("cases/type_flags.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let defining = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let exporting =
        run(store.instantiate(&forward, |s, _, name| s.grant_export(defining, name))).unwrap();
    let f = store.export(exporting, "f").unwrap().func().unwrap();
    let g = store.global_entry(exporting, "g").unwrap();
    let t = store.table_entry(defining, "t").unwrap();
    let code = FUNC | NON_NULL | CONCRETE;
    let (global, required) = native_global(&store, g).unwrap();
    let (bounds, nullable) = native_table(&store, t).unwrap();
    assert!(global.mutable() && required.non_null() && required.concrete());
    assert_eq!(required.exposed().unwrap().0, FUNC);
    assert!(bounds.wide() && !nullable.non_null() && !nullable.concrete());
    assert_eq!(nullable.exposed().unwrap().0, FUNC);
    for signature in [
        Signature::imported(&forward.metadata().unwrap(), 0).unwrap(),
        Signature::exported(&store, SignatureAddr::Func(f)).unwrap(),
    ] {
        assert_eq!(
            signature.encode(SignatureSlot::Parameter(0)),
            Ok(f64::from(code))
        );
        assert_eq!(signature.encode(SignatureSlot::Result(0)), Ok(-1.0));
        let native = signature.parameters().at(0).unwrap();
        assert_eq!(native.exposed().unwrap().0, FUNC);
        assert!(native.non_null() && native.concrete());
        assert_eq!(signature.results().at(0), Err(Error::Argument));
    }
    assert_eq!(
        import_type(&forward.metadata().unwrap(), 1),
        Ok(f64::from(code | CONTEXT))
    );
    assert_eq!(global_type(&store, g), Ok(f64::from(code | CONTEXT)));
    assert_eq!(table_type(&store, t), Ok(f64::from(FUNC | CONTEXT)));
}

/// The bridge distinguishes a successful maximum table32 size from refused growth.
#[test]
fn growth() {
    assert_eq!(grown(Growth::Refused), Ok(None));
    assert_eq!(
        grown(Growth::Previous(usize::try_from(u32::MAX).unwrap())),
        Ok(Some(f64::from(u32::MAX)))
    );
    assert_eq!(grown(Growth::Previous(0)), Ok(Some(0.0)));
}

/// Unknown signature selectors cannot silently switch to the result vector.
#[test]
fn signature_selectors() {
    let read = |side| {
        SignatureSlot::read(&[
            Number(0.0),
            Number(0.0),
            Number(0.0),
            Number(side),
            Number(2.0),
        ])
    };
    assert_eq!(read(0.0), Ok(SignatureSlot::Parameter(2)));
    assert_eq!(read(1.0), Ok(SignatureSlot::Result(2)));
    assert_eq!(read(2.0), Err(Error::Argument));
    assert_eq!(read(1.5), Err(Error::Argument));
    assert_eq!(SignatureSlot::read(&[Number(0.0); 4]), Err(Error::Argument));
}

/// Codecs require a canonical payload, while ref.i31 and the JS bridge truncate.
#[test]
fn i31_payload() {
    let host = Local::default();
    let store = Store::new(&host, Policy::default());
    assert_eq!(I31::new(0x8000_0000), None);
    assert_eq!(I31::new(u32::MAX), None);
    for (bits, signed) in [
        (0_u32, 0),
        (0x3fff_ffff, 0x3fff_ffff),
        (0x4000_0000, -0x4000_0000),
        (0x7fff_ffff, -1),
    ] {
        let payload = I31::new(bits).unwrap();
        assert_eq!(payload.unsigned(), bits);
        assert_eq!(payload.signed(), signed);
        let value = Value::Ref(Reference::Eq(EqRef::I31(payload)));
        let tag = Number(pack(&store, value, Field::Tag).unwrap());
        for word in [bits, bits | 0x8000_0000] {
            assert_eq!(I31::from_i32(word.cast_signed()), payload);
            assert_eq!(
                unpack(&[tag, Number(f64::from(word)), Number(0.0)]),
                Ok(Decoded::Value(value))
            );
        }
    }
}

/// Packing an external wrapper uses its payload, never its store index.
#[test]
fn wrapped_operand() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty_module.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    jillclimb_wasm_host::run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let payload = willclimb::HostRef::i31(I31::from_i32(-1));
    let id = jillclimb_wasm_host::run(store.wrap_extern(payload)).unwrap();
    let value = Value::Ref(Reference::InternalExtern(id.raw()));
    for field in [Field::Tag, Field::Low, Field::High] {
        let unwrapped = pack(&store, Value::Ref(Reference::Eq(payload.raw())), field).unwrap();
        assert_eq!(pack(&store, value, field), Ok(unwrapped));
    }
}

/// Two instances share module index zero, but initializer and instruction
/// references must identify their respective store functions.
#[test]
fn function_addresses() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/function_addresses.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let second = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let address = |instance| store.export(instance, "f").unwrap().func().unwrap();
    assert_ne!(address(first), address(second));
    let expected = store.entry(second, "f").unwrap().value();
    assert_eq!(
        expected.reference().unwrap().raw(),
        Reference::Func(address(second))
    );
    let global = store.global_entry(second, "g").unwrap();
    assert_eq!(store.global(global), Ok(expected));
    let get = store.entry(second, "get").unwrap();
    assert!(run(store.invoke(get, &[])).unwrap().iter().eq([expected]));
}

/// Nonnegative operands select store addresses. Only a function import
/// may instead request a host callback with a negative operand.
#[test]
fn import_bindings() {
    for (item, value) in [
        (Item::Func(0), Extern::Func(FuncAddr(2))),
        (Item::Global(0), Extern::Global(GlobalAddr(2))),
        (Item::Memory(0), Extern::Memory(MemoryAddr(2))),
        (Item::Table(0), Extern::Table(TableAddr(2))),
        (Item::Tag(0), Extern::Tag(TagId(2))),
    ] {
        assert_eq!(bind(item, &Number(2.0)), Some(Binding::Store(value)));
        assert_eq!(address(value), Ok(2.0));
        let host = matches!(item, Item::Func(_)).then_some(Binding::Host(2));
        assert_eq!(bind(item, &Number(-2.0)), host);
    }
}

/// Even a shorter invocation must observe the same funded scratch extent.
#[test]
fn shrinking_inputs() {
    let host = Wasm::default();
    let types = parse(&host, &wat(PARAMETERS), Limits::default()).unwrap();
    let (mut inputs, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    run(store.instantiate(&types, |_, _, _| None)).unwrap();
    let tag = Number(pack(&store, Value::I32(0), Field::Tag).unwrap());
    let args = [tag, Number(3.0), Number(0.0), tag, Number(4.0), Number(0.0)];
    let arguments = run(inputs.arguments(&mut store, &args, PAIR)).unwrap();
    assert!(matches!(run(arguments.call()), Ok(Step::Return)));
    assert!(matches!(store.value(0), Ok(Value::I32(3))));
    assert!(matches!(store.value(1), Ok(Value::I32(4))));
    let live = store.live();
    host.local.faults().hide_last = Some(2);
    assert_eq!(
        run(inputs.arguments(&mut store, &args[OPERAND_WORDS..], SINGLE)).err(),
        Some(Error::InvalidState)
    );
    let arguments = run(inputs.arguments(&mut store, &args[OPERAND_WORDS..], SINGLE)).unwrap();
    assert!(matches!(run(arguments.call()), Ok(Step::Return)));
    assert!(matches!(store.value(0), Ok(Value::I32(4))));
    assert_eq!(store.live(), live);
    assert_eq!(inputs.capacity(), 2);
}

/// A stop during operand allocation or writing must reject the call. Capacity
/// remains charged once and can be completed by a retry.
#[test]
fn stop_operand_initialization() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::{Arc, atomic::Ordering::SeqCst};

    for event in [None, Some(AppendStop::Vacancy), Some(AppendStop::Write)] {
        let host = Wasm::default();
        let types = parse(&host, &wat(PARAMETERS), Limits::default()).unwrap();
        let (mut inputs, mut store) =
            Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
        run(store.instantiate(&types, |_, _, _| None)).unwrap();
        let tag = Number(pack(&store, Value::I32(0), Field::Tag).unwrap());
        let args = [tag, Number(3.0), Number(0.0), tag, Number(4.0), Number(0.0)];
        let live = store.live() + 2 * size_of::<Value>();
        let signal = &host.local.cancelled;
        host.local.faults().resume_read = Some(Arc::clone(signal));
        if let Some(event) = event {
            host.local.faults().cancel_append = Some((0, event, Arc::clone(signal)));
        } else {
            host.local.faults().cancel_reserve = Some(Arc::clone(signal));
        }
        assert_eq!(
            run(inputs.arguments(&mut store, &args, PAIR)).err(),
            Some(Error::Cancelled)
        );
        assert!(host.local.faults().cancel_reserve.is_none());
        assert!(host.local.faults().cancel_append.is_none());
        signal.store(false, SeqCst);
        assert_eq!((inputs.capacity(), store.live()), (2, live));
        let arguments = run(inputs.arguments(&mut store, &args, PAIR)).unwrap();
        assert!(matches!(run(arguments.call()), Ok(Step::Return)));
        assert!(matches!(store.value(0), Ok(Value::I32(3))));
        assert!(matches!(store.value(1), Ok(Value::I32(4))));
        assert_eq!(store.retained(), 2 * size_of::<Value>());
    }
}

/// Two stores sharing a host cannot split one catalog's retained charges.
#[test]
fn foreign_payer() {
    let host = Wasm::default();
    let types = parse(&host, &wat(PARAMETERS), Limits::default()).unwrap();
    let (mut catalog, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    run(store.instantiate(&types, |_, _, _| None)).unwrap();
    let (spent, live) = (store.spent(), store.live());
    let mut peer = Store::new(&host, Policy::default());
    // Even matching signatures do not authorize another store's scratch.
    run(peer.instantiate(&types, |_, _, _| None)).unwrap();
    let peer_usage = (peer.spent(), peer.live(), peer.retained());
    let tag = Number(pack(&store, Value::I32(0), Field::Tag).unwrap());
    let args = [tag, Number(3.0), Number(0.0), tag, Number(4.0), Number(0.0)];
    let _admitted = run(catalog.arguments(&mut store, &args[OPERAND_WORDS..], SINGLE)).unwrap();
    // Refuse reuse, growth and constructor charges before touching either store.
    for (start, target) in [(OPERAND_WORDS, SINGLE), (0, PAIR)] {
        assert_eq!(
            run(catalog.arguments(&mut peer, &args[start..], target)).err(),
            Some(Error::InvalidState)
        );
    }
    let module = wat(include_str!("cases/empty_module.wat"));
    assert!(matches!(
        run(catalog.parse(&mut peer, &module, ParseMode::Retain, false, None)),
        Err(Error::InvalidState)
    ));
    assert_eq!((peer.spent(), peer.live(), peer.retained()), peer_usage);
    assert_eq!(
        (store.spent(), store.live(), store.retained()),
        (spent + 1, live + size_of::<Value>(), size_of::<Value>())
    );
    assert_eq!(catalog.capacity(), 1);
    // The original payer can still grow by exactly one slot and publish module zero.
    let _admitted = run(catalog.arguments(&mut store, &args, PAIR)).unwrap();
    assert_eq!(
        (store.spent(), store.retained()),
        (spent + 3, 2 * size_of::<Value>())
    );
    assert!(matches!(
        run(catalog.parse(&mut store, &module, ParseMode::Retain, false, None)),
        Ok(Parsed::Retained(0))
    ));
}

/// Cancellation while lending the slot must precede permanent arena ownership.
#[test]
fn cancel_catalog_slot() {
    use std::sync::atomic::Ordering::SeqCst;

    let host = Wasm::default();
    let (mut catalog, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    let bytes = wat(include_str!("cases/empty_module.wat"));
    assert!(matches!(
        run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None)),
        Ok(Parsed::Retained(0))
    ));
    let previous = catalog.module(0).unwrap();
    let live = store.live();
    let retained = store.retained();
    let spent = store.spent();
    host.local.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.local.cancelled)));
    let cancelled = run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None));
    assert!(host.local.cancelled.swap(false, SeqCst));
    assert_eq!(host.retained_modules(), 1);
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    assert_eq!((store.live(), store.retained()), (live, retained));
    assert!(store.spent() > spent);
    assert!(catalog.module(1).is_err());
    assert!(core::ptr::eq(previous, catalog.module(0).unwrap()));
    assert!(matches!(
        run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None)),
        Ok(Parsed::Retained(1))
    ));
    assert_eq!(host.retained_modules(), 2);
    assert_eq!(store.retained(), 2 * retained);
}

/// A writer may clear a vacancy stop. The following read may clear a
/// writer stop. Neither may let a refused module into the stable arena.
#[test]
fn stop_catalog_append() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::{Arc, atomic::Ordering::SeqCst};

    let bytes = wat(include_str!("cases/empty_module.wat"));
    for event in [AppendStop::Vacancy, AppendStop::Write] {
        let host = Wasm::default();
        let (mut catalog, mut store) =
            Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
        assert!(matches!(
            run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None)),
            Ok(Parsed::Retained(0))
        ));
        let previous = catalog.module(0).unwrap();
        let paid = (store.live(), store.retained());
        let signal = &host.local.cancelled;
        // An empty module appends just its binary before the catalog slot.
        host.local.faults().resume_read = Some(Arc::clone(signal));
        host.local.faults().cancel_append = Some((bytes.len(), event, Arc::clone(signal)));
        let result = run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None));
        assert!(host.local.faults().cancel_append.is_none());
        signal.store(false, SeqCst);
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(host.retained_modules(), 1);
        assert_eq!((store.live(), store.retained()), paid);
        assert!(core::ptr::eq(previous, catalog.module(0).unwrap()));
        assert!(matches!(
            run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None)),
            Ok(Parsed::Retained(1))
        ));
    }
}

/// Appending another image cannot invalidate already issued module handles.
#[test]
fn permuted_catalog_prefix() {
    let host = Wasm::default();
    let (mut catalog, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let mut originals = Vec::new();
    for id in 0..4 {
        if id == 3 {
            host.local.faults().next = Some(jillclimb_wasm_host::Damage::SwapMiddle);
        }
        assert!(matches!(
            run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None)),
            Ok(Parsed::Retained(actual)) if actual == id
        ));
        originals.push(catalog.module(id).unwrap());
    }
    assert!(host.local.faults().next.is_none());
    for (id, module) in originals.into_iter().enumerate() {
        assert!(core::ptr::eq(module, catalog.module(id).unwrap()));
    }
}

/// A decoded funcref must resolve on the issuer even when a peer declares
/// a different function at that address with the same signature.
#[test]
fn local_function_argument() {
    const SOURCE: &str = include_str!("cases/source.wat");
    let host = Wasm::default();
    let original = parse(&host, &wat(SOURCE), Limits::default()).unwrap();
    let other = wat(include_str!("cases/peer_function.wat"));
    let other = parse(&host, &other, Limits::default()).unwrap();
    let (mut catalog, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    let mut peer = Store::new(&host, Policy::default());
    run(store.instantiate(&original, |_, _, _| None)).unwrap();
    run(peer.instantiate(&other, |_, _, _| None)).unwrap();
    let reference = Value::Ref(Reference::Func(FuncAddr(0)));
    let words = [Field::Tag, Field::Low, Field::High]
        .map(|field| Number(pack(&store, reference, field).unwrap()));
    let target = FuncAddr(1);
    assert!(matches!(
        run(catalog.arguments(&mut peer, &words, target)),
        Err(Error::InvalidState)
    ));
    let arguments = run(catalog.arguments(&mut store, &words, target)).unwrap();
    assert!(matches!(run(arguments.call()), Ok(Step::Return)));
    assert!(matches!(store.value(0), Ok(Value::I32(42))));
}

/// Releasing a temporary validated binary can stop its payer.
#[test]
fn cancel_validation_release() {
    use std::sync::atomic::Ordering::SeqCst;
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let host = Wasm::default();
    let (mut catalog, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    let paid = (store.live(), store.retained());
    let signal = &host.local.cancelled;
    host.local
        .tracking
        .cancel_drop
        .set(std::sync::Arc::clone(signal))
        .unwrap();
    let result = run(catalog.parse(&mut store, &bytes, ParseMode::Validate, false, None));
    assert!(signal.swap(false, SeqCst));
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!((store.live(), store.retained()), paid);
    assert_eq!(host.retained_modules(), 0);
    assert!(matches!(
        run(catalog.parse(&mut store, &bytes, ParseMode::Retain, false, None)),
        Ok(Parsed::Retained(0))
    ));
}

/// Neither a rejected tail nor an unused set of arguments issues a wrapper.
#[test]
fn unused_operands_preserve_wrapper_indices() {
    let host = Wasm::default();
    let types = parse(
        &host,
        &wat(include_str!("cases/wrapped_pair.wat")),
        Limits::default(),
    )
    .unwrap();
    let (mut inputs, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    run(store.instantiate(&types, |_, _, _| None)).unwrap();
    let payload = Value::Ref(Reference::Eq(EqRef::I31(I31::from_i32(5))));
    let tag = Number(pack(&store, payload, Field::Tag).unwrap());
    let mut words = [
        tag,
        Number(5.0),
        Number(1.0),
        Number(-1.0),
        Number(0.0),
        Number(0.0),
    ];
    assert_eq!(
        run(inputs.arguments(&mut store, &words, PAIR)).err(),
        Some(Error::Argument)
    );
    // Even a valid triple must match the parameter before any wrapper is issued.
    words[OPERAND_WORDS] = Number(pack(&store, Value::I64(0), Field::Tag).unwrap());
    assert_eq!(
        run(inputs.arguments(&mut store, &words, PAIR)).err(),
        Some(Error::Argument)
    );
    words[OPERAND_WORDS] = tag;
    words[OPERAND_WORDS + 2] = Number(1.0);
    assert_eq!(
        run(inputs.arguments(&mut store, &words, PAIR)).err(),
        Some(Error::Argument)
    );
    words[OPERAND_WORDS + 2] = Number(0.0);
    let retained = store.retained();
    let first = run(store.wrap_extern(willclimb::HostRef::i31(I31::from_i32(7)))).unwrap();
    assert_eq!(first.raw().0, 0);

    words[OPERAND_WORDS] = Number(pack(&store, Value::I32(0), Field::Tag).unwrap());
    let before = store.spent();
    let live = store.live();
    let _unused = run(inputs.arguments(&mut store, &words, PAIR)).unwrap();
    assert_eq!(store.spent() - before, 2);
    assert_eq!(store.live(), live);
    let second = run(store.wrap_extern(willclimb::HostRef::i31(I31::from_i32(9)))).unwrap();
    assert_eq!(second.raw().0, 1);

    let arguments = run(inputs.arguments(&mut store, &words, PAIR)).unwrap();
    assert!(matches!(run(arguments.call()), Ok(Step::Return)));
    let result = Value::Ref(store.value(0).unwrap().reference().unwrap().raw());
    assert!(matches!(result, Value::Ref(Reference::InternalExtern(id)) if id.0 == 2));
    assert_eq!(pack(&store, result, Field::Low), Ok(5.0));
    assert_eq!(store.retained(), retained);
}

/// Neither a previous conversion nor an incomplete retry supplies a tail.
#[test]
fn native_inputs_overwrite_every_slot() {
    let host = Wasm::default();
    let (mut catalog, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    let mut batch = run(catalog.inputs(&mut store, 2)).unwrap();
    batch.push(Value::I32(1)).unwrap();
    batch.push(Value::I32(2)).unwrap();
    assert_eq!(batch.finish().unwrap(), &[Value::I32(1), Value::I32(2)]);
    let retained = store.retained();
    let mut retry = run(catalog.inputs(&mut store, 2)).unwrap();
    retry.push(Value::I32(3)).unwrap();
    assert_eq!(retry.finish(), Err(Error::InvalidState));
    let mut shorter = run(catalog.inputs(&mut store, 1)).unwrap();
    shorter.push(Value::I32(4)).unwrap();
    assert_eq!(shorter.push(Value::I32(5)), Err(Error::InvalidState));
    assert_eq!(shorter.finish().unwrap(), &[Value::I32(4)]);
    assert_eq!(store.retained(), retained);
}

/// Unknown, unexposable and qualified descriptor bytes cannot select a native coercion.
#[test]
fn constructor_codes() {
    use jillclimb_extension_operands::{NativeType, TagParameter};
    for byte in u8::MIN..=u8::MAX {
        let expected = match byte {
            0x6f | 0x70 | 0x7b..=0x7f => Ok(byte),
            _ => Err(Error::Argument),
        };
        assert_eq!(TagParameter::parse(byte).map(TagParameter::code), expected);
        let ty = NativeType::constructor(byte);
        if matches!(byte, 0x6f | 0x70 | 0x7c..=0x7f) {
            let ty = ty.unwrap();
            assert_eq!(ty.exposed().unwrap().0, u16::from(byte));
            assert!(!ty.non_null());
        } else {
            assert_eq!(ty, Err(Error::Argument));
        }
    }
}

/// Some other bytes are valid Wasm references, but not JS table descriptors.
#[test]
fn standalone_table_element() {
    use jillclimb_extension_definitions::{EXTERNREF, Element, FUNCREF};

    for code in u8::MIN..=u8::MAX {
        let expected = match code {
            FUNCREF | EXTERNREF => Ok(code),
            _ => Err(Error::Argument),
        };
        assert_eq!(Element::parse(code).map(Element::code), expected);
    }
}

/// An incompatible reference cannot consume an earlier external wrapper.
#[test]
fn external_parameters_precede_wrapper_publication() {
    const ARRAY_PAIR: FuncAddr = FuncAddr(1);
    let host = Wasm::default();
    let types = parse(
        &host,
        &wat(include_str!("cases/external_parameters.wat")),
        Limits::default(),
    )
    .unwrap();
    let (mut inputs, mut store) =
        Catalog::new(&host, Policy::default(), Limits::default()).unwrap();
    run(store.instantiate(&types, |_, _, _| None)).unwrap();
    let payload = Value::Ref(Reference::Eq(EqRef::I31(I31::from_i32(5))));
    let tag = Number(pack(&store, payload, Field::Tag).unwrap());
    let null = Number(pack(&store, Value::Ref(Reference::Null), Field::Tag).unwrap());
    let func = Number(pack(&store, Value::Ref(Reference::Func(PAIR)), Field::Tag).unwrap());
    for (target, rejected) in [(PAIR, tag), (PAIR, null), (ARRAY_PAIR, func)] {
        let words = [
            tag,
            Number(5.0),
            Number(1.0),
            rejected,
            Number(0.0),
            Number(0.0),
        ];
        let result = match run(inputs.arguments(&mut store, &words, target)) {
            Ok(args) => run(args.call()),
            Err(error) => Err(error),
        };
        assert!(matches!(result, Err(Error::Argument)));
    }
    let first = run(store.wrap_extern(willclimb::HostRef::i31(I31::from_i32(7)))).unwrap();
    assert_eq!(first.raw().0, 0);

    // Both operands are legal after supplying null only for the nullable
    // parameter and requesting the external form of the internal reference.
    let words = [
        null,
        Number(0.0),
        Number(0.0),
        tag,
        Number(5.0),
        Number(1.0),
    ];
    let args = run(inputs.arguments(&mut store, &words, PAIR)).unwrap();
    assert!(matches!(run(args.call()), Ok(Step::Return)));
}
