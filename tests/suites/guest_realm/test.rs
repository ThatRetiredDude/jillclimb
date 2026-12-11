//! Host-requested additional globals and cross-realm execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, Policy, Realm, RealmSetup, Value, compile,
};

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

impl jillclimb_interpreter::StringCompilationHost for Services {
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

impl jillclimb_interpreter::SecondaryRealmHost for Services {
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

impl jillclimb_interpreter::SecondaryRealmPermission for Children {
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
    rows: Vec<jillclimb_interpreter::EnvironmentSlot>,
    revoke: Option<Arc<Mutex<Grant>>>,
}

impl AsRef<[jillclimb_interpreter::EnvironmentSlot]> for ScopeSlots {
    fn as_ref(&self) -> &[jillclimb_interpreter::EnvironmentSlot] {
        &self.rows
    }
}

impl AsMut<[jillclimb_interpreter::EnvironmentSlot]> for ScopeSlots {
    fn as_mut(&mut self) -> &mut [jillclimb_interpreter::EnvironmentSlot] {
        if let Some(grant) = &self.revoke {
            let mut grant = grant.lock().unwrap();
            if matches!(*grant, Grant::Observed) {
                *grant = Grant::Denied;
            }
        }
        &mut self.rows
    }
}

impl jillclimb_interpreter::ImportHost for Services {
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
        &self.imports
    }
}

jillclimb_host::implement_storage!(Services => storage; imports, realms, scripts);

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

/// A second global has its own standard intrinsics, with the same
/// surface as the primary global under either resource policy.
#[test]
fn standard_globals_in_both_realms() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        check(
            &realm,
            r#"
            const g = child().global;
            function standard(r) {
                return !("ShadowRealm" in r) &&
                    !("allKeyed" in r.Promise) && !("allSettledKeyed" in r.Promise) &&
                    typeof r.Promise.all === 'function' &&
                    typeof r.Promise.allSettled === 'function';
            }
            g.Promise !== Promise && standard(g) && standard(globalThis)
            "#,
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
        check(
            &realm,
            r#"
            const a = child().global, b = child().global;
            let reads = 0;
            const target = new Proxy(b.Function(), {
                get(o, key) { if (key === "prototype") reads++; return null; }
            });
            const f = Reflect.construct(a.Function, ["return globalThis"], target);
            reads === 1 && f() === a &&
                Object.getPrototypeOf(f) === b.Function.prototype &&
                Object.getPrototypeOf(f.prototype) === a.Object.prototype
            "#,
        );
    }
}

/// A built-in generator yields in its creator's realm and finishes in
/// the borrowed next method's realm. Array iterators use next throughout.
#[test]
fn borrowed_iterator_next() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        check(
            &realm,
            r#"
                const g = child().global, h = child().global;
                function verify(it, next, creator, pair) {
                    Object.setPrototypeOf(it, null);
                    const first = next.call(it);
                    const last = next.call(it);
                    const again = next.call(it);
                    return !first.done && last.done && again.done &&
                        Object.getPrototypeOf(first) === creator.Object.prototype &&
                        (!pair || Object.getPrototypeOf(first.value) === creator.Array.prototype) &&
                        Object.getPrototypeOf(last) === h.Object.prototype &&
                        Object.getPrototypeOf(again) === h.Object.prototype;
                }
                verify(g.Map.prototype.entries.call(new Map([[1, 2]])), new h.Map().entries().next, g, true) &&
                verify(g.Set.prototype.entries.call(new Set([3])), new h.Set().entries().next, g, true) &&
                verify(g.String.prototype[Symbol.iterator].call('x'),
                       h.String.prototype[Symbol.iterator].call('').next, g, false) &&
                verify(g.Array.prototype.entries.call([4]), new h.Array().entries().next, h, true)
            "#,
        );
    }
}

