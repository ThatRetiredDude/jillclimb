//! List constructors and iteration through the public async API.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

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

/// Text and parts preserve UTF-16 elements, including empty strings.
/// The original iterable, property order and fresh record identities survive.
#[test]
fn list_elements() {
    check(
        r"
        const f = new Intl.ListFormat('en-US-u-ca-japanese');
        const a = ['\uD800', '', '🦆'];
        const p = f.formatToParts(a);
        const r = f.resolvedOptions();
        const pair = f.formatToParts(['', '']);
        Object.keys(r).join() === 'locale,type,style' &&
            r.locale === 'en-US' && r.type === 'conjunction' && r.style === 'long' &&
            r !== f.resolvedOptions() && p.length === 5 &&
            p[0].value === a[0] && p[2].type === 'element' && p[2].value === '' &&
            Object.keys(p[1]).join() === 'type,value' &&
            p[1].type === 'literal' && p[1].value === ', ' && p[3].value === ', and ' &&
            p[4].value === a[2] && p[0] !== f.formatToParts(a)[0] &&
            pair.length === 3 && pair[0] !== pair[2] &&
            f.format(a) === '\uD800, , and 🦆' && f.format() === '' &&
            f.formatToParts(undefined).length === 0 && f.formatToParts(['']).length === 1 &&
            f.format('x🦆') === 'x and 🦆'
    ",
    );
}

/// Locale accessors and conversions precede the ordered option reads.
/// The constructor honors its alternate target and the prototype fallback.
#[test]
fn construction_order() {
    check(
        r"
        let order = '';
        const locals = {
            get length() { order += 'L'; return 2 },
            get 0() { order += '0'; return { toString() { order += 'c'; return 'en' } } },
            get 1() { order += '1'; return 'fr' }
        };
        const options = {
            get localeMatcher() { order += 'm'; return 'lookup' },
            get type() { order += 't'; return { toString() { order += 'v'; return 'unit' } } },
            get style() { order += 's'; return 'narrow' }
        };
        const target = function(){}.bind(null);
        Object.defineProperty(target, 'prototype', {get() { order += 'p'; return 42 }});
        const f = Reflect.construct(Intl.ListFormat, [locals, options], target);
        order === 'pL0c1mtvs' && f.format(['a','b','c']) === 'a b c' &&
            Object.getPrototypeOf(f) === Intl.ListFormat.prototype
    ",
    );
}

/// Selection survives later mutations and retains no extension keys.
/// The static method preserves canonical request spellings and order.
#[test]
fn locale_selection() {
    check(
        r"
        let reads = '';
        const tags = ['zz', 'PT-pt-u-nu-arab', 'en'];
        Object.defineProperty(tags, '2', {get() { reads += '2'; tags[1] = 'de'; return 'ja' }});
        const f = new Intl.ListFormat(tags, {
            get localeMatcher() { reads += 'm'; return 'lookup' },
            get type() { reads += 't'; return 'unit' },
            get style() { reads += 's'; return 'narrow' }
        });
        const subset = Intl.ListFormat.supportedLocalesOf.call(null,
            ['zz','DE-de-u-nu-arab','zh-tw','de-DE-u-nu-arab','pt-PT']);
        let rejected = false;
        try { new Intl.ListFormat(['ja', 'bad_tag']) }
        catch (e) { rejected = e instanceof RangeError }
        rejected && reads === '2mts' && f.resolvedOptions().locale === 'pt-PT' &&
            f.format('abc') === 'a, b e c' && subset.join() === 'de-DE-u-nu-arab,zh-TW,pt-PT' &&
            new Intl.ListFormat('ja-JP').resolvedOptions().locale === 'ja' &&
            new Intl.ListFormat('zz').resolvedOptions().locale === 'en'
    ",
    );
}

