//! Host-requested additional globals and cross-realm execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostDispatch, HostResult, Policy, Realm, RealmSetup, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};

macro_rules! storage {
    (EnvironmentBuffer, environment_buffer, $element:ty) => {
        type EnvironmentBuffer = ScopeSlots;

        async fn environment_buffer(&self, count: usize) -> Result<ScopeSlots, Self::Error> {
            // Capacity checks run before the next authorization. Revoke
            // on a write to the admitted buffer, never on these first views.
            if let Some(grant) = &self.children.revoke {
                let mut grant = grant.lock().unwrap();
                if matches!(*grant, Grant::Observed) {
                    *grant = Grant::Reserved;
                }
            }
            Ok(ScopeSlots {
                rows: jillclimb_host::storage(count)?,
                revoke: self.children.revoke.clone(),
            })
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

const INITIALIZER: ExtensionId = ExtensionId::new(2);
const CREATE: HostBinding = HostBinding::Function {
    arity: 0,
    service: ExtensionId::new(0),
};
const GROUP: RealmSetup = RealmSetup::new(
    Some("context"),
    &[
        ("global", HostBinding::Global),
        (
            "exec",
            HostBinding::Function {
                arity: 1,
                service: ExtensionId::new(1),
            },
        ),
        ("child", CREATE),
    ],
);

#[derive(Default)]
struct Services {
    children: Children,
    scripts: AtomicBool,
    imports: jillclimb_host::Imports,
}

impl Services {
    fn enabled() -> Self {
        Self {
            children: Children {
                enabled: AtomicBool::new(true),
                revoke: None,
            },
            scripts: AtomicBool::new(true),
            imports: jillclimb_host::Imports::new(false),
        }
    }
}

impl jillclimb::StringCompilationHost for Services {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(self.scripts.load(Relaxed))
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb::SecondaryRealmHost for Services {
    type Realms = Children;

    fn secondary_realms(&self) -> &Children {
        &self.children
    }
}

#[derive(Default)]
struct Children {
    enabled: AtomicBool,
    revoke: Option<Arc<Mutex<Grant>>>,
}

impl jillclimb::SecondaryRealmPermission for Children {
    fn granted(&self) -> bool {
        if let Some(grant) = &self.revoke {
            let mut grant = grant.lock().unwrap();
            match *grant {
                Grant::Reserved => *grant = Grant::Observed,
                Grant::Denied => return false,
                Grant::Observed => {}
            }
        }
        self.enabled.load(Relaxed)
    }
}

#[derive(Clone, Copy)]
enum Grant {
    Reserved,
    Observed,
    Denied,
}

struct ScopeSlots {
    rows: Vec<jillclimb::EnvironmentSlot>,
    revoke: Option<Arc<Mutex<Grant>>>,
}

impl AsRef<[jillclimb::EnvironmentSlot]> for ScopeSlots {
    fn as_ref(&self) -> &[jillclimb::EnvironmentSlot] {
        &self.rows
    }
}

impl AsMut<[jillclimb::EnvironmentSlot]> for ScopeSlots {
    fn as_mut(&mut self) -> &mut [jillclimb::EnvironmentSlot] {
        if let Some(grant) = &self.revoke {
            let mut grant = grant.lock().unwrap();
            if matches!(*grant, Grant::Observed) {
                *grant = Grant::Denied;
            }
        }
        &mut self.rows
    }
}

impl jillclimb::ImportHost for Services {
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
        &self.imports
    }
}

jillclimb_host::implement_storage!(Services => storage; imports, realms, scripts);

impl ExtensionHost for Services {
    fn native_service(&self, service: ExtensionId) -> bool {
        service == INITIALIZER
    }

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (_, service, call) = request.into_parts();
        Ok(match service.index() {
            0 => Some(HostResult::CreateRealm(&GROUP)),
            1 => Some(call.evaluate_script()),
            _ if service == INITIALIZER => {
                let mut call = call.native().unwrap();
                let api = call.record(&[]).await.unwrap();
                Some(call.finish(jillclimb::NativeResult::Return(Value::Object(api))))
            }
            _ => None,
        })
    }
}

fn fresh<'a>(host: &'a Services, policy: &Policy) -> Realm<'a, Services> {
    let realm = Realm::new(host, policy);
    run(realm.install(None, "child", CREATE)).unwrap();
    realm
}

fn execute(
    realm: &Realm<'_, Services>,
    source: &str,
) -> Result<Value, ExecutionError<TryReserveError>> {
    execute_value(realm, source).map(ValueHandle::raw)
}

fn execute_value(
    realm: &Realm<'_, Services>,
    source: &str,
) -> Result<ValueHandle, ExecutionError<TryReserveError>> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute_value(&program))
}

fn check(realm: &Realm<'_, Services>, source: &str) {
    assert_eq!(
        execute(realm, source).unwrap(),
        Value::Boolean(true),
        "{source}"
    );
}