/// Helper bodies retain their realm across callbacks and scratch growth.
/// Closing before the first yield runs in the borrowed method's realm.
#[test]
fn borrowed_iterator_helpers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::enabled();
        let realm = fresh(&host, &policy);
        check(
            &realm,
            r#"
                const g = child().global, h = child().global;
                const methods = h.Iterator.prototype.map.call([].values(), x => x);
                function verify(make, row) {
                    const it = make([1].values());
                    Object.setPrototypeOf(it, null);
                    const item = methods.next.call(it);
                    const end = methods.next.call(it);
                    if (item.done || !end.done ||
                        Object.getPrototypeOf(item) !== g.Object.prototype ||
                        Object.getPrototypeOf(end) !== h.Object.prototype ||
                        (row && Object.getPrototypeOf(item.value) !== g.Array.prototype))
                        return false;
                    for (const started of [false, true]) {
                        const src = {next() {return {value: 2}}, return() {return null}};
                        const active = make(src);
                        if (started) methods.next.call(active);
                        try {
                            methods.return.call(active);
                            return false;
                        } catch (e) {
                            if (Object.getPrototypeOf(e) !== (started ? g : h).TypeError.prototype)
                                return false;
                        }
                        if (!methods.next.call(active).done) return false;
                    }
                    return true;
                }
                verify(src => g.Iterator.prototype.map.call(src, x => x), false) &&
                verify(src => g.Iterator.zip([src]), true) &&
                verify(src => g.Iterator.prototype.chunks.call(src, 1), true)
            "#,
        );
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
            execute(&realm, "try { child() } catch (e) { 17 }"),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
        host.children.enabled.store(true, Relaxed);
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
        host.children.enabled.store(false, Relaxed);
        check(&realm, "r.global !== globalThis && r.global.context === r");
        assert!(matches!(
            execute(&realm, "r.child()"),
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
            execute(&realm, "try { child() } catch(e) { 42 }"),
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
        check(
            &realm,
            r"
            var g=child().global;
            var D=Intl.DateTimeFormat, F=g.Intl.DateTimeFormat, G=g.Intl.NumberFormat;
            var local=Object.create(D.prototype), foreign=Object.create(F.prototype);
            var other=Object.create(G.prototype), own=Object.getOwnPropertySymbols;
            var p=D.call(local,'en',{year:'numeric'});
            var n=G.call(other,'en',{ maximumFractionDigits: 0 });
            var primaryKey=own(p)[0], remoteKey=own(n)[0], log='';
            var obj=new Proxy(foreign,{
                getPrototypeOf(t){log+='p';return F.prototype;},
                defineProperty(t,k,d){
                    log+='d';
                    if(k!==remoteKey || Object.getPrototypeOf(d.value)!==F.prototype) throw 1;
                    return Reflect.defineProperty(t,k,d);
                },
                get(t,k,r){log+='g'; return Reflect.get(t,k,r);}
            });
            var q=F.call(obj,'en',{get year(){log+='y'; return 'numeric';}});
            var resolved=F.prototype.resolvedOptions.call(q);
            var localGet=Object.getOwnPropertyDescriptor(D.prototype,'format').get;
            var foreignGet=Object.getOwnPropertyDescriptor(F.prototype,'format').get;
            var first=localGet.call(foreign[remoteKey]), second=foreignGet.call(p[primaryKey]);
            var decoy=Object.create(F.prototype), err;
            Object.defineProperty(decoy,primaryKey,{value:p[primaryKey]});
            try { F.prototype.resolvedOptions.call(decoy); } catch (e) { err=e; }
            p===local && q===obj && n===other && primaryKey!==remoteKey &&
                primaryKey.description===remoteKey.description && own(foreign)[0]===remoteKey &&
                log==='ypdpg' && resolved.year==='numeric' && Object.getPrototypeOf(resolved)===g.Object.prototype &&
                Object.getPrototypeOf(first)===Function.prototype && first===foreignGet.call(q) &&
                Object.getPrototypeOf(second)===g.Function.prototype && second===p.format &&
                first(0)==='1970' && second(0)==='1970' && n.format(3)==='3' &&
                err instanceof g.TypeError && !(err instanceof TypeError);
        ",
        );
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
        r"
        let g = child().global;
        function operations(realm) {
            const R = realm.Reflect;
            const cases = [
                ['apply', [null, []]], ['construct', [[]]], ['get', ['name']],
                ['set', ['x', 17]], ['has', ['x']], ['deleteProperty', ['x']],
                ['defineProperty', ['x', {value: 17}]], ['getOwnPropertyDescriptor', ['name']],
                ['getPrototypeOf', []], ['setPrototypeOf', [null]], ['isExtensible', []],
                ['preventExtensions', []], ['ownKeys', []]
            ];
            for (const [key, args] of cases) {
                let hits = 0, handler = {};
                Object.defineProperty(handler, key, {get() {
                    hits++;
                    if (hits === 1) return R[key];
                    if (hits === 2) throw g;
                    return true;
                }});
                const pair = g.Proxy.revocable(function(){}, handler);
                const invoke = () => R[key](pair.proxy, ...args);
                const caught = () => { try { invoke() } catch (e) { return e } };
                invoke();
                if (caught() !== g || !(caught() instanceof realm.TypeError)) return false;
                pair.revoke();
                if (!(caught() instanceof realm.TypeError) || hits !== 3) return false;
            }
            return true;
        }
        g.TypeError !== TypeError && operations(globalThis) && operations(g)
        ",
    );
}

