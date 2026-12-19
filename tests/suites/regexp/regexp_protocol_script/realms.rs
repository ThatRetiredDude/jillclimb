//! Borrowed `RegExp` methods in explicitly granted secondary realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb::{
    CompileOptions, ExtensionHost, ExtensionId, Host, HostBinding, HostDispatch, HostResult,
    Policy, Realm, RealmSetup, Value, compile,
};
use jillclimb_host::{Local, run};

const EMPTY: RealmSetup = RealmSetup::new(None, &[]);
const OTHER: ExtensionId = ExtensionId::new(0);

struct Services;

impl jillclimb::SecondaryRealmHost for Services {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(true)
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Services; realms);

impl ExtensionHost for Services {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (_, service, _) = request.into_parts();
        Ok((service == OTHER).then_some(HostResult::CreateRealm(&EMPTY)))
    }
}

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Services, &policy);
        let create = HostBinding::Function {
            arity: 0,
            service: OTHER,
        };
        run(realm.install(None, "create", create)).unwrap();
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// A foreign exec returns its own arrays when selected by another realm's
/// matcher. A non-callable override falls back to the matcher's realm.
#[test]
fn exec_result_realm() {
    check(include_str!("realms_cases/exec_result_realm.js"));
}

/// A guest getter may select a foreign exec on a local matcher. The
/// borrowed call creates its result and any errors in the foreign realm.
#[test]
fn method_getter_returns_foreign_exec() {
    check(include_str!(
        "realms_cases/method_getter_returns_foreign_exec.js"
    ));
}

/// A borrowed symbol method rejects primitive receivers before reading its
/// subject. Escape rejects objects without unboxing. Each error uses the
/// executing intrinsic even when both globals hide their constructors.
#[test]
fn early_argument_errors() {
    check(include_str!("realms_cases/early_argument_errors.js"));
}

/// Flags and source accessors recognize their own prototype even when
/// read during a foreign `toString` or flags operation.
#[test]
fn borrowed_display_getters() {
    check(include_str!("realms_cases/borrowed_display_getters.js"));
}

/// Interleaved local and foreign accessors preserve lookup order and
/// construct a brand error in the getter's realm.
#[test]
fn borrowed_flag_error() {
    check(include_str!("realms_cases/borrowed_flag_error.js"));
}

/// Annex B.2.4.1 permits recompilation of any branded receiver, even
/// from another realm. Both prototype and instance identity survive.
#[test]
fn annex_b_compile_across_realms() {
    check(include_str!(
        "realms_cases/annex_b_compile_across_realms.js"
    ));
}

/// The creation realm owns the iterator and its result wrappers. A
/// foreign species owns the matching arrays and their nested indices.
#[test]
fn species_matcher_in_foreign_realm() {
    check(include_str!(
        "realms_cases/species_matcher_in_foreign_realm.js"
    ));
}

/// A detached secondary setter can invoke primary guest code. Its
/// continuation still writes the secondary input. Wrong receivers fail
/// before conversion and produce errors in the accessor's realm.
#[test]
fn legacy_input_reentry() {
    check(include_str!("realms_cases/legacy_input_reentry.js"));
}

/// The owner of an exec function and the matcher must agree before
/// changing either realm's private slots.
#[test]
fn exec_tracks_only_the_current_owner() {
    check(include_str!(
        "realms_cases/exec_tracks_only_the_current_owner.js"
    ));
}

/// A foreign new target supplies the prototype. The instance still
/// belongs to the allocating realm and cannot update its captures.
#[test]
fn constructor_realm_and_instance_prototype() {
    check(include_str!(
        "realms_cases/constructor_realm_and_instance_prototype.js"
    ));
}

/// Foreign split and iterator species own their captures. Replacement
/// callbacks can match in either realm without losing those effects.
#[test]
fn foreign_species_and_nested_callbacks() {
    check(include_str!(
        "realms_cases/foreign_species_and_nested_callbacks.js"
    ));
}