/// A second global has its own standard intrinsics, with the same
/// surface as the primary global under either resource policy.
#[test]
fn standard_globals_in_both_realms() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        check(
            &realm,
            include_str!("cases/standard_globals_in_both_realms.js"),
        );
    }
}

/// A dynamic function keeps the constructor's global but falls back to
/// the new target's prototype even after a proxy trap returns a primitive.
#[test]
fn dynamic_function_realms() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        check(&realm, include_str!("cases/dynamic_function_realms.js"));
    }
}

/// A built-in generator yields in its creator's realm and finishes in
/// the borrowed next method's realm. Array iterators use next throughout.
#[test]
fn borrowed_iterator_next() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        check(&realm, include_str!("cases/borrowed_iterator_next.js"));
    }
}

/// Helper bodies retain their realm across callbacks and scratch growth.
/// Closing before the first yield runs in the borrowed method's realm.
#[test]
fn borrowed_iterator_helpers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        check(&realm, include_str!("cases/borrowed_iterator_helpers.js"));
    }
}

/// Host-requested creation and string compilation require independent
/// grants. Revocation prevents new globals without changing existing ones.
#[test]
fn explicit_authority() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = fresh(&host, &policy);
        assert!(matches!(
            execute(&realm, include_str!("cases/explicit_authority.js")),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
        host.children.enabled.store(true, Relaxed);
        for source in [
            include_str!("cases/explicit_authority_2.js"),
            include_str!("cases/explicit_authority_3.js"),
            include_str!("cases/explicit_authority_4.js"),
        ] {
            let realm = fresh(&host, &policy);
            assert!(
                matches!(
                    execute(&realm, source),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::StringCompilation
                    )))
                ),
                "{source}"
            );
        }
        let realm = fresh(&host, &policy);
        check(&realm, include_str!("cases/explicit_authority_5.js"));
        host.children.enabled.store(false, Relaxed);
        check(&realm, include_str!("cases/explicit_authority_6.js"));
        assert!(matches!(
            execute(&realm, include_str!("cases/explicit_authority_7.js")),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
    }
}

/// A fresh grant is required after staging the scope in host storage.
/// Guest exception handlers cannot override revocation at publication.
#[test]
fn revocation_on_the_final_environment_view() {
    for policy in [Policy::default(), Policy::permissive()] {
        let grant = Arc::new(Mutex::new(Grant::Reserved));
        let mut host = Services::enabled();
        host.children.revoke = Some(Arc::clone(&grant));
        let realm = fresh(&host, &policy);
        assert!(matches!(
            execute(
                &realm,
                include_str!("cases/revocation_on_the_final_environment_view.js")
            ),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
        assert!(matches!(*grant.lock().unwrap(), Grant::Denied));
    }
}

/// Each Intl object owns a fresh fallback symbol. Guest proxy calls
/// cannot switch the constructor's realm. The first accessor to create a
/// bound function supplies its prototype even for a foreign formatter.
#[test]
fn legacy_formatters() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.children.enabled.store(true, Relaxed);
        let realm = fresh(&host, &policy);
        check(&realm, include_str!("cases/legacy_formatters.js"));
    }
}

/// Foreign eval, host scripts and function constructors see the correct
/// global lexical environment. Each caller resumes with its own intrinsics.
#[test]
fn crossed_global_scopes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        for source in [
            include_str!("cases/crossed_global_scopes.js"),
            include_str!("cases/crossed_global_scopes_2.js"),
            include_str!("cases/crossed_global_scopes_3.js"),
            include_str!("cases/crossed_global_scopes_4.js"),
            include_str!("cases/crossed_global_scopes_5.js"),
            include_str!("cases/crossed_global_scopes_6.js"),
            include_str!("cases/crossed_global_scopes_7.js"),
            include_str!("cases/crossed_global_scopes_8.js"),
        ] {
            check(&realm, source);
        }
    }
}

/// Thrown values keep their original realm and brand. A completed host
/// call into a foreign function must leave the primary global selected.
#[test]
fn crossed_throws_and_host_calls() {
    let host = Services::enabled();
    let realm = fresh(&host, &Policy::default());
    check(
        &realm,
        include_str!("cases/crossed_throws_and_host_calls.js"),
    );
    for expression in [
        include_str!("cases/crossed_throws_and_host_calls_2.js"),
        include_str!("cases/crossed_throws_and_host_calls_3.js"),
        include_str!("cases/crossed_throws_and_host_calls_4.js"),
    ] {
        check(
            &realm,
            &format!(
                include_str!("cases/crossed_throws_and_host_calls.js.in"),
                expression = expression
            ),
        );
    }
    let Some(id) = execute_value(
        &realm,
        include_str!("cases/crossed_throws_and_host_calls_5.js"),
    )
    .unwrap()
    .object() else {
        panic!("missing foreign function")
    };
    let Err(ExecutionError::Exception(thrown)) = run(realm.call(id, ValueHandle::Undefined, &[]))
    else {
        panic!("missing foreign throw")
    };
    assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    check(
        &realm,
        include_str!("cases/crossed_throws_and_host_calls_6.js"),
    );
}

