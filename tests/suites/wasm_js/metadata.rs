//! Metadata queries and builtin checks use the complete validated index.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering::SeqCst;

use jillclimb_extension_charged_bytes::{CustomSections, all_imports};
use jillclimb_extension_metadata::{ChargedBytes, Query, Reply, compatible, query};
use jillclimb_wasm_host::{Local, run, wat};
use willclimb::{Error, Limits, Policy, Store, parse};

/// Hiding the final import cannot turn a malformed builtin signature into a valid one.
#[test]
fn compatibility_requires_every_import() {
    let host = Local::default();
    let bytes = wat(include_str!(
        "metadata_cases/compatibility_requires_every_import.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let before = (store.live(), store.spent());
    host.faults().shift_on_length = Some(1);
    let changed = run(compatible(&mut store, &module, true, None));
    let count = run(query(&mut store, &module, Query::ImportCount, &[]));
    host.faults().shift_on_length = None;
    assert_eq!(changed, Err(Error::InvalidState));
    assert_eq!(count.err(), Some(Error::InvalidState));
    assert_eq!((store.live(), store.spent()), before);
    assert!(matches!(
        run(query(&mut store, &module, Query::ImportCount, &[])),
        Ok(Reply::Number(1.0))
    ));
    assert_eq!(run(compatible(&mut store, &module, true, None)), Ok(false));
    assert_eq!(store.spent() - before.1, 1 + "wasm:js-string".len());
}

/// Binding order and arity come from admission even if the host changes its next view.
#[test]
fn bindings_retain_the_admitted_imports() {
    let host = Local::default();
    let bytes = wat(include_str!(
        "metadata_cases/bindings_retain_the_admitted_imports.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let entry = store.admit(&module).unwrap();
    host.faults().shift_on_length = Some(1);
    let truncated = module.metadata();
    let bindings = entry.imports();
    host.faults().shift_on_length = None;
    assert!(truncated.is_none());
    assert_eq!(bindings.len(), 1);
    assert!(matches!(
        run(entry.begin_instantiate(|s, _, _| s.grant_host(1))),
        Ok(willclimb::Step::Instance(_))
    ));
}

/// A destination callback can cancel the payer after the copy has been charged.
#[test]
fn cancellation_preserves_metadata_destination() {
    let host = Local::default();
    let mut store = Store::new(&host, Policy::default());
    let source = b"name";
    let mut destination = climb_buffer_bytes::Bytes::new((), Some(*b"keep"));
    destination.restore_clean();
    let paid = run(ChargedBytes::new(&mut store, source)).unwrap();
    host.cancelled.store(true, SeqCst);
    assert_eq!(
        paid.copy_to(destination.prepare_write(source.len()).unwrap()),
        Err(Error::Cancelled)
    );
    assert!(!destination.dirty());
    assert_eq!(destination.read(source.len()).unwrap(), b"keep");
    assert_eq!(store.spent(), source.len());
    host.cancelled.store(false, SeqCst);
    let retry = run(ChargedBytes::new(&mut store, source)).unwrap();
    retry
        .copy_to(destination.prepare_write(source.len()).unwrap())
        .unwrap();
    assert!(destination.dirty());
    assert_eq!(destination.read(source.len()).unwrap(), source);
    assert_eq!(store.spent(), source.len() * 2);
}

/// A paid walk still needs its live payer and retry spends a new charge.
#[test]
fn cancelled_custom_section_walks() {
    let host = Local::default();
    let bytes = wat(include_str!(
        "metadata_cases/cancelled_custom_section_walks.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let metadata = module.metadata().unwrap();
    let mut store = Store::new(&host, Policy::default());
    let before = store.live();

    let paid = run(CustomSections::new(&mut store, &metadata)).unwrap();
    host.cancelled.store(true, SeqCst);
    assert_eq!(paid.count(), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    let paid = run(CustomSections::new(&mut store, &metadata)).unwrap();
    host.cancelled.store(true, SeqCst);
    assert_eq!(paid.section(0).err(), Some(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    let retry = run(CustomSections::new(&mut store, &metadata)).unwrap();
    let section = retry.section(0).unwrap();
    assert_eq!(section.name, b"note");
    assert_eq!(section.payload, b"body");
    assert_eq!((store.live(), store.spent()), (before, bytes.len() * 3));
}

/// The empty and disabled walks must not certify a stopped task or spend fuel.
#[test]
fn empty_compatibility_needs_a_live_store() {
    let host = Local::default();
    let bytes = wat(include_str!("metadata_cases/empty_module.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    host.cancelled.store(true, SeqCst);
    for strings in [false, true] {
        assert_eq!(
            run(compatible(&mut store, &module, strings, None)),
            Err(Error::Cancelled)
        );
    }
    host.cancelled.store(false, SeqCst);
    assert_eq!(run(compatible(&mut store, &module, true, None)), Ok(true));
    assert_eq!(store.spent(), 0);
}

/// Cancellation at the final inspection retains work but cannot certify a prefix.
#[test]
fn complete_import_walk() {
    let host = Local::default();
    let bytes = wat(include_str!("metadata_cases/complete_import_walk.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let before = store.live();
    let mut seen = Vec::new();
    let result = run(all_imports(
        &mut store,
        &module.metadata().unwrap(),
        |paid| {
            let (view, import) = paid.into_parts();
            let name = view.name(import.module)?;
            seen.push(name.to_owned());
            if name == "b" {
                host.cancelled.store(true, SeqCst);
            }
            Ok(true)
        },
    ));
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(seen, ["a", "b"]);
    assert_eq!((store.live(), store.spent()), (before, 4));
    host.cancelled.store(false, SeqCst);
    assert_eq!(run(compatible(&mut store, &module, true, None)), Ok(true));
    assert_eq!((store.live(), store.spent()), (before, 8));
}

/// Replenishing a parked validator must reach the malformed import without replaying its prefix.
#[test]
fn funded_import_walk() {
    let host = Local::default();
    let bytes = wat(include_str!("metadata_cases/funded_import_walk.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(willclimb::Resource::Fuel, willclimb::Limit::Finite(0));
    let mut store = Store::new(&host, policy);
    let before = store.live();
    {
        let mut walk = std::pin::pin!(compatible(&mut store, &module, true, None));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..2 {
            assert!(walk.as_mut().poll(&mut cx).is_pending());
            host.pump.request().unwrap().grant_minimum().unwrap();
        }
        assert_eq!(
            walk.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(false))
        );
    }
    assert_eq!(store.spent(), 2 + 1 + "wasm:js-string".len());
    assert_eq!(store.live(), before);
}

/// Cancellation in the first failing inspection must not report guest incompatibility.
#[test]
fn rejected_import_needs_a_live_store() {
    let host = Local::default();
    let bytes = wat(include_str!("metadata_cases/complete_import_walk.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let before = store.live();
    let result = run(all_imports(&mut store, &module.metadata().unwrap(), |_| {
        host.cancelled.store(true, SeqCst);
        Ok(false)
    }));
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!((store.live(), store.spent()), (before, 2));
    host.cancelled.store(false, SeqCst);
    let result = run(all_imports(&mut store, &module.metadata().unwrap(), |_| {
        Ok(false)
    }));
    assert_eq!(result, Ok(false));
    assert_eq!((store.live(), store.spent()), (before, 4));
}

/// Indexed replies from a stopped payer cannot escape just because they spend no fuel.
#[test]
fn free_metadata_needs_a_live_store() {
    let host = Local::default();
    let bytes = wat(include_str!(
        "metadata_cases/free_metadata_needs_a_live_store.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let before = (store.live(), store.spent());
    host.cancelled.store(true, SeqCst);
    assert_eq!(
        run(query(&mut store, &module, Query::ImportCount, &[])).err(),
        Some(Error::Cancelled)
    );
    // A short index must not mask the signal as a malformed module.
    host.faults().shift_on_length = Some(1);
    assert_eq!(
        run(compatible(&mut store, &module, true, None)),
        Err(Error::Cancelled)
    );
    host.faults().shift_on_length = None;
    host.cancelled.store(false, SeqCst);
    // A different payer may share the module. Observe its signal while
    // reading the binary, before another column can clear it.
    let payer = Local::default();
    let mut other = Store::new(&payer, Policy::default());
    let budget = (other.live(), other.spent());
    host.faults().resume_read = Some(std::sync::Arc::clone(&payer.cancelled));
    host.faults().cancel_read = Some((bytes.len(), 0, std::sync::Arc::clone(&payer.cancelled)));
    assert_eq!(
        run(query(&mut other, &module, Query::ImportCount, &[])).err(),
        Some(Error::Cancelled)
    );
    assert!(payer.cancelled.swap(false, SeqCst));
    assert!(matches!(
        run(query(&mut other, &module, Query::ImportCount, &[])),
        Ok(Reply::Number(1.0))
    ));
    assert_eq!((other.live(), other.spent()), budget);
    assert!(matches!(
        run(query(&mut store, &module, Query::ImportCount, &[])),
        Ok(Reply::Number(1.0))
    ));
    assert_eq!((store.live(), store.spent()), before);
}

/// Inspector captures must be released before certifying even an empty import list.
#[test]
fn inspector_teardown_can_cancel() {
    struct Cancel<'a>(&'a Local);

    impl Drop for Cancel<'_> {
        fn drop(&mut self) {
            self.0.cancelled.store(true, SeqCst);
        }
    }

    let host = Local::default();
    let bytes = wat(include_str!("metadata_cases/empty_module.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let on_drop = Cancel(&host);
    let result = run(all_imports(
        &mut store,
        &module.metadata().unwrap(),
        move |_| {
            let _guard = &on_drop;
            Ok(true)
        },
    ));
    assert_eq!(result, Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!(run(compatible(&mut store, &module, true, None)), Ok(true));
    assert_eq!(store.spent(), 0);
}

/// Inspector teardown must not hide cancellation raised by the final import.
#[test]
fn inspector_cannot_clear_stop() {
    struct Clear<'a>(&'a Local);

    impl Drop for Clear<'_> {
        fn drop(&mut self) {
            self.0.cancelled.store(false, SeqCst);
        }
    }

    let host = Local::default();
    let bytes = wat(include_str!(
        "metadata_cases/free_metadata_needs_a_live_store.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let clear = Clear(&host);
    let result = run(all_imports(
        &mut store,
        &module.metadata().unwrap(),
        move |_| {
            let guard = &clear;
            guard.0.cancelled.store(true, SeqCst);
            Ok(true)
        },
    ));
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(run(compatible(&mut store, &module, true, None)), Ok(true));
    assert_eq!(store.spent(), 4);
}
