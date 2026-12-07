//! Shared locale-list services exercised through public bytecode and realms.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// List length is captured once. Each entry is read when reached and the
/// canonical spelling of an earlier entry survives later mutations.
#[test]
fn ordered_entries() {
    check(
        r"
        let s = '';
        const list = {
            get length() { s += 'L'; return {valueOf(){ s += 'v'; return 4 }} },
            get 0() {
                s += 'a';
                list[2] = 'IN';
                return { toString(){ s += 't'; return 'IW' } };
            },
            get 3() { s += 'd'; return 'id' }
        };
        Object.setPrototypeOf(list, {get 1(){ s += 'b'; return 'he' }});
        const a = Intl.getCanonicalLocales(list);
        s === 'Lvatbd' && a.join() === 'he,id' &&
            Intl.getCanonicalLocales().length === 0 &&
            Intl.getCanonicalLocales('EN-U-KN-TRUE')[0] === 'en-u-kn'
    ",
    );
}

/// No method rereads its input after obtaining the matcher. A regional
/// request retains canonical extensions and each result is a fresh array.
#[test]
fn supported_services() {
    check(
        r"
        const all = [Intl.Segmenter, Intl.DateTimeFormat, Intl.NumberFormat,
            Intl.Collator, Intl.PluralRules, Intl.DisplayNames, Intl.DurationFormat,
            Intl.ListFormat, Intl.RelativeTimeFormat];
        let count = 0;
        for (const service of all) {
            let reads = 0;
            const items = ['EN-gb-u-nu-arab', 'en-GB-u-nu-arab', 'zz-ZZ'];
            const opts = { get localeMatcher() {
                reads++;
                items[0] = 'invalid_tag';
                return {toString(){ reads++; return 'lookup' }};
            } };
            const subset = service.supportedLocalesOf.call(null, items, opts);
            if (reads === 2 && subset.length === 1 && subset[0] === 'en-GB-u-nu-arab'
                && service.supportedLocalesOf() !== subset) count++;
        }
        count === all.length
    ",
    );
}

/// Constructors and static methods agree on aliased requests. Finding a
/// match cannot suppress a later read or move it past the options.
#[test]
fn constructor_and_static_selection() {
    check(
        r"
        let count = 0;
        for (const C of [Intl.DateTimeFormat, Intl.NumberFormat, Intl.Segmenter]) {
            let trace = '', last = 'de-u-nu-arab';
            const tags = {
                length: 3, 0: 'qaa',
                get 1() {
                    trace += 'g';
                    return {toString() { trace += 't'; return 'DEU-u-nu-arab' }};
                },
                get 2() { trace += 'r'; return last }
            };
            const options = {get localeMatcher() { trace += 'm'; return 'lookup' }};
            const resolved = new C(tags, options).resolvedOptions();
            const subset = C.supportedLocalesOf(tags, options);
            const name = C === Intl.Segmenter ? 'de' : last;
            if (resolved.locale === name && subset.length === 1 && subset[0] === last) count++;
            last = 'invalid_tag';
            try { new C(tags, options) } catch (e) { if (e instanceof RangeError) count++ }
            try { C.supportedLocalesOf(tags, options) } catch (e) { if (e instanceof RangeError) count++ }
            if (trace === 'gtrmgtrmgtrgtr') count++;
        }
        count === 12
    ",
    );
}

/// Proxy presence tests precede reads and skip holes. Only the matcher is
/// read from options and every get receives its original proxy.
#[test]
fn observed_properties() {
    check(
        r"
        let order = '';
        const tags = new Proxy({length:3,0:'en',2:'en-us'}, {
            has(t,k){ order += 'h'+k; return k in t },
            get(t,k,r){ if (r !== tags) throw 7; order += 'g'+k; return t[k] }
        });
        const options = new Proxy({}, {
            get(t,k,r){ if (r !== options) throw 8; order += 'o'+k; return 'lookup' }
        });
        const locales = Intl.ListFormat.supportedLocalesOf(tags, options);
        locales.join() === 'en,en-US' && order === 'glengthh0g0h1h2g2olocaleMatcher'
    ",
    );
}

/// An initialized Locale bypasses user conversion. An object that converts
/// to a valid non-string primitive is interpreted using its string spelling.
#[test]
fn converted_elements() {
    check(
        r"
        const locale = new Intl.Locale('en-US');
        locale.toString = function(){ throw 9 };
        const tags = [locale, {toString(){return NaN}}, {toString(){return false}}, 'en-US'];
        Intl.getCanonicalLocales(locale)[0] === 'en-US' &&
            Intl.getCanonicalLocales(tags).join() === 'en-US,nan,false'
    ",
    );
}

/// Reject malformed or abrupt entries before reading options, even for a
/// language that the service would omit and for huge declared lengths.
#[test]
fn list_errors_first() {
    check(
        r"
        const f = Intl.ListFormat.supportedLocalesOf;
        const trap = {get localeMatcher(){ throw 7 }};
        let n = 0;
        try { f(['en','bad_tag'],trap) } catch(e) { if(e instanceof RangeError)n++ }
        try { f([undefined],trap) } catch(e) { if(e instanceof TypeError)n++ }
        try { f([{toString(){throw 21}}],trap) } catch(e) { if(e===21)n++ }
        try { f({length:9007199254740991,get 0(){throw 22}},trap) } catch(e) { if(e===22)n++ }
        try { f(['zz'],trap) } catch(e) { if(e===7)n++ }
        try { f([],null) } catch(e) { if(e instanceof TypeError)n++ }
        try { f([],{localeMatcher:Symbol()}) } catch(e) { if(e instanceof TypeError)n++ }
        try { f([],{localeMatcher:{toString(){}}}) } catch(e) { if(e instanceof RangeError)n++ }
        try { f([],{localeMatcher:12n}) } catch(e) { if(e instanceof RangeError)n++ }
        n === 9
    ",
    );
}

/// Absent options never read inherited keys. Primitive options are boxed
/// before inherited matcher access and preserve the getter receiver.
#[test]
fn option_wrapping() {
    check(
        r"
        let n = 0;
        Object.defineProperty(Object.prototype, 'localeMatcher', {
            get() { if (this.valueOf() === 42) n++; else throw 1; return 'best fit' }
        });
        const f = Intl.ListFormat.supportedLocalesOf;
        f('en')[0] === 'en' && f('en',42)[0] === 'en' && n === 1
    ",
    );
}

/// Each nested matcher keeps its staged tags on the guest stack. A finite
/// guest-frame limit stops the whole evaluation even inside a catch.
#[test]
fn nested_matchers() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = r"
            function f(n) {
                if(n===0)return true;
                const tags = n%2 ? 'en-Latn' : 'en-GB';
                const list = Intl.ListFormat.supportedLocalesOf(tags, {
                    get localeMatcher(){ return f(n-1) ? 'lookup' : 'invalid' }
                });
                return list.length === 1 && list[0] === tags;
            }
            let result = false;
            try { result = f(120) } catch(e) {}
            result
        ";
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(24));
            let limited = Realm::new(&Local, &policy);
            assert!(matches!(
                run(limited.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
