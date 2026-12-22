//! Bound guest-controlled work between opportunities for the host to intervene.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::Poll;

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, FuelPump, Host, HostBinding,
    HostBuiltin, HostDispatch, HostInput, HostResult, Immediate, Limit, Policy, PumpError, Realm,
    Request, Resource, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, RealmFuel, poll, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (Registers, registers, $ty:ty) => {
        type Registers = Registers;

        async fn registers(&self, count: usize) -> Result<Registers, TryReserveError> {
            Ok(Registers {
                slots: jillclimb_host::storage(count)?,
                substitute: self.substitute,
            })
        }
    };
    ($($args:tt)*) => {
        jillclimb_host::implement_storage!($($args)*);
    };
}

const WRITE: ExtensionId = ExtensionId::new(1);
const PARSE: ExtensionId = ExtensionId::new(2);

#[derive(Default)]
struct Metered {
    discard: bool,
    substitute: bool,
    requests: AtomicUsize,
    writes: Mutex<Vec<Vec<u16>>>,
    cancelled: AtomicBool,
    checks: AtomicUsize,
    pump: FuelPump<RealmFuel>,
}

impl Host for Metered {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.checks.fetch_add(1, Relaxed);
        self.cancelled.load(Relaxed)
    }

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }
}

impl ExtensionHost for Metered {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        let builtin = match service {
            WRITE => HostBuiltin::JsonStringify,
            PARSE => HostBuiltin::JsonParse,
            _ => return Ok(None),
        };
        host.requests.fetch_add(1, Relaxed);
        let Some((resume, result)) = call.resumed() else {
            let input = if call.arguments().is_empty() {
                HostInput::Immediate(Immediate::Undefined)
            } else {
                HostInput::Argument(0)
            };
            let value = if host.substitute {
                HostInput::Immediate(Immediate::Boolean(true))
            } else {
                input
            };
            let request = call.call_builtin(builtin, value, 0, input).unwrap();
            return Ok(Some(if host.discard {
                HostResult::Return(Immediate::Null)
            } else {
                request
            }));
        };
        assert_eq!(resume.step, 0);
        assert!(
            resume.state.same_value(
                call.arguments()
                    .first()
                    .copied()
                    .unwrap_or(Value::Undefined)
            )
        );
        if service == WRITE && matches!(result, Ok(Value::String(_))) {
            host.writes
                .lock()
                .unwrap()
                .push(call.string(HostInput::Completion).unwrap().to_vec());
        }
        Ok(call.forward_completion())
    }
}

impl jillclimb::StringCompilationHost for Metered {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(true)
    }
}

struct Registers {
    slots: Vec<Value>,
    substitute: bool,
}

impl AsRef<[Value]> for Registers {
    fn as_ref(&self) -> &[Value] {
        &self.slots
    }
}

impl AsMut<[Value]> for Registers {
    fn as_mut(&mut self) -> &mut [Value] {
        if self.substitute {
            for slot in &mut self.slots {
                if matches!(slot, Value::Boolean(true)) {
                    *slot = Value::Boolean(false);
                }
            }
        }
        &mut self.slots
    }
}

jillclimb_host::implement_storage!(Metered => storage, <Local as jillclimb::BufferHost>::ADDRESSABLE_BYTES; scripts);

/// A chain of forward edges costs only a constant number of visits per
/// object over the same heap with null prototypes. Neither costs guest fuel.
#[test]
fn restore_forward_prototypes() {
    const N: usize = 512;
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let [flat, chain] = [false, true].map(|linked| {
        let setup = script(&format!(
            include_str!("guest_work_cases/restore_forward_prototypes.js.in"),
            N = N,
            linked = linked
        ));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut out = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut out).unwrap();
        host.checks.store(0, Relaxed);
        let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        let checks = host.checks.load(Relaxed);
        assert_eq!(
            restored.used(Resource::Fuel).unwrap(),
            saved.budget().used(Resource::Fuel)
        );
        assert_eq!(
            run(restored.execute(&script(include_str!(
                "guest_work_cases/restore_forward_prototypes.js"
            ))))
            .unwrap(),
            Value::Boolean(linked)
        );
        checks
    });
    assert!(chain <= flat + 8 * N, "flat: {flat}, chain: {chain}");
}

// Compare identical heaps so the meter covers the builtin, not setup. Count
// cancellation checks as well as grants: a single charge after a long scan
// must not pass just because the final fuel totals match.
fn resume(setup: &str, exercise: &str) -> usize {
    let host = Metered::default();
    let mut policy = Policy::default();
    let [setup, code] = [setup, exercise]
        .map(|source| run(compile(&host, source, CompileOptions::default(), &policy)).unwrap());
    let reference = Realm::new(&host, &policy);
    run(reference.execute(&setup)).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let saved = reference.snapshot(&mut out).unwrap();
    assert_eq!(run(reference.execute(&code)).unwrap(), Value::Boolean(true));
    policy.set(
        Resource::Fuel,
        Limit::Finite(saved.budget().used(Resource::Fuel)),
    );
    let limited = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
    let (outcome, largest) = refilled(&host, limited.execute(&code));
    assert_eq!(outcome.unwrap(), Value::Boolean(true));
    let mut expected = Output::new(Encoding::Fixed);
    let mut actual = Output::new(Encoding::Fixed);
    reference.snapshot(&mut expected).unwrap();
    limited.snapshot(&mut actual).unwrap();
    assert_eq!(actual.bytes(), expected.bytes());
    assert_eq!(
        limited.used(Resource::Fuel).unwrap(),
        reference.used(Resource::Fuel).unwrap()
    );
    largest
}

