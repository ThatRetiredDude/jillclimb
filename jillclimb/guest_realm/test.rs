//! Host-requested additional globals and cross-realm execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::TryReserveError;

use host::{Local, run};
use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, Policy, Realm, RealmSetup, Value, compile,
};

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
    children: Cell<bool>,
    scripts: Cell<bool>,
}

impl Services {
    fn enabled() -> Self {
        Self {
            children: Cell::new(true),
            scripts: Cell::new(true),
        }
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }

    fn allow_secondary_realms(&self) -> bool {
        self.children.get()
    }

    fn allow_string_compilation(&self) -> bool {
        self.scripts.get()
    }
}

host::implement_storage!(Services);

impl ExtensionHost for Services {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        Ok(match service.index() {
            0 => Some(HostResult::CreateRealm(&GROUP)),
            1 => match call.arguments().first() {
                Some(Value::String(source)) => Some(HostResult::EvaluateScript(*source)),
                _ => Some(HostResult::Error(ErrorKind::Type)),
            },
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
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program))
}

fn check(realm: &Realm<'_, Services>, source: &str) {
    assert_eq!(
        execute(realm, source).unwrap(),
        Value::Boolean(true),
        "{source}"
    );
}

/// Host-requested creation and string compilation require independent
/// grants. Revocation prevents new globals without changing existing ones.
#[test]
fn explicit_authority() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = fresh(&host, &policy);
        assert!(matches!(
            execute(&realm, "try { child() } catch (e) { 17 }"),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
        host.children.set(true);
        for source in [
            "child().exec('1')",
            "child().global.eval('1')",
            "child().global.Function('return 1')",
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
        check(
            &realm,
            "var r = child(); typeof r.global.child === 'undefined'",
        );
        host.children.set(false);
        check(&realm, "r.global !== globalThis && r.global.context === r");
        assert!(matches!(
            execute(&realm, "r.child()"),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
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
            "let n = 1; var r = child(), g = r.global; g !== globalThis && g.globalThis === g && g.Object !== Object",
            "g.Symbol.iterator === Symbol.iterator && g.Symbol.for('a') === Symbol.for('a')",
            "r.exec('let n = 2; var m = 3;'); typeof m === 'undefined' && g.m === 3 && n === 1",
            "g.eval('n += m') === 5 && g.Function('return n')() === 5 && n === 1",
            r#"var f = r.exec('(function(k){ return [n,k(),eval("n")]; })'); var a = f(() => n); a[0] === 5 && a[1] === 1 && a[2] === 5 && Object.getPrototypeOf(a) === g.Array.prototype"#,
            "r.exec('Object.prototype.test = 1'); !('test' in {}) && 'test' in g",
            "var third = r.child(); third.exec('typeof n') === 'undefined' && third.global.Object !== g.Object && third.global.Object !== Object",
            "n === 1 && r.exec('n') === 5 && this === globalThis",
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
        "var r = child(), g = r.global; g.TypeError !== TypeError",
    );
    for expression in [
        "r.exec()",
        "g.Object.getPrototypeOf(null)",
        "r.exec('null.x')",
    ] {
        check(
            &realm,
            &format!(
                "var caught = false; try {{ {expression}; }} catch (e) {{ caught = e instanceof g.TypeError && !(e instanceof TypeError); }} caught"
            ),
        );
    }
    let Value::Object(id) =
        execute(&realm, "r.exec('(function(){ throw new TypeError() })')").unwrap()
    else {
        panic!("missing foreign function")
    };
    let Err(ExecutionError::Exception(thrown)) = run(realm.call(id, Value::Undefined, &[])) else {
        panic!("missing foreign throw")
    };
    assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    check(&realm, "globalThis !== g && r.global === g");
}