/// Adjacent placeholders produce separate element records, including
/// empty strings and unpaired surrogates, without any literal part.
#[test]
fn adjacent_elements() {
    check(
        r"
        const f = new Intl.ListFormat('zh', { type: 'unit' });
        const items = ['\uDBFF', '', '\uDFFF'];
        const p = f.formatToParts(items);
        p.length === 3 && f.format(items) === '\uDBFF\uDFFF' &&
            p.every((part,i) => part.type === 'element' && part.value === items[i]) &&
            p[0] !== p[1] && p[1] !== p[2] &&
            new Intl.ListFormat('zh-TW', {type: 'unit'}).format('ab') === 'a b' &&
            new Intl.ListFormat('ja',{type:'disjunction'}).format('abc') === 'a、b、またはc'
    ",
    );
}

/// The final Spanish element controls only a pair or end literal.
/// Text and parts use the same context after iteration finishes.
#[test]
fn spanish_joiners() {
    check(
        r"
        const f = new Intl.ListFormat('es-ES');
        const u = new Intl.ListFormat('es', {type:'unit', style:'short'});
        const o = new Intl.ListFormat('es', {type:'disjunction'});
        const parts = f.formatToParts(['agua', 'hielo', 'Hijos']);
        f.resolvedOptions().locale === 'es' &&
            parts[1].value === ', ' && parts[3].value === ' e ' &&
            f.format(['sal', 'HIELO']) === 'sal y HIELO' &&
            f.format(['sal', 'hIa']) === 'sal y hIa' &&
            f.format(['tos', 'hi\uD800']) === 'tos e hi\uD800' &&
            f.format(['sal', '\uD869']) === 'sal y \uD869' &&
            u.format(['agua', 'Inés']) === 'agua e Inés' &&
            u.format(['agua', 'tos', 'Inés']) === 'agua, tos, Inés' &&
            o.format(['uno', 'Otros']) === 'uno u Otros' &&
            o.format(['ayer', 'Hoy']) === 'ayer u Hoy' &&
            o.format(['7', '8']) === '7 u 8' &&
            o.format(['10', '11']) === '10 u 11' &&
            o.format(['10', '11 mil']) === '10 u 11 mil' &&
            o.format(['10', '111']) === '10 o 111' &&
            o.format(['10', '11\uD800']) === '10 o 11\uD800'
    ",
    );
}

/// An object from a prototype trap survives revocation. A primitive
/// requires the original target's realm even through bound functions.
#[test]
fn revoked_constructor_target() {
    check(
        r"
        let log = '';
        const custom = {};
        const tag = { toString() { log += 't'; return 'en' } };
        const live = Proxy.revocable(function(){}, {
            get(base, key, receiver) {
                if (key !== 'prototype' || receiver !== live.proxy) throw 1;
                log += 'p';
                live.revoke();
                return custom;
            }
        });
        const C = Intl.ListFormat;
        const list = Reflect.construct(C, [[tag]], live.proxy);
        const inner = Proxy.revocable(function(){}, {});
        const bound = inner.proxy.bind(null).bind(null);
        Object.defineProperty(bound, 'prototype', {
            get() { log += 'b'; inner.revoke(); return null }
        });
        try { Reflect.construct(C, [[tag]], bound) }
        catch (e) { if (e instanceof TypeError) log += 'e' }
        log === 'ptbe' && Object.getPrototypeOf(list) === custom &&
            C.prototype.format.call(list, ['a','b']) === 'a and b'
    ",
    );
}