fn refilled<T>(host: &Metered, operation: impl Future<Output = T>) -> (T, usize) {
    let mut task = pin!(operation);
    let mut largest = 0;
    let mut peak = 0;
    let mut pauses = 0;
    loop {
        host.checks.store(0, Relaxed);
        let result = poll(task.as_mut());
        peak = peak.max(host.checks.load(Relaxed));
        if let Poll::Ready(done) = result {
            assert!(peak < 4096, "peak: {peak}, pauses: {pauses}");
            return (done, largest);
        }
        let ticket = host.pump.request().unwrap();
        let request = ticket.request();
        assert_eq!(request.resource(), Resource::Fuel);
        largest = largest.max(request.minimum().get());
        ticket.grant(request.minimum()).unwrap();
        pauses += 1;
    }
}

/// Repeated exclusion scans after an ownKeys trap must settle work without
/// replaying the trap or changing the remaining properties.
#[test]
fn fund_proxy_exclusions() {
    let largest = resume(
        include_str!("guest_work_cases/filter_proxy_setup.js"),
        include_str!("guest_work_cases/filter_proxy.js"),
    );
    assert!(largest < 4096, "largest refill: {largest}");
}

/// Numeric keys use the same ordered set as their formatted spelling.
/// Doubling the property list must not reformat every preceding pair.
#[test]
fn numeric_replacer_growth() {
    let host = Metered::default();
    let policy = Policy::default();
    let compile = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let code = compile(include_str!("guest_work_cases/numeric_replacer.js"));
    let [small, large] = [192, 384].map(|n| {
        let setup = compile(&format!(
            include_str!("guest_work_cases/numeric_replacer.js.in"),
            n = n
        ));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        host.checks.store(0, Relaxed);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        host.checks.load(Relaxed)
    });
    assert!(large <= 3 * small, "small: {small}, large: {large}");
}

/// A getter may intern a previously inline key during a nested call.
/// Aliases have one position, while NUL and lone surrogates stay distinct.
#[test]
fn numeric_replacer_aliases() {
    resume(
        include_str!("guest_work_cases/replacer_alias_setup.js"),
        include_str!("guest_work_cases/replacer_alias_check.js"),
    );
}

/// Repeated numeric text must neither require an uninterrupted sizing
/// pass nor repeat a guest coercion when constructing the result.
#[test]
fn numeric_character_arguments() {
    resume(
        include_str!("guest_work_cases/character_setup.js"),
        include_str!("guest_work_cases/character_check.js"),
    );
}

