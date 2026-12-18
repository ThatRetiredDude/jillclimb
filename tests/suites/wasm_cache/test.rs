//! WebAssembly module cache and validation under caller-selected limits.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering;

use jillclimb_wasm_host::{Local, run, wat};
use willclimb::{
    CacheError, CacheImage, CacheLayout, Extern, Limits, MODULE_VERSION, ParseError, Policy, Store,
    Value, export_cache, import_cache, parse,
};

/// The host can encode a module independently of its storage. Loading
/// reconstructs every typed section and resolves imports for each new store.
#[test]
fn round_trip() {
    let source = wat(include_str!("cases/round_trip.wat"));
    let host = Local::default();
    let (version, bytes, layout) = {
        let module = parse(&host, &source, Limits::default()).unwrap();
        let image = export_cache(&module);
        (image.version, image.bytes.to_vec(), image.layout)
    };
    let cached = CacheImage {
        version,
        bytes: &bytes,
        layout,
    };
    let module = import_cache(&host, &source, &cached, Limits::default()).unwrap();
    assert_eq!(export_cache(&module), cached);
    drop(bytes);
    drop(source);
    for input in [0, 42] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, namespace, name| {
            assert_eq!((namespace, name), ("env", "echo"));
            Some(Extern::Host(1))
        }))
        .unwrap();
        let function = store.export(instance, "call").unwrap();
        let expected = if input == 0 { 120 } else { input };
        assert_eq!(
            run(store.invoke(function, &[Value::I32(input)])).unwrap(),
            [Value::I32(expected)]
        );
    }
    assert_eq!(host.calls.load(Ordering::SeqCst), 1);
}

/// Import rejects other versions, changed bytes and forged index counts,
/// including oversized declarations before allocation.
#[test]
fn cache_identity() {
    let host = Local::default();
    let source = wat(include_str!("cases/cache_identity.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let cached = export_cache(&module);
    let check = |image: CacheImage<'_>, expected| {
        let result = import_cache(&host, &source, &image, Limits::default());
        assert_eq!(result.err(), Some(expected));
        assert!(!expected.to_string().is_empty());
    };
    for version in [MODULE_VERSION - 1, MODULE_VERSION + 1] {
        check(CacheImage { version, ..cached }, CacheError::Version);
    }
    check(
        CacheImage {
            bytes: &[],
            ..cached
        },
        CacheError::Source,
    );
    let mut other = source.clone();
    other[0] ^= 1;
    check(
        CacheImage {
            bytes: &other,
            ..cached
        },
        CacheError::Source,
    );
    for controls in [0, cached.layout.controls + 1, usize::MAX] {
        let layout = CacheLayout {
            controls,
            ..cached.layout
        };
        check(CacheImage { layout, ..cached }, CacheError::Layout);
    }
    host.cancelled.store(true, Ordering::SeqCst);
    check(cached, CacheError::Module(ParseError::Cancelled));
}

/// Matching bytes and metadata grant no validation authority or resources.
#[test]
fn cache_admission() {
    let host = Local::default();
    for (source, expected) in [
        (b"not wasm".to_vec(), ParseError::Malformed),
        (
            wat(include_str!("cases/missing_result.wat")),
            ParseError::Invalid,
        ),
    ] {
        let cached = CacheImage {
            version: MODULE_VERSION,
            bytes: &source,
            layout: CacheLayout::default(),
        };
        assert_eq!(
            import_cache(&host, &source, &cached, Limits::default()).err(),
            Some(CacheError::Module(expected))
        );
    }
    let source = wat(include_str!("cases/cache_admission.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let cached = export_cache(&module);
    for (bytes, work) in [
        (0, usize::MAX),
        (source.len(), usize::MAX),
        (usize::MAX, 0),
        (usize::MAX, source.len()),
    ] {
        assert_eq!(
            import_cache(&host, &source, &cached, Limits { bytes, work }).err(),
            Some(CacheError::Module(ParseError::Limit))
        );
    }
}

/// Exact derived capacities avoid doubling the retained sections. A
/// size-constrained host can load an index it could not grow from scratch.
#[test]
fn exact_reservation() {
    let source = wat(&format!(
        include_str!("cases/exact_reservation.wat.in"),
        include_str!("cases/global.wat").repeat(33)
    ));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let cached = export_cache(&module);
    let host = Local {
        capacity_bytes: size_of_val(module.view().globals),
        ..Local::default()
    };
    assert_eq!(
        parse(&host, &source, Limits::default()).err(),
        Some(ParseError::Allocation)
    );
    let restored = import_cache(&host, &source, &cached, Limits::default()).unwrap();
    assert_eq!(restored.view().globals, module.view().globals);
}
