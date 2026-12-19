//! WebAssembly module cache and validation under caller-selected limits.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering;

use jillclimb_wasm_host::{Local, run, wat};
use willclimb::{
    CacheError, CacheImage, CacheLayout, Limits, MODULE_VERSION, ParseError, Policy, Store, Value,
    export_cache, import_cache, parse,
};

/// Resume on the next loan. This probes each matching read in allocation,
/// decoding, interning, validation, limit checks and cache verification.
fn check_interrupted_reads(source: &[u8], cached: &CacheImage<'_>) {
    for len in [0, 1, source.len()] {
        let host = Local::default();
        let stop = &host.cancelled;
        host.faults().resume_read = Some(std::sync::Arc::clone(stop));
        host.faults().cancel_read = Some((len, usize::MAX, std::sync::Arc::clone(stop)));
        import_cache(&host, source, cached, Limits::default()).unwrap();
        let (_, remaining, _) = host.faults().cancel_read.take().unwrap();
        assert!(remaining < usize::MAX);
        for skip in 0..usize::MAX - remaining {
            host.faults().cancel_read = Some((len, skip, std::sync::Arc::clone(stop)));
            assert_eq!(
                import_cache(&host, source, cached, Limits::default()).err(),
                Some(CacheError::Module(ParseError::Cancelled)),
                "read {skip} of length {len}"
            );
            assert!(host.faults().cancel_read.is_none());
            stop.store(false, Ordering::SeqCst);
            let retry = import_cache(&host, source, cached, Limits::default()).unwrap();
            assert_eq!(export_cache(&retry.metadata().unwrap()), *cached);
        }
    }
}

/// The host can encode a module independently of its storage. Loading
/// reconstructs every typed section and resolves imports for each new store.
#[test]
fn round_trip() {
    let source = wat(include_str!("cases/round_trip.wat"));
    let host = Local::default();
    let (version, bytes, layout) = {
        let module = parse(&host, &source, Limits::default()).unwrap();
        let image = export_cache(&module.metadata().unwrap());
        (image.version, image.bytes.to_vec(), image.layout)
    };
    let cached = CacheImage {
        version,
        bytes: &bytes,
        layout,
    };
    // Neither path may request policy while stopped. Leave the next
    // limit fault armed, then observe it on a fresh import before retry.
    let fault = jillclimb_wasm_host::Damage::CancelLimits;
    host.faults().next = Some(fault);
    host.cancelled.store(true, Ordering::SeqCst);
    assert_eq!(
        parse(&host, &source, Limits::default()).err(),
        Some(ParseError::Cancelled)
    );
    assert_eq!(
        import_cache(&host, &source, &cached, Limits::default()).err(),
        Some(CacheError::Module(ParseError::Cancelled))
    );
    assert_eq!(host.faults().next, Some(fault));
    host.cancelled.store(false, Ordering::SeqCst);
    assert_eq!(
        import_cache(&host, &source, &cached, Limits::default()).err(),
        Some(CacheError::Module(ParseError::Cancelled))
    );
    host.cancelled.store(false, Ordering::SeqCst);
    check_interrupted_reads(&source, &cached);
    let module = import_cache(&host, &source, &cached, Limits::default()).unwrap();
    assert_eq!(export_cache(&module.metadata().unwrap()), cached);
    drop(bytes);
    drop(source);
    for input in [0, 42] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |s, namespace, name| {
            assert_eq!((namespace, name), ("env", "echo"));
            s.grant_host(1)
        }))
        .unwrap();
        let function = store.entry(instance, "call").unwrap();
        let expected = if input == 0 { 120 } else { input };
        assert_eq!(
            run(store.invoke(function, &[Value::I32(input)]))
                .unwrap()
                .raw(),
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
    let cached = export_cache(&module.metadata().unwrap());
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
    let cached = export_cache(&module.metadata().unwrap());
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
    let cached = export_cache(&module.metadata().unwrap());
    let host = Local {
        capacity_bytes: size_of_val(module.metadata().unwrap().view().globals),
        ..Local::default()
    };
    assert_eq!(
        parse(&host, &source, Limits::default()).err(),
        Some(ParseError::Allocation)
    );
    let restored = import_cache(&host, &source, &cached, Limits::default()).unwrap();
    assert_eq!(
        restored.metadata().unwrap().view().globals,
        module.metadata().unwrap().view().globals
    );
}

/// A shorter read cannot change the metadata of an existing export or
/// produce a cache image that will fail to import on the next attempt.
#[test]
fn cache_keeps_one_checked_borrow() {
    let source = wat(include_str!("cases/cache_keeps_one_checked_borrow.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let metadata = module.metadata().unwrap();
    host.faults().short_once = Some(source.len());
    let image = export_cache(&metadata);
    assert_eq!(image.bytes, source);
    assert!(module.metadata().is_none());
    assert_eq!(export_cache(&module.metadata().unwrap()), image);
    // Locate the last source read, which verifies the reconstructed layout.
    // A later declaration can clear a stop from that read.
    let signal = &host.cancelled;
    host.faults().cancel_read = Some((source.len(), usize::MAX, std::sync::Arc::clone(signal)));
    import_cache(&host, &source, &image, Limits::default()).unwrap();
    let (_, remaining, stop) = host.faults().cancel_read.take().unwrap();
    host.faults().resume_read = Some(std::sync::Arc::clone(signal));
    host.faults().cancel_read = Some((source.len(), usize::MAX - remaining - 1, stop));
    assert_eq!(
        import_cache(&host, &source, &image, Limits::default()).err(),
        Some(CacheError::Module(ParseError::Cancelled))
    );
    assert!(signal.swap(false, Ordering::SeqCst));
    import_cache(&host, &source, &image, Limits::default()).unwrap();
}