/// A shared operand consumes only one scan in a constructor. Reading
/// every spelling separately would exceed the whole default grant.
#[test]
fn shared_character_arguments() {
    let host = Metered::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let code = run(compile(
        &host,
        include_str!("guest_work_cases/character_shared.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

/// Repeated ordinary descriptors do not multiply deep prototype walks.
#[test]
fn bulk_descriptors() {
    resume(
        include_str!("guest_work_cases/bulk_descriptors_setup.js"),
        include_str!("guest_work_cases/bulk_descriptors_check.js"),
    );
}

/// Bulk writes to a deep ordinary target honor fuel waits.
#[test]
fn bulk_assign() {
    resume(
        include_str!("guest_work_cases/bulk_assign_setup.js"),
        include_str!("guest_work_cases/bulk_assign_check.js"),
    );
}

/// Closing duplicate zip inputs with no return method honors fuel waits.
#[test]
fn bulk_zip_close() {
    resume(
        include_str!("guest_work_cases/bulk_zip_close_setup.js"),
        include_str!("guest_work_cases/bulk_zip_close_check.js"),
    );
}

/// A view enumerates stored names once, after its virtual indices.
#[test]
fn bulk_typed_keys() {
    resume(
        include_str!("guest_work_cases/bulk_typed_keys_setup.js"),
        include_str!("guest_work_cases/bulk_typed_keys_check.js"),
    );
}

/// Only a run with no guest effects may reuse an earlier lookup.
#[test]
fn bulk_effects_invalidate_earlier_lookups() {
    resume(
        include_str!("guest_work_cases/bulk_effects_setup.js"),
        include_str!("guest_work_cases/bulk_effects_check.js"),
    );
}

/// Shadowed string indices cannot force reservations for unreachable writes.
#[test]
fn bulk_shadowed_moves() {
    const MAX_BYTES: usize = 4 << 20;
    let host = Metered::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let program = run(compile(
        &host,
        include_str!("guest_work_cases/bulk_shadowed_moves.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let bytes = realm.used(Resource::MemoryBytes).unwrap();
    assert!(bytes <= MAX_BYTES, "retained {bytes} bytes");
}

/// Repeated strings must park during both quoting passes without repeating
/// the property read or losing a surrogate pair or escape at a boundary.
#[test]
fn stringify_shared_strings() {
    resume(
        include_str!("guest_work_cases/stringify_shared_strings_setup.js"),
        include_str!("guest_work_cases/stringify_shared_strings_check.js"),
    );
}

/// Overlapping custom matches still run the getters exactly once, even
/// though only the first substitution contributes to the result.
#[test]
fn overlapping_replacements() {
    resume(
        include_str!("guest_work_cases/overlapping_replacements_setup.js"),
        include_str!("guest_work_cases/overlapping_replacements_check.js"),
    );
}

/// A pause inside a long literal or a failed name lookahead must not
/// repeat a named getter or lose its value, even on a discarded match.
#[test]
fn overlapping_named_getters() {
    resume(
        include_str!("guest_work_cases/overlapping_named_getters_setup.js"),
        include_str!("guest_work_cases/overlapping_named_getters_check.js"),
    );
}

/// One match is enough to exhaust credit inside the named capture search.
/// The replay must publish the same final index and legacy match.
#[test]
fn missing_named_captures() {
    resume(
        &format!(
            include_str!("guest_work_cases/missing_named_captures_setup.js.in"),
            "()".repeat(63)
        ),
        include_str!("guest_work_cases/missing_named_captures_check.js"),
    );
}

/// Canonical duplicates collapse in request order. A park in the triangular
/// comparison loop must not reread or reconvert a locale.
#[test]
fn distinct_locales() {
    resume(
        include_str!("guest_work_cases/distinct_locales_setup.js"),
        include_str!("guest_work_cases/distinct_locales_check.js"),
    );
}

/// Empty matches still scan the entire replacement on both passes.
/// Check that a park does not lose a match, a literal or a surrogate.
#[test]
fn empty_string_replacements() {
    resume(
        include_str!("guest_work_cases/empty_string_replacements_setup.js"),
        include_str!("guest_work_cases/empty_string_replacements_check.js"),
    );
}

/// Merging sorted runs of equal values must park even while copying
/// the unopposed tail. Numeric order distinguishes the two zeroes.
#[test]
fn numeric_typed_sort() {
    resume(
        include_str!("guest_work_cases/numeric_typed_sort_setup.js"),
        include_str!("guest_work_cases/numeric_typed_sort_check.js"),
    );
}

/// Key capture and publication must not replay a getter across fuel waits.
#[test]
fn zip_keyed_publication() {
    resume(
        include_str!("guest_work_cases/zip_keyed_publication_setup.js"),
        include_str!("guest_work_cases/zip_keyed_publication_check.js"),
    );
}

/// Doubling the number of inputs must not quadruple the work to capture
/// the keys and publish the helper. Don't count construction of the input.
#[test]
fn zip_keyed_growth() {
    let host = Metered::default();
    let policy = Policy::permissive();
    let compile = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let code = compile(include_str!("guest_work_cases/zip_keyed_growth.js"));
    let [small, large] = [384, 768].map(|n| {
        let setup = compile(&format!(
            include_str!("guest_work_cases/zip_keyed_growth.js.in"),
            n = n
        ));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        host.checks.store(0, Relaxed);
        assert!(matches!(
            run(realm.execute(&code)).unwrap(),
            Value::Object(_)
        ));
        host.checks.load(Relaxed)
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// A pause during duplicate or membership checks must not rerun the
/// trap, even if a duplicate or extra key invalidates the result.
#[test]
fn proxy_key_validation() {
    resume(
        include_str!("guest_work_cases/proxy_key_validation_setup.js"),
        include_str!("guest_work_cases/proxy_key_validation_check.js"),
    );
}

/// Skipping hidden properties needs fuel even when no loop body runs.
/// A hidden own name still suppresses the inherited enumerable name.
#[test]
fn hidden_for_in() {
    resume(
        include_str!("guest_work_cases/hidden_for_in_setup.js"),
        include_str!("guest_work_cases/hidden_for_in_check.js"),
    );
}

/// Sizing and emitting guest source must park inside long strings.
/// Isolated surrogates force the alternate encoding for the whole source.
#[test]
fn guest_compilation() {
    resume(
        include_str!("guest_work_cases/guest_compilation_setup.js"),
        include_str!("guest_work_cases/guest_compilation_check.js"),
    );
}

/// A second rendering fits the existing heap, but must still park inside
/// source conversion and interning. Preserve raw surrogate code units.
#[test]
fn function_source() {
    let largest = resume(
        include_str!("guest_work_cases/function_source_setup.js"),
        include_str!("guest_work_cases/function_source_check.js"),
    );
    assert!(largest < 4096, "largest refill: {largest}");
}

/// Distinct proxy heads may share a long tail. Restoring the ready queue
/// must not follow that tail once for every entry, or dispatch any job.
#[test]
fn shared_reaction_tail() {
    const N: usize = 96;
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let [flat, deep] = [false, true].map(|nested| {
        let setup = script(&format!(
            include_str!("guest_work_cases/shared_reaction_tail.js.in"),
            N = N,
            nested = nested
        ));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut out = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut out).unwrap();
        host.checks.store(0, Relaxed);
        let copy = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        let checks = host.checks.load(Relaxed);
        assert_eq!(
            copy.used(Resource::Fuel).unwrap(),
            saved.budget().used(Resource::Fuel)
        );
        assert_eq!(
            run(copy.execute(&script(include_str!(
                "guest_work_cases/shared_reaction_tail.js"
            ))))
            .unwrap(),
            Value::Boolean(true)
        );
        for _ in 0..N {
            assert!(run(copy.run_next_job()).unwrap());
        }
        assert!(!run(copy.run_next_job()).unwrap());
        assert_eq!(
            run(copy.execute(&script(&format!(
                include_str!("guest_work_cases/shared_reaction_tail_2.js.in"),
                N = N
            ))))
            .unwrap(),
            Value::Boolean(true)
        );
        checks
    });
    assert!(deep <= flat + 8 * N, "flat: {flat}, deep: {deep}");
}

/// Selecting the same nested callable for many jobs must not walk
/// an entire chain per reaction in one poll or run a handler early.
#[test]
fn shared_reaction_handler() {
    resume(
        include_str!("guest_work_cases/shared_reaction_handler_setup.js"),
        include_str!("guest_work_cases/shared_reaction_handler_check.js"),
    );
}

/// Attaching a handler to an already settled promise goes through the
/// same resumable realm walk, without calling the handler synchronously.
#[test]
fn late_reaction_handler() {
    resume(
        include_str!("guest_work_cases/late_reaction_handler_setup.js"),
        include_str!("guest_work_cases/late_reaction_handler_check.js"),
    );
}

/// Options, transformed extensions and display names each reach the
/// variant parser without going through the primary language ID.
#[test]
fn nested_variants() {
    resume(
        include_str!("guest_work_cases/nested_variants_setup.js"),
        include_str!("guest_work_cases/nested_variants_check.js"),
    );
}

/// Both entry points must park inside a single tag, including before
/// rejecting a duplicate whose spelling differs only in case.
#[test]
fn locale_variants() {
    resume(
        include_str!("guest_work_cases/locale_variants_setup.js"),
        include_str!("guest_work_cases/locale_variants_check.js"),
    );
}

// A single prepayment for the whole input can keep the check count low but
// still force the host to grant the entire scan before it can make progress.
fn resume_bounded(setup: &str, exercise: &str) {
    let largest = resume(setup, exercise);
    assert!(largest < 4096, "largest refill: {largest}");
}

/// Escape decoding, property names and reviver source tokens may each
/// span many refills. Duplicate keys must still use the last source.
#[test]
fn json_strings() {
    resume_bounded(
        include_str!("guest_work_cases/json_strings_setup.js"),
        include_str!("guest_work_cases/json_strings_check.js"),
    );
}

/// A reviver sees only the last value of a repeated name. Looking up the
/// first property's original spelling can cross the entire duplicate chain.
#[test]
fn json_reviver_records() {
    resume_bounded(
        include_str!("guest_work_cases/json_reviver_records_setup.js"),
        include_str!("guest_work_cases/json_reviver_records_check.js"),
    );
}

/// Neither the coefficient nor its signed exponent fits a single step.
/// Rounding and the sign of underflow survive a pause in the token.
#[test]
fn json_numbers() {
    resume_bounded(
        include_str!("guest_work_cases/json_numbers_setup.js"),
        include_str!("guest_work_cases/json_numbers_check.js"),
    );
}

/// The parent stack, array indexes and the unpublished heap must survive
/// refills even when every individual token is short.
#[test]
fn json_containers() {
    // Keep one tree alive so parsing stays below the next collection.
    // The separate collection test measures admission for a heap scan.
    resume_bounded(
        include_str!("guest_work_cases/json_containers_setup.js"),
        include_str!("guest_work_cases/json_containers_check.js"),
    );
}

/// A syntax error near EOF still reports the original byte offset, and
/// cannot leak a partial value or invoke a reviver.
#[test]
fn json_syntax() {
    resume_bounded(
        include_str!("guest_work_cases/json_syntax_setup.js"),
        include_str!("guest_work_cases/json_syntax_check.js"),
    );
}

/// The raw primitive grammar shares token scanning but excludes padding.
#[test]
fn json_raw_primitive() {
    resume_bounded(
        include_str!("guest_work_cases/json_raw_primitive_setup.js"),
        include_str!("guest_work_cases/json_raw_primitive_check.js"),
    );
}

fn decode_bytes(bytes: &[u8], valid: bool) {
    let host = Metered::default();
    let mut policy = Policy::default();
    let reference = Realm::new(&host, &policy);
    run(reference.parse_json(b"null")).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let saved = reference.snapshot(&mut output).unwrap();
    policy.set(
        Resource::Fuel,
        Limit::Finite(saved.budget().used(Resource::Fuel)),
    );
    let limited = run(Realm::restore(&host, &policy, &saved, &mut output.input())).unwrap();
    let expected = run(reference.parse_json(bytes));
    let (actual, largest) = refilled(&host, limited.parse_json(bytes));
    match (expected, actual) {
        (Ok(ValueHandle::String(a)), Ok(ValueHandle::String(b))) if valid => {
            assert_eq!(a.id(), b.id());
            limited
                .with_string(b, |text| {
                    let string = String::from_utf16(text).unwrap();
                    assert_eq!(format!(r#""{string}""#).as_bytes(), bytes);
                })
                .unwrap();
        }
        (
            Err(jillclimb::ExecutionError::Exception(a)),
            Err(jillclimb::ExecutionError::Exception(b)),
        ) if !valid => {
            assert_eq!(a.raw(), b.raw());
            assert_eq!(
                limited.error_kind(b).unwrap(),
                Some(jillclimb::ErrorKind::Syntax)
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        limited.used(Resource::Fuel).unwrap(),
        reference.used(Resource::Fuel).unwrap()
    );
    assert!(largest <= 512, "largest refill: {largest}");
}

/// A four-byte UTF-8 scalar starting at byte 255 must not be split or
/// replaced while decoding the host API's input under small grants.
#[test]
fn json_utf8() {
    let input = format!("\"{}{}\"", "a".repeat(254), "💡".repeat(2048));
    decode_bytes(input.as_bytes(), true);
}

/// Malformed host data after a long prefix must not require a grant
/// for the entire string or treat an incomplete scalar as valid.
#[test]
fn json_truncated_utf8() {
    let mut input = vec![b' '; 8192];
    input.extend([0xf0, 0x9f, 0x92]);
    decode_bytes(&input, false);
}

/// Park even when trimming consumes the entire input or retains a long shared slice.
#[test]
fn string_trim() {
    resume_bounded(
        include_str!("guest_work_cases/string_trim_setup.js"),
        include_str!("guest_work_cases/string_trim_check.js"),
    );
}

/// Unchanged strings still pay for the scan; lookahead and expansions survive waits.
#[test]
fn string_case() {
    resume_bounded(
        include_str!("guest_work_cases/string_case_setup.js"),
        include_str!("guest_work_cases/string_case_check.js"),
    );
}

/// Contextual casing must not repeat user code while peeking ahead or writing.
#[test]
fn string_locale_case() {
    resume_bounded(
        include_str!("guest_work_cases/string_locale_case_setup.js"),
        include_str!("guest_work_cases/string_locale_case_check.js"),
    );
}

/// A late lone surrogate must fail validation even after many valid pairs.
#[test]
fn string_is_well_formed() {
    resume_bounded(
        include_str!("guest_work_cases/string_is_well_formed_setup.js"),
        include_str!("guest_work_cases/string_is_well_formed_check.js"),
    );
}

/// Repair only unmatched surrogates, including adjacent to chunk boundaries.
#[test]
fn string_to_well_formed() {
    resume_bounded(
        include_str!("guest_work_cases/string_to_well_formed_setup.js"),
        include_str!("guest_work_cases/string_to_well_formed_check.js"),
    );
}

/// A tiny operand must not fund an arbitrarily long output in a single poll.
#[test]
fn string_repeat() {
    resume_bounded(
        include_str!("guest_work_cases/string_repeat_setup.js"),
        include_str!("guest_work_cases/string_repeat_check.js"),
    );
}

/// Padding may truncate a surrogate pair. A refill cannot repeat filler conversion.
#[test]
fn string_pad() {
    resume_bounded(
        include_str!("guest_work_cases/string_pad_setup.js"),
        include_str!("guest_work_cases/string_pad_check.js"),
    );
}

fn label_chain(count: usize) -> String {
    use std::fmt::Write;

    let mut text = String::new();
    for i in 0..count {
        write!(text, "l{i:04}:").unwrap();
    }
    text.push_str("42");
    format!(
        include_str!("guest_work_cases/label_chain.js.in"),
        text = text
    )
}

/// Doubling distinct, nested labels must not quadruple the work of checking
/// enclosing statements for duplicates during guest compilation.
#[test]
fn eval_label_growth() {
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let code = script(include_str!("guest_work_cases/eval_label_growth.js"));
    let [small, large] = [256, 512].map(|n| {
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&script(&label_chain(n)))).unwrap();
        let before = realm.used(Resource::ParseWork).unwrap();
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        realm.used(Resource::ParseWork).unwrap() - before
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// Dynamic label resolution must park without restarting the parse or
/// changing the completion value, budget or snapshot.
#[test]
fn eval_label_refills() {
    resume(
        &label_chain(256),
        include_str!("guest_work_cases/eval_label_growth.js"),
    );
}

fn bound_chain(wrappers: usize, depth: usize) -> String {
    format!(
        include_str!("guest_work_cases/bound_chain.js.in"),
        depth = depth,
        wrappers = wrappers
    )
}

/// Each bound function has its own prototype. The shared tail must not be
/// traversed again for every wrapper, even when adjacent prototypes differ.
#[test]
fn bound_instanceof_growth() {
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let code = script(include_str!("guest_work_cases/bound_instanceof_growth.js"));
    let [small, large] = [96, 192].map(|n| {
        let setup = script(&bound_chain(n, n));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        host.checks.store(0, Relaxed);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        host.checks.load(Relaxed)
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// Both entry points must yield within the first long prototype walk, not
/// just between wrappers or after the full operation has been charged.
#[test]
fn bound_instanceof_refill() {
    let largest = resume(
        &bound_chain(4, 4224),
        include_str!("guest_work_cases/bound_instanceof_refill_check.js"),
    );
    assert!(largest < 4096, "largest refill: {largest}");
}

/// A getter or proxy in a shared chain sees each receiver and can change the
/// next lookup. No cached answer may cross a call, even when resuming.
#[test]
fn bound_instanceof_effects() {
    resume(
        include_str!("guest_work_cases/bound_instanceof_effects_setup.js"),
        include_str!("guest_work_cases/bound_instanceof_effects_check.js"),
    );
}

/// An arrow can inherit "prototype". A funded @@hasInstance walk must
/// not be followed by a synchronous walk down the same chain.
#[test]
fn bound_instanceof_inherited_prototype() {
    resume(
        include_str!("guest_work_cases/bound_instanceof_inherited_prototype_setup.js"),
        include_str!("guest_work_cases/bound_instanceof_growth.js"),
    );
}

/// A wide mapped invocation must pause within object publication without
/// linking the earlier occurrence of a duplicate or rerunning the actuals.
#[test]
fn mapped_arguments() {
    let names: String = (0..128).map(|i| format!("arg{i:03},")).collect();
    resume(
        &format!(
            include_str!("guest_work_cases/mapped_arguments_setup.js.in"),
            names = names
        ),
        &format!(
            include_str!("guest_work_cases/mapped_arguments_check.js.in"),
            "7,".repeat(128)
        ),
    );
}

/// A large scan gets fuel before it starts. Resuming the metered trace
/// yields the same charges and effects as a single unrestricted poll.
#[test]
fn automatic_collection_admits_scans() {
    let host = Metered::default();
    let mut policy = Policy::default();
    let script = |source| run(compile(&host, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!(
        "guest_work_cases/automatic_collection_setup.js"
    ));
    let churn = script(include_str!(
        "guest_work_cases/automatic_collection_churn.js"
    ));
    let reference = Realm::new(&host, &policy);
    run(reference.execute(&setup)).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let saved = reference.snapshot(&mut out).unwrap();
    assert_eq!(
        run(reference.execute(&churn)).unwrap(),
        Value::Number(4096.0)
    );
    policy.set(
        Resource::Fuel,
        Limit::Finite(saved.budget().used(Resource::Fuel)),
    );
    let limited = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
    let mut scanned = false;
    {
        let mut task = pin!(limited.execute(&churn));
        let mut granted = 0;
        loop {
            host.checks.store(0, Relaxed);
            let result = poll(task.as_mut());
            if host.checks.load(Relaxed) > 32_768 {
                assert!(granted >= 8192);
                scanned = true;
            }
            if let Poll::Ready(done) = result {
                assert_eq!(done.unwrap(), Value::Number(4096.0));
                break;
            }
            let ticket = host.pump.request().unwrap();
            let request = ticket.request();
            assert_eq!(request.resource(), Resource::Fuel);
            granted = request.minimum().get().max(128);
            ticket.grant(NonZeroUsize::new(granted).unwrap()).unwrap();
        }
    }
    assert!(scanned);
    assert_eq!(
        limited.used(Resource::Fuel).unwrap(),
        reference.used(Resource::Fuel).unwrap()
    );
}

/// Stable ordering of a mixed mark run must park during normalization.
#[test]
fn text_work_normalization() {
    resume(
        include_str!("guest_work_cases/text_normalization_setup.js"),
        include_str!("guest_work_cases/text_normalization_check.js"),
    );
}

/// An incomplete Tibetan contraction must not repeatedly scan blocked marks.
#[test]
fn text_work_collation() {
    resume(
        include_str!("guest_work_cases/text_collation_setup.js"),
        include_str!("guest_work_cases/text_collation_check.js"),
    );
}

/// The two six-unit words have the same full polynomial digest. Every
/// fixed-width spelling stays distinct even within one collision bucket.
fn colliding_parts() -> Vec<String> {
    (0..256)
        .map(|i| {
            (0..8)
                .map(|bit| {
                    if i & (1 << bit) == 0 {
                        "VWMYmR"
                    } else {
                        "mzXZDc"
                    }
                })
                .collect()
        })
        .collect()
}

fn colliding_captures(operation: &str) {
    let parts = colliding_parts();
    let setup = format!(
        include_str!("guest_work_cases/colliding_captures.js.in"),
        parts.join("")
    );
    resume(&setup, operation);
}

/// Publishing native captures must park within a bucket of equal digests.
#[test]
fn text_work_exec() {
    colliding_captures(include_str!("guest_work_cases/colliding_exec.js"));
}

/// The species splitter must park while constructing its match and array.
#[test]
fn text_work_split() {
    colliding_captures(include_str!("guest_work_cases/colliding_split.js"));
}

/// Both cooked and raw template parts must park during interning.
#[test]
fn text_work_tagged_template() {
    let parts = colliding_parts().join("${0}");
    resume(
        &format!(
            include_str!("guest_work_cases/colliding_template.js.in"),
            parts
        ),
        include_str!("guest_work_cases/colliding_template_check.js"),
    );
}

/// Publishing a custom split array parks without repeating callbacks.
#[test]
fn text_work_custom_split() {
    resume(
        include_str!("guest_work_cases/custom_split_setup.js"),
        include_str!("guest_work_cases/custom_split_check.js"),
    );
}

/// Publishing a custom match array parks without repeating callbacks.
#[test]
fn text_work_custom_match() {
    resume(
        include_str!("guest_work_cases/custom_match_setup.js"),
        include_str!("guest_work_cases/custom_match_check.js"),
    );
}

/// Register storage cannot change the operand selected by the host.
#[test]
fn host_json_owns_input() {
    let host = Metered {
        substitute: true,
        ..Metered::default()
    };
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("guest_work_cases/host_json_input.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&host, &policy);
    run(realm.install(
        None,
        "write",
        HostBinding::Function {
            arity: 0,
            service: WRITE,
        },
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap();
    assert_eq!(
        *host.writes.lock().unwrap(),
        ["true".encode_utf16().collect::<Vec<_>>()]
    );
}

/// Only a completed serialization to a string commits the host write.
#[test]
fn host_json_before_effect() {
    let mut policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("guest_work_cases/host_json.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    // Replay with just enough initial fuel for installation. Each refill
    // continues the same turn, including nested callbacks inside toJSON.
    let exercise = |policy: &Policy, limited| {
        let host = Metered::default();
        let realm = Realm::new(&host, policy);
        for (name, service) in [("write", WRITE), ("parse", PARSE)] {
            run(realm.install(None, name, HostBinding::Function { arity: 1, service })).unwrap();
        }
        let setup_fuel = realm.used(Resource::Fuel).unwrap();
        let mut image = Output::new(Encoding::Fixed);
        let mut paused_in_call = false;
        {
            let mut turn = pin!(realm.execute(&program));
            loop {
                if let Poll::Ready(result) = poll(turn.as_mut()) {
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                    break;
                }
                let ticket = host.pump.request().unwrap();
                let request = ticket.request();
                assert_eq!(request.resource(), Resource::Fuel);
                if host.requests.load(Relaxed) == 2 {
                    // write and its nested parse have started. Neither has resumed.
                    if !paused_in_call {
                        assert!(matches!(
                            realm.snapshot(&mut image),
                            Err(jillclimb::SnapshotError::Busy)
                        ));
                        assert!(image.bytes().is_empty());
                    }
                    paused_in_call = true;
                    assert!(host.writes.lock().unwrap().is_empty());
                }
                ticket.grant(request.minimum()).unwrap();
            }
        }
        assert_eq!(paused_in_call, limited);
        let expected: Vec<_> = r#"{"item":42}"#.encode_utf16().collect();
        assert_eq!(*host.writes.lock().unwrap(), [expected]);
        let spent = realm.used(Resource::Fuel).unwrap();
        let saved = realm.snapshot(&mut image).unwrap();
        assert_eq!(saved.budget().used(Resource::Fuel), spent);
        (setup_fuel, spent, image)
    };
    let reference = exercise(&policy, false);
    policy.set(Resource::Fuel, Limit::Finite(reference.0));
    let limited = exercise(&policy, true);
    assert_eq!((limited.0, limited.1), (reference.0, reference.1));
    assert_eq!(limited.2.bytes(), reference.2.bytes());
}

/// Cancelling fuel-starved serialization never resumes the host effect.
#[test]
fn cancel_host_json() {
    host_json_fuel(false);
}

/// Discarding a selected operation must not enter guest code or consume
/// the fuel for it. The same request parks when actually returned.
#[test]
fn discard_host_json() {
    host_json_fuel(true);
}

fn host_json_fuel(discard: bool) {
    let host = Metered {
        discard,
        ..Metered::default()
    };
    let mut policy = Policy::permissive();
    let program = run(compile(
        &Local,
        include_str!("guest_work_cases/host_json_fuel.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    policy.set(Resource::Fuel, Limit::Finite(32_768));
    let realm = Realm::new(&host, &policy);
    run(realm.install(
        None,
        "write",
        HostBinding::Function {
            arity: 1,
            service: WRITE,
        },
    ))
    .unwrap();
    let mut request = pin!(realm.execute(&program));
    if discard {
        assert!(matches!(
            poll(request.as_mut()),
            Poll::Ready(Ok(Value::Null))
        ));
        assert_eq!(host.requests.load(Relaxed), 1);
        assert!(host.writes.lock().unwrap().is_empty());
        return;
    }
    assert!(poll(request.as_mut()).is_pending());
    assert_eq!(host.requests.load(Relaxed), 1);
    host.cancelled.store(true, Relaxed);
    assert!(matches!(
        poll(request.as_mut()),
        Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
    ));
    assert_eq!(host.requests.load(Relaxed), 1);
    assert!(host.writes.lock().unwrap().is_empty());
}

/// Guest conversion and callback polls must also fit when the host uses a fuel pump.
#[test]
fn metered_callbacks_on_small_stack() {
    for source in [
        include_str!("guest_work_cases/observable_inputs.js"),
        include_str!("guest_work_cases/intl_numeric.js"),
        include_str!("guest_work_cases/json_callbacks.js"),
    ] {
        let host = Metered::default();
        let policy = Policy::default();
        let program = run(compile(&host, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&host, &policy);
        let execution = pin!(realm.execute(&program));
        let result = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(64 * 1024)
                .spawn_scoped(scope, move || run(execution))
                .unwrap()
                .join()
                .unwrap()
        });
        assert_eq!(result.unwrap(), Value::Boolean(true));
    }
}

/// Fuel scales with the captured prefix and one omitted-frame probe.
/// Suppressed iterator cleanup costs no extra trace fuel across grants.
#[test]
fn bounded_exception_frames() {
    use jillclimb::{ExceptionTrace, ExecutionError, GuestFrame};
    let host = Metered::default();

    let policy = Policy::permissive();
    let [setup, program] = [
        include_str!("guest_work_cases/deep_trace_setup.js"),
        include_str!("guest_work_cases/deep_trace.js"),
    ]
    .map(|source| run(compile(&host, source, CompileOptions::default(), &policy)).unwrap());
    let plain = Realm::new(&host, &policy);
    run(plain.execute(&setup)).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let saved = plain.snapshot(&mut out).unwrap();
    assert!(matches!(
        run(plain.execute(&program)),
        Err(ExecutionError::Exception(_))
    ));
    let baseline = plain.used(Resource::Fuel).unwrap();
    for capacity in [0, 2] {
        let mut frames = vec![GuestFrame::default(); capacity];
        let mut names = [0; 5];
        let mut trace = ExceptionTrace::new(&mut frames, &mut names);
        let mut empty = Policy::permissive();
        empty.set(
            Resource::Fuel,
            Limit::Finite(saved.budget().used(Resource::Fuel)),
        );
        let realm = run(Realm::restore(&host, &empty, &saved, &mut out.input())).unwrap();
        assert!(matches!(
            refilled(&host, realm.execute_with_trace(&program, &mut trace)).0,
            Err(ExecutionError::Exception(_))
        ));
        assert!(trace.truncated());
        assert_eq!(trace.frames().len(), capacity);
        let mut copied = 0;
        for ((frame, name), expected) in trace.frames().zip(["dive", "d"]) {
            let name = name.unwrap();
            copied += name.len();
            assert_eq!(String::from_utf16(name).unwrap(), expected);
            assert_eq!(frame.name_truncated, expected == "d");
        }
        assert_eq!(
            realm.used(Resource::Fuel).unwrap(),
            baseline + capacity + 1 + copied
        );

        // Dropping a fuel wait hides partial frames even when reusing a successful capture.
        let mut limited = Policy::permissive();
        limited.set(Resource::Fuel, Limit::Finite(baseline));
        let limited = run(Realm::restore(&host, &limited, &saved, &mut out.input())).unwrap();
        assert!(poll(pin!(limited.execute_with_trace(&program, &mut trace))).is_pending());
        assert_eq!(trace.frames().len(), 0);
        assert!(!trace.truncated());
    }
}

// Extra helper calls in a deferred collection must not rescan unrelated parked frames.
#[test]
fn deferred_gc_after_await() {
    fn exercise(parked: usize, helpers: usize, limit: Option<usize>) -> (usize, usize, usize) {
        let host = Metered::default();
        let mut policy = Policy::permissive();
        let code = run(compile(
            &host,
            &format!(
                include_str!("guest_work_cases/deferred_gc.js.in"),
                parked = parked,
                helpers = helpers
            ),
            CompileOptions {
                goal: jillclimb::Goal::Module,
                ..CompileOptions::default()
            },
            &policy,
        ))
        .unwrap();
        if let Some(fuel) = limit {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
        }
        let realm = Realm::new(&host, &policy);
        run(realm.install(
            None,
            "write",
            HostBinding::Function {
                arity: 1,
                service: WRITE,
            },
        ))
        .unwrap();
        let result = run(realm.execute_owned_object(&code)).unwrap().unwrap();
        let initial = realm.used(Resource::Fuel).unwrap();
        host.checks.store(0, Relaxed);
        let mut pauses = 0;
        while realm.has_ready_job().unwrap() {
            let mut job = pin!(realm.run_next_job());
            loop {
                if let Poll::Ready(ready) = poll(job.as_mut()) {
                    assert!(ready.unwrap());
                    break;
                }
                let ticket = host.pump.request().unwrap();
                let request = ticket.request();
                assert_eq!(request.resource(), Resource::Fuel);
                ticket.grant(request.minimum()).unwrap();
                pauses += 1;
            }
        }
        let checks = host.checks.load(Relaxed);
        let spent = realm.used(Resource::Fuel).unwrap() - initial;
        assert_eq!(
            realm
                .promise_result(realm.object_handle(&result).unwrap())
                .unwrap(),
            Some(ValueHandle::Undefined)
        );
        assert!(!realm.has_unhandled_rejection().unwrap());
        assert_eq!(
            *host.writes.lock().unwrap(),
            [helpers.to_string().encode_utf16().collect::<Vec<_>>()]
        );
        assert_eq!(limit.is_some(), pauses > 0);
        eprintln!("parked={parked} helpers={helpers} checks={checks} fuel={spent} pauses={pauses}");
        (initial, spent, checks)
    }
    const PARKED: usize = 32;
    let [flat, loaded] = [0, PARKED].map(|parked| {
        let (_, f0, c0) = exercise(parked, 1, None);
        let (start, f1, c1) = exercise(parked, 129, None);
        if parked != 0 {
            let (_, limited, _) = exercise(parked, 129, Some(start));
            assert_eq!(limited, f1);
        }
        (f1 - f0, c1 - c0)
    });
    // Allow one extra pass across the parked frames, independent of calls.
    assert!(
        loaded.1 <= flat.1 + PARKED,
        "flat {flat:?}, loaded {loaded:?}"
    );
}