/// Brand, syntax and option errors precede later observable reads.
/// Conversion to undefined is distinct from an absent option.
#[test]
fn error_precedence() {
    check(
        r"
        let count = 0;
        const bad = { get type() { throw 1 }, get style() { throw 2 } };
        try { Intl.ListFormat('bad_tag', bad) } catch(e) { if (e instanceof TypeError) count++ }
        try { new Intl.ListFormat(['en','bad_tag'], bad) } catch(e) { if (e instanceof RangeError) count++ }
        try { new Intl.ListFormat('en', 3) } catch(e) { if (e instanceof TypeError) count++ }
        try { new Intl.ListFormat('en', bad) } catch(e) { if (e === 1) count++ }
        try { new Intl.ListFormat('en', { style: Symbol() }) } catch(e) { if (e instanceof TypeError) count++ }
        try { new Intl.ListFormat('en', { type: { toString() {} } }) } catch(e) { if (e instanceof RangeError) count++ }
        const fake = Object.create(Intl.ListFormat.prototype);
        const items = { get [Symbol.iterator]() { throw 3 } };
        try { fake.format(items) } catch(e) { if (e instanceof TypeError) count++ }
        try { fake.formatToParts(items) } catch(e) { if (e instanceof TypeError) count++ }
        try { fake.resolvedOptions() } catch(e) { if (e instanceof TypeError) count++ }
        count === 9
    ",
    );
}

/// Iterator errors propagate directly. A non-string element closes once,
/// without coercing it, and preserves the original type error over cleanup.
#[test]
fn close_and_throw() {
    check(
        r"
        const f = new Intl.ListFormat();
        let count = 0;
        let closed = 0;
        let converted = false;
        const arg = { toString() { converted = true; return 'oops' } };
        const xs = {
            [Symbol.iterator]() { return this },
            next() { return { value: arg } },
            return() { closed++; throw 42 }
        };
        try { f.format(xs) } catch(e) { if (e instanceof TypeError) count++ }
        xs.next = function() { return { get value() { throw 9 } } };
        try { f.formatToParts(xs) } catch(e) { if (e === 9) count++ }
        xs.next = function() { return { get done() { throw 10 } } };
        try { f.format(xs) } catch(e) { if (e === 10) count++ }
        xs.next = function() { throw 11 };
        try { f.format(xs) } catch(e) { if (e === 11) count++ }
        try { f.format(null) } catch(e) { if (e instanceof TypeError) count++ }
        count === 5 && closed === 1 && !converted && f.format(['ok']) === 'ok'
    ",
    );
}

/// Calls to next can nest hundreds of formatter frames on a small native
/// stack. An active frame limit remains terminal inside a guest catch.
#[test]
fn nested_lists() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = r"
                const f = new Intl.ListFormat();
                function recurse(n) {
                    if (n === 0) return 'ok';
                    let done = false;
                    const xs = {
                        [Symbol.iterator]() { return this },
                        next() {
                            if (done) return {done:true};
                            done = true;
                            return {value: recurse(n-1)};
                        }
                    };
                    return f.format(xs);
                }
                let result;
                try { result = recurse(120) } catch (e) { result = 'caught' }
                result === 'ok';
            ";
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(30));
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

/// Reusable code observes the same format, aliases and budget after
/// restoring a formatter and its results through both example encodings.
#[test]
fn restore_and_reuse() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        "const f = new Intl.ListFormat('zz', {type:'disjunction',style:'short'}); const a = f;\
         const items = ['x', 'y', 'z']; const p = a.formatToParts(items);\
         const named = new Intl.ListFormat('zh-TW-u-ca-roc', {style:'narrow'}); const b = named;",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        "f === a && a.format(items) === 'x, y, or z' && p[3].value === ', or ' &&\
         f.resolvedOptions().style === 'short' && named === b && b.format(items) === 'x、y和z' &&\
         named.format('xy') === 'x、y' && b.resolvedOptions().locale === 'zh-TW'",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&setup)).unwrap();
        let mut saved = Output::new(encoding);
        let checkpoint = original.snapshot(&mut saved).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut saved.input(),
        ))
        .unwrap();
        let mut images = Vec::new();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            let mut after = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut after).unwrap();
            images.push((after, checkpoint));
        }
        assert_eq!(images[0].0.bytes(), images[1].0.bytes());
        for &resource in Resource::ALL {
            assert_eq!(
                images[0].1.budget().used(resource),
                images[1].1.budget().used(resource)
            );
        }
    }
}