/// A Proxy forwards in the current execution context. All thirteen Reflect
/// methods report invalid traps and revocation in the calling intrinsic's
/// realm while preserving an exception from a trap getter.
#[test]
fn proxy_errors_in_the_calling_realm() {
    let host = Services::default();
    host.children.enabled.store(true, Relaxed);
    let realm = fresh(&host, &Policy::default());
    check(
        &realm,
        include_str!("cases/proxy_errors_in_the_calling_realm.js"),
    );
}

/// Proxy trap arguments and Reflect results use the active realm's
/// intrinsics, even when the handler and target come from another realm.
#[test]
fn proxy_container_prototypes() {
    let host = Services::default();
    host.children.enabled.store(true, Relaxed);
    let realm = fresh(&host, &Policy::default());
    check(&realm, include_str!("cases/proxy_container_prototypes.js"));
}

/// Prototype fallback follows the bound target through a Proxy. Child
/// realms have distinct constructors and share brands and registered symbols.
#[test]
fn wrapped_constructor_realm_and_brands() {
    let host = Services::default();
    host.children.enabled.store(true, Relaxed);
    let realm = fresh(&host, &Policy::default());
    check(
        &realm,
        include_str!("cases/wrapped_constructor_realm_and_brands.js"),
    );
}

/// The primary import grant follows the initiating realm even when a
/// specifier's conversion runs in a different realm.
#[test]
fn import_grant_stays_in_the_primary_realm() {
    let host = Services {
        imports: jillclimb_host::Imports::new(true),
        ..Services::enabled()
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let primary = fresh(&host, &policy);
        let source = include_str!("cases/import_grant_stays_in_the_primary_realm.js");
        let ValueHandle::Object(promise) = execute_value(&primary, source).unwrap() else {
            panic!("missing import promise");
        };
        assert_eq!(primary.promise_result(promise).unwrap(), None);
        assert_eq!(
            primary
                .pending_module(|request| {
                    assert_eq!(request.referrer().source(), Some(source));
                    request.specifier().iter().copied().eq("dep".encode_utf16())
                })
                .unwrap(),
            Some(true)
        );

        for source in [
            include_str!("cases/import_grant_stays_in_the_primary_realm_2.js"),
            include_str!("cases/import_grant_stays_in_the_primary_realm_3.js"),
            // This eval inherits the primary source, but the child owns the
            // closure. Resolving its argument in the primary grants nothing.
            include_str!("cases/import_grant_stays_in_the_primary_realm_4.js"),
        ] {
            let realm = fresh(&host, &policy);
            assert!(matches!(
                execute(&realm, source),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
        }
    }
}

/// Failure to own the revocation grant must precede publishing the extension.
#[test]
fn an_exhausted_root_table_cannot_install_a_namespace() {
    #[derive(Default)]
    struct Exhausted {
        atoms: std::collections::VecDeque<jillclimb::Atom>,
        next_id: bool,
    }

    impl jillclimb::SnapshotWriter for Exhausted {
        type Error = core::convert::Infallible;

        const STRUCTURE: Option<jillclimb::SnapshotStructureCallback<Self, Self::Error>> =
            Some(|out, field| {
                out.next_id = matches!(field, jillclimb::SnapshotStructure::Field("next_id", _));
                Ok(())
            });

        fn write(&mut self, atom: jillclimb::Atom) -> Result<(), Self::Error> {
            self.atoms.push_back(if self.next_id {
                jillclimb::Atom::U64(u64::MAX)
            } else {
                atom
            });
            Ok(())
        }
    }

    impl jillclimb::SnapshotReader for Exhausted {
        type Error = core::convert::Infallible;

        fn read(&mut self) -> Result<Option<jillclimb::Atom>, Self::Error> {
            Ok(self.atoms.pop_front())
        }
    }

    let policy = Policy::permissive();
    let host = Services::enabled();
    let mut image = Exhausted::default();
    let original = Realm::new(&host, &policy);
    let checkpoint = original.snapshot(&mut image).unwrap();
    let realm = run(Realm::restore(&host, &policy, &checkpoint, &mut image)).unwrap();
    let binding = HostBinding::Function {
        arity: 1,
        service: INITIALIZER,
    };
    let installed = include_str!("cases/installed_extension.js");
    let _grant = run(original.install_extension("testExtension", binding)).unwrap();
    check(&original, installed);
    for _ in 0..2 {
        let result = run(realm.install_extension("testExtension", binding));
        assert!(matches!(
            result,
            Err(ExecutionError::Fault(Fault::Overflow))
        ));
        assert_eq!(execute(&realm, installed).unwrap(), Value::Boolean(false));
    }
    assert_eq!(
        run(realm.parse_json(b"false")).unwrap().raw(),
        Value::Boolean(false)
    );
}