/// Proxy trap arguments and Reflect results use the active realm's
/// intrinsics, even when the handler and target come from another realm.
#[test]
fn proxy_container_prototypes() {
    let host = Services::default();
    host.children.enabled.store(true, Relaxed);
    let realm = fresh(&host, &Policy::default());
    check(
        &realm,
        r"
        let g = child().global, descriptor;
        const handler = {
            apply(t, v, args) { return args },
            construct(t, args) { return args },
            defineProperty(t, k, d) {
                descriptor = d;
                return Reflect.defineProperty(t, k, d)
            }
        };
        const pair = g.Proxy.revocable(function(){}, handler), p = pair.proxy;
        const proto = Object.getPrototypeOf;
        function verify(realm) {
            const R = realm.Reflect, array = realm.Array.prototype, object = realm.Object.prototype;
            const args = R.apply(p, null, [17]), ctorArgs = R.construct(p, [18]);
            const key = realm.Symbol();
            R.defineProperty(p, key, {value: 19});
            const read = R.getOwnPropertyDescriptor(p, key), keys = R.ownKeys(p);
            return proto(args) === array && args[0] === 17 &&
                proto(ctorArgs) === array && ctorArgs[0] === 18 &&
                proto(descriptor) === object && descriptor.value === 19 &&
                proto(read) === object && read !== descriptor && read.value === 19 &&
                proto(keys) === array && keys[keys.length - 1] === key;
        }
        g.Array !== Array && g.Object !== Object && proto(pair) === g.Object.prototype &&
        proto(pair.revoke) === g.Function.prototype && verify(g) && verify(globalThis)
        ",
    );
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
        r"
        let g = child().global;
        const target = new Proxy(g.Boolean.bind(null), {get() { return null }});
        const box = Reflect.construct(Boolean, [17], target), key = Symbol.for('shared');
        Object.getPrototypeOf(box) === g.Boolean.prototype && g.Boolean !== Boolean &&
        Boolean.prototype.valueOf.call(box) && g.Boolean.prototype.valueOf.call(new Boolean(1)) &&
        g.Symbol !== Symbol && g.Symbol('shared') !== key && g.Symbol.for('shared') === key &&
        g.Symbol.keyFor(key) === 'shared' && typeof key === 'symbol' &&
        typeof Symbol.toPrimitive === 'symbol' && g.Symbol.toPrimitive === Symbol.toPrimitive
        ",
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
        let source = r#"const other=child(); import(other.exec("({toString(){return 'dep'}})"))"#;
        let Value::Object(promise) = execute(&primary, source).unwrap() else {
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
            r#"try { child().exec("import('dep')") } catch (e) { 42 }"#,
            r#"const load=child().exec("name => import(name)");
               try { load({toString(){return 'dep'}}) } catch (e) { 42 }"#,
            // This eval inherits the primary source, but the child owns the
            // closure. Resolving its argument in the primary grants nothing.
            r#"const load=child().global.eval("name => import(name)");
               try { load({toString(){return 'dep'}}) } catch (e) { 42 }"#,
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
