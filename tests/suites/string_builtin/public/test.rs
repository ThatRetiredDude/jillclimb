//! String operations through the public compilation and execution interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Fresh realms reuse immutable bytecode after source disposal. Unpaired
/// surrogates survive replacement, splitting, locale casing and normalization.
#[test]
fn text_across_realms() {
    let policy = Policy::default();
    let source = String::from(
        r#"
        const s = String.fromCodePoint(0x1f600, 0xd800);
        const text = String.raw({raw: [s, "Iö"]}, "\0");
        const parts = text.replaceAll("\0", ":").split(":");
        parts[0].concat(parts[1].toLocaleLowerCase("tr").normalize("NFD"))
    "#,
    );
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::String(id) = run(realm.execute(&program)).unwrap() else {
            panic!()
        };
        realm
            .with_string(id, |units| {
                assert_eq!(units, [0xd83d, 0xde00, 0xd800, 0x131, 0x6f, 0x308]);
            })
            .unwrap();
    }
}

/// Accumulating 48 newly generated, distinct chunks fits the default fuel
/// limit and preserves each UTF-16 boundary and the saved intermediate value.
#[test]
fn accumulate_supplementary_chunks() {
    check(
        r"
        let parts = 48, text = '', halfway, valid = false;
        try {
            for (let i = 0; i < parts; ++i) {
                text += String.fromCodePoint(65536 + i).repeat(1024);
                if (i + 1 === parts / 2) halfway = text;
            }
            valid = text.length === parts * 2048 && halfway.length === parts * 1024
                && halfway.codePointAt(halfway.length - 2) === 65535 + parts / 2;
            for (let i = 0; i < parts && valid; ++i) {
                valid = text.codePointAt(i * 2048) === 65536 + i
                    && text.codePointAt((i + 1) * 2048 - 2) === 65536 + i;
            }
        } catch { valid = false; }
        valid
    ",
    );
}

/// Indexed strings expose code units, while their iterators return each
/// encoded code point and remain exhausted on subsequent calls.
#[test]
fn iteration_and_indexing() {
    let source = r#"
        const s = "𐀀\udfff";
        const it = s[Symbol.iterator]();
        const pair = it.next();
        const lone = it.next();
        s[0].charCodeAt(0) === 0xd800 && pair.value.length === 2 &&
          lone.value === s[2] && !lone.done && it.next().done && it.next().done
    "#;
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Reject nullish receivers before observing any argument. Replacing
/// the error constructor or poisoning its prototype must have no effect.
#[test]
fn receiver_errors_precede_argument_effects() {
    check(
        r#"
        const proto = TypeError.prototype;
        const p = String.prototype;
        const errors = new Set();
        let effects = 0;
        Object.defineProperty(proto, "message", {
            get() { ++effects; throw 1; },
            set(value) { ++effects; throw value; }
        });
        TypeError = function() { ++effects; };
        const arg = new Proxy({}, {get() { ++effects; throw 17; }});
        for (const method of [p[Symbol.iterator], p.at, p.split, p.replaceAll]) {
            for (const receiver of [null, undefined]) {
                try { method.call(receiver, arg, arg); }
                catch (e) {
                    const d = Object.getOwnPropertyDescriptor(e, "message");
                    if (Object.getPrototypeOf(e) === proto &&
                        d && d.writable && d.configurable && !d.enumerable &&
                        d.value === String(receiver) + " cannot be converted to an object")
                        errors.add(e);
                }
            }
        }
        effects === 0 && errors.size === 8 && String.call(null, undefined) === "undefined" &&
            p.trim.call({toString() { return null; }}) === "null"
    "#,
    );
}

/// Relative indices count code units after one numeric conversion per operand.
/// Substring and search positions still clamp negative offsets to zero.
#[test]
fn signed_string_indices() {
    check(
        r#"
        let s = "A\ud800\udc00B", log = "";
        let start = {valueOf() {log += "s"; return -2.9}};
        let end = {valueOf() {log += "e"; return undefined}};
        s.slice(start, end) === "" && log === "se" &&
            s.slice(-2, undefined) === "\udc00B" &&
            s.substr(-2, 1) === "\udc00" &&
            s.at(start) === Array.prototype.at.call(s, start) &&
            s.at(-2) === "\udc00" && log === "sess" &&
            s.at(-Infinity) === undefined && s.at(Infinity) === undefined &&
            s.slice(-1e100, 1e100) === s &&
            s.substring(2, -1) === "A\ud800" && s.startsWith("A", -2)
        "#,
    );
}

/// A trusted string workload can exceed the default fuel quota. Restoring
/// just that quota makes exhaustion terminal even inside a guest catch.
#[test]
fn fuel_is_realm_local() {
    let trusted = Policy::permissive();
    let mut restricted = trusted.clone();
    restricted.set(Resource::Fuel, Policy::default().limit(Resource::Fuel));
    let source = "let n;try{n='a'.repeat(5000000).length}catch(e){n=-1}n";
    let program = run(compile(&Local, source, CompileOptions::default(), &trusted)).unwrap();
    let realm = Realm::new(&Local, &restricted);
    assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
    let realm = Realm::new(&Local, &trusted);
    assert_eq!(
        run(realm.execute(&program)).unwrap(),
        Value::Number(5_000_000.0)
    );
}

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Constructing a String reads an inherited prototype getter after
/// conversion, with the original bound constructor as receiver.
#[test]
fn inherited_constructor_prototype() {
    check(
        r#"
        var target = (function() {}).bind(null);
        var parent = {}, selected = {}, log = "";
        Object.setPrototypeOf(target, parent);
        Object.defineProperty(parent, "prototype", {
            get: function() {
                if (this !== target) throw 1;
                log += "p";
                return selected;
            }
        });
        var arg = { toString: function(){ log += "s"; return "v"; } };
        var first = Reflect.construct(String, [arg], target);
        var custom = Object.getPrototypeOf(first) === selected;
        selected = 7;
        var second = Reflect.construct(String, [], target);
        custom && log === "spp" && String.prototype.valueOf.call(first) === "v" &&
            Object.getPrototypeOf(second) === String.prototype && second.valueOf() === "" &&
            (new String(undefined)).valueOf() === "undefined" &&
            (new String(132.25)).valueOf() === "132.25" &&
            (new String(425n)).valueOf() === "425"
        "#,
    );
}

/// Numeric results of conversion preserve hint order and the early pad
/// return. Explicit nullish results remain text after object conversion.
#[test]
fn inline_subjects_and_fillers() {
    check(
        r#"
        var log = "", a = {}, b = {}, c = {};
        a[Symbol.toPrimitive] = function(h) {log += h; return 32.5;};
        b[Symbol.toPrimitive] = function(h) {log += h; return 7;};
        c[Symbol.toPrimitive] = function(h) {log += h; return 12;};
        var p = String.prototype;
        var long = p.padEnd.call(a,b,c);
        var short = p.padStart.call(a,3,c);
        var none = {toString: function() {return undefined;}};
        long === "32.5121" && short === "32.5" && log === "stringnumberstringstring" &&
            p[Symbol.iterator].call(true).next().value === "t" &&
            p.substring.call(156.5, 1, 3) === "56" &&
            p.trim.call(none) === "undefined" && p.padStart.call(false,8,none) === "undfalse"
        "#,
    );
}

/// Defaults depend on the original argument. An object converting to
/// undefined supplies actual text, even when a later getter runs.
#[test]
fn converted_nullish_operands() {
    check(
        r#"
        var p = String.prototype, order = "";
        var a = { toString() { order += "a"; return null; } };
        var b = { toString() { order += "b"; return undefined; } };
        var c = {
            get [Symbol.match]() { order += "m"; return false; },
            toString() { order += "c"; return null; }
        };
        var match = p.includes.call(a, c), effects = order;
        var pieces = "xundefinedy".split(b);
        var invalid = false;
        try { p.normalize.call(a, b); }
        catch (e) { invalid = e instanceof RangeError; }
        match && effects === "amc" && invalid &&
            p.normalize.call(b, undefined) === "undefined" &&
            p.padEnd.call(a, 7, b) === "nullund" &&
            p.padEnd.call(a, 7, undefined) === "null   " &&
            p.split.call(b, undefined)[0] === "undefined" &&
            pieces.length === 2 && pieces[0] === "x" && pieces[1] === "y" &&
            p.replace.call(b, b, a) === "null" &&
            p.replaceAll.call(a, c, function(s) { return s + "!"; }) === "null!"
        "#,
    );
}

/// A predicate converts its subject before reading the pattern's match
/// property, then requests string and numeric hints in that order.
#[test]
fn ordered_coercions() {
    check(
        r#"
        var log = "";
        var subject = {};
        subject[Symbol.toPrimitive] = function(h) { log += h; return "xyz"; };
        var needle = {};
        Object.defineProperty(needle, Symbol.match, {
            get: function() { log += "match"; return false; }
        });
        needle[Symbol.toPrimitive] = function(h) { log += h; return "y"; };
        var offset = {};
        offset[Symbol.toPrimitive] = function(h) { log += h; return 1; };
        String.prototype.startsWith.call(subject, needle, offset) &&
            log === "stringmatchstringnumber"
    "#,
    );
}

/// Pattern hooks receive the original subject and arguments. Their result
/// and thrown value propagate by identity without subject conversion.
#[test]
fn hooks_precede_coercion() {
    check(
        r#"
        var pattern = {}, value = {};
        value.toString = function() { throw 0; };
        pattern[Symbol.split] = function(s, limit) {
            if (this === pattern && s === value && limit === value) return value;
        };
        pattern[Symbol.replace] = function(s, replacement) {
            if (this === pattern && s === value) throw replacement;
        };
        var result = String.prototype.split.call(value, pattern, value);
        var caught;
        try { String.prototype.replace.call(value, pattern, result); }
        catch(e) { caught = e; }
        result === value && caught === result
    "#,
    );
}

/// An inherited proxy sees the original pattern. The flags conversion
/// precedes the hook lookup, and the hook receives the unconverted subject.
#[test]
fn intercepted_pattern_hook() {
    check(
        r#"
        const subject = { toString() { throw 1; } }, replacement = {};
        let log = "", hook;
        const pattern = Object.create(new Proxy({}, { get(target, key, receiver) {
            if (receiver !== pattern) throw 2;
            if (key === Symbol.match) { log += 'M'; return true; }
            if (key === 'flags') {
                log += 'F';
                return { toString() {
                    log += 'S';
                    hook = function(s, r) {
                        if (this !== pattern || s !== subject || r !== replacement) throw 3;
                        return replacement;
                    };
                    return 'g';
                }};
            }
            if (key === Symbol.replace) { log += 'R'; return hook; }
            throw 4;
        }}));
        Reflect.get = function() { throw 5; };
        String.prototype.replaceAll.call(subject, pattern, replacement) === replacement &&
            log === 'MFSR'
        "#,
    );
}

/// String predicates convert the subject before testing the pattern.
/// Hook lookup must enforce proxy invariants and propagate the first throw.
#[test]
fn intercepted_pattern_errors() {
    check(
        r#"
        const token = {};
        let log = "";
        const subject = { toString() { log += 'S'; return 'a'; } };
        const needle = new Proxy({}, { get(t, key) {
            if (key !== Symbol.match) throw 1;
            log += 'M'; throw token;
        }});
        try { String.prototype.includes.call(subject, needle); throw 2; }
        catch(e) { if (e !== token) throw e; }
        const target = Object.defineProperty({}, Symbol.search, { value: null });
        const bad = new Proxy(target, { get() { return function() { throw 3; }; } });
        try { String.prototype.search.call(subject, bad); throw 4; }
        catch(e) { if (!(e instanceof TypeError)) throw e; }
        log === 'SM'
        "#,
    );
}

/// Search and match fall back to `RegExpCreate`. Creating the pattern
/// converts it to text without reading its source or testing `IsRegExp`.
#[test]
fn pattern_creation_reads_only_the_selected_hook() {
    check(
        r#"
        var reads = 0;
        var proto = { toString: function(){ return "a"; } };
        Object.defineProperty(proto, Symbol.match, {
            get: function(){ if (++reads > 1) throw 1; }
        });
        var pattern = Object.create(proto);
        var first = "aba".search(pattern);
        var searches = reads;
        var matched = "aba".match(pattern);
        var other = { source: "z", toString: function(){ return "a"; } };
        other[Symbol.match] = true;
        first === 0 && searches === 0 && reads === 1 &&
            matched[0] === "a" && "aba".search(other) === 0
        "#,
    );
}

/// Revocation during a prototype read permits an explicit object
/// result but prevents fallback to the constructor's intrinsic realm.
#[test]
fn constructor_revocation_during_prototype_read() {
    check(
        r#"
        var marker = {}, selected = {}, log = "";
        var input = { toString: function(){ log += "s"; return 32.5; } };
        Reflect.get = function(){ throw 1; };
        function attempt(value) {
            var pair = Proxy.revocable(function(){}, {get: function(target,key,receiver){
                if (key !== "prototype" || receiver !== pair.proxy) throw 2;
                log += "g";
                pair.revoke();
                if (value === marker) throw marker;
                return value;
            }});
            return Reflect.construct(String, [input], pair.proxy);
        }
        var a = attempt(selected);
        var bad = false, thrown = false;
        try { attempt(7); } catch(e) { bad = e instanceof TypeError; }
        try { attempt(marker); } catch(e) { thrown = e === marker; }
        log === "sgsgsg" && bad && thrown && Object.getPrototypeOf(a) === selected &&
            String.prototype.valueOf.call(a) === "32.5"
        "#,
    );
}

/// String.raw interleaves inherited reads with conversions. It never
/// tests indexed presence and cannot be redirected by replacing Reflect.
#[test]
fn intercepted_raw_literals() {
    check(
        r#"
        var log = "";
        var data = Object.create(new Proxy({}, {
            has: function(){ throw 1; },
            get: function(target,key,receiver) {
                if (receiver !== data) throw 2;
                log += key;
                if (key === "raw") return receiver;
                if (key === "length") return {valueOf: function(){ log += "n"; return 2; }};
                if (key === "0") return "x";
            }
        }));
        var separator = {toString: function(){ log += "s"; return "*"; }};
        Reflect.get = function(){ throw 3; };
        String.raw(data, separator) === "x*undefined" && log === "rawlengthn0s1"
        "#,
    );
}

/// A locale list skips absent entries, sees data installed by a presence
/// trap and still validates later entries before selecting the first tag.
#[test]
fn intercepted_locale_order() {
    check(
        r#"
        var log = "";
        var list = Object.create(new Proxy({}, {
            has: function(target,key) {
                log += "h" + key;
                if (key === "1") Object.defineProperty(list, key, {value:"tr"});
                return key !== "0";
            },
            get: function(target,key,receiver) {
                if (receiver !== list) throw 1;
                log += "g" + key;
                if (key === "length") return 3;
                if (key === "2") return "en";
                throw 2;
            }
        }));
        Reflect.has = Reflect.get = function(){ throw 3; };
        "I".toLocaleLowerCase(list) === "ı" && log === "glengthh0h1h2g2"
        "#,
    );
}

/// A failing match check takes priority over the matchAll getter.
#[test]
fn match_all_checks_match_first() {
    check(
        r#"
        var pattern = {};
        Object.defineProperty(pattern, Symbol.match, { get: function(){ throw 1; } });
        Object.defineProperty(pattern, Symbol.matchAll, { get: function(){ throw 2; } });
        var result;
        try { "".matchAll(pattern); } catch(e) { result = e; }
        result === 1
    "#,
    );
}

/// Offsets count UTF-16 code units. The object returned by a replacement
/// callback is coerced exactly once and its dollar signs stay literal.
#[test]
fn replacer_coerces_result() {
    check(
        r#"
        var calls = 0;
        var subject = "𐀀z!";
        var replacement = {};
        replacement.toString = function(){ calls++; return "$&"; };
        var answer = subject.replace("z", function(part, index, s) {
            "use strict";
            if (this !== undefined || part !== "z" || index !== 2 || s !== subject)
                throw 1;
            return replacement;
        });
        answer === "𐀀$&!" && calls === 1
    "#,
    );
}

/// Nested string conversions advance on guest frames. A stricter frame
/// quota remains terminal inside a catch even with all other limits off.
#[test]
fn guest_conversion_depth() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = r#"
        var depth = 0, object = {};
        object.toString = function() {
            depth++;
            if (depth < 1536) return String(object);
            return "done";
        };
        var value;
        try { value = String(object); } catch(e) { value = "caught"; }
        value === "done" && depth === 1536
    "#;
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            let mut strict = policy;
            strict.set(Resource::Frames, Limit::Finite(32));
            let realm = Realm::new(&Local, &strict);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Code conversion stops at the first invalid argument. Concat permits a
/// null produced by guest conversion and preserves left-to-right effects.
#[test]
fn variadic_coercions() {
    check(
        r#"
        var log = "";
        var first = {};
        first[Symbol.toPrimitive] = function(h) {
            log += h;
            if (h === "string") return null;
            return 0xd800;
        };
        var last = {};
        last[Symbol.toPrimitive] = function(h) { log += "!"; return 90; };
        var p = String.fromCodePoint(first, 0x1f600);
        var q = String.fromCharCode(first, -1, last);
        var r = String.prototype.concat.call(first, ": ", last);
        var range = false;
        try { String.fromCodePoint(-1, last); } catch(e) { range = e instanceof RangeError; }
        range && p === "\ud800😀" && q === "\ud800\uffffZ" &&
            r === "null: 90" && log === "numbernumber!string!"
    "#,
    );
}

/// Repeated getters on a primitive raw template share one wrapper. A
/// substitution can mutate a later literal and unused arguments stay inert.
#[test]
fn raw_wrapper_and_mutable_literals() {
    check(
        r#"
        var seen, checks = 0;
        Object.defineProperty(Number.prototype, "length", {get: function() {
            "use strict";
            if (typeof this === "object") checks++;
            seen = this;
            this[1] = "before";
            return 2;
        }});
        Object.defineProperty(Number.prototype, "0", {get: function() {
            if (this === seen) checks++;
            return "l";
        }});
        var sub = {toString: function() { seen[1] = "after"; return "!"; }};
        var spare = {toString: function() { throw 1; }};
        var result = String.raw({raw: 12}, sub, spare);
        checks === 2 && result === "l!after"
    "#,
    );
}

/// Missing literals stringify as undefined. Missing substitutions,
/// unused arguments and empty raw lists contribute no text.
#[test]
fn raw_literals() {
    check(
        r#"
        let errors = 0;
        try { String.raw(); } catch (e) { if (e instanceof TypeError) errors++; }
        try { String.raw({}); } catch (e) { if (e instanceof TypeError) errors++; }
        const raw = Object.create({length: 3.99, 2: null});
        raw[0] = 7;
        const template = Object.create({raw});
        const unused = {toString() { throw 1; }};
        errors === 2 && String.raw(template) === "7undefinednull" &&
            String.raw(template, undefined) === "7undefinedundefinednull" &&
            String.raw({raw: []}, unused) === ""
    "#,
    );
}

/// Nested calls preserve raw UTF-16 units and outer operands. A used
/// Symbol aborts before the next literal read and permits a fresh call.
#[test]
fn raw_nested_calls() {
    check(
        r#"
        const join = String.raw.bind(null), symbol = Symbol();
        let reads = 0, caught = false;
        const raw = {length: 2, 0: "[", get 1() { reads++; return "]"; }};
        try { join({raw}, symbol); } catch (e) { caught = e instanceof TypeError; }
        const part = {toString() {
            return Reflect.apply(String.raw, null, [{raw: "\ud800\udc00"}, 0, symbol]);
        }};
        caught && join({raw}, part) === "[\ud8000\udc00]" && reads === 1
    "#,
    );
}

/// Nested multi-match replacements and a throw on the second match keep
/// separate register windows and permit a fresh replacement after a catch.
#[test]
fn nested_replacement_windows() {
    check(
        r#"
        var marker = {}, log = "", caught;
        function inner() { return "zz".replaceAll("z", function() { return "$&"; }); }
        try {
            "bb".replaceAll("b", function(word, i) {
                log += i;
                if (i) throw marker;
                return inner();
            });
        } catch(e) { caught = e; }
        var result = "𐀀".replaceAll("", inner);
        log === "01" && caught === marker && result === "$&$&\ud800$&$&\udc00$&$&"
    "#,
    );
}

/// Guest replacement of the integer prototype method cannot change how
/// primitive integers embedded in concatenation and callbacks are spelled.
#[test]
fn protected_integer_formatter() {
    check(
        r#"
        var integer = 18446744073709551617n;
        var digits = "18446744073709551617";
        BigInt.prototype.toString = function() { throw 9; };
        var object = {};
        object[Symbol.toPrimitive] = function(h) { return integer; };
        String(object) === digits &&
            "".concat(integer, object) === digits + digits &&
            String.raw({raw: [integer, "!"]}, object) === digits + digits + "!" &&
            "xx".replaceAll("x", function(){ return object; }) === digits + digits
    "#,
    );
}

/// A size returned by guest code cannot exceed the host's work-register
/// memory quota even when every other quota is disabled.
#[test]
fn raw_register_limit() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(8 * 1024 * 1024));
    let source = r#"
        var obj = {length: {valueOf: function() { return 1000000; }}};
        try { String.raw({raw:obj}); } catch(e) { 1; }
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
}

/// Casing reads the subject, length and present entries in order. The
/// first request alone selects the case rules, including CLDR aliases.
#[test]
fn locale_case_order() {
    check(
        r#"
        var log = "";
        var subject = {toString: function(){ log += "s"; return "i"; }};
        var list = {};
        Object.defineProperty(list, "length", {get: function() {
            log += "l";
            return {valueOf: function(){ log += "n"; return 3; }};
        }});
        Object.defineProperty(list, 1, {get: function() {
            log += "1";
            return {toString: function() {
                log += "v";
                list[2] = {toString: function() { log += "2"; return "fr"; }};
                return "AZJ-Cyrl";
            }};
        }});
        var answer = String.prototype.toLocaleUpperCase.call(subject, list);
        log === "sln1v2" && answer === "\u0130" &&
            "I\u0301".toLocaleLowerCase("lit") === "i\u0307\u0301" &&
            "i".toLocaleUpperCase(["es", "tur"]) === "I"
    "#,
    );
}

/// A branded locale supplies its canonical tag without user coercion.
/// Choosing its case rules still requires validating later requests.
#[test]
fn locale_case_uses_initialized_locale() {
    check(
        r#"
        const first = new Intl.Locale("AZJ");
        first[Symbol.toPrimitive] = () => { throw "unexpected coercion"; };
        let rejected = false;
        try { "i".toLocaleUpperCase([first, null]); }
        catch (e) { rejected = e instanceof TypeError; }
        rejected && first.language === "az" &&
            "i".toLocaleUpperCase([first]) === "\u0130" &&
            "I\u0323\u0307".toLocaleLowerCase(first) === "i\u0323"
    "#,
    );
}

/// Unchanged text still observes every locale effect. Expansions and
/// deletions can cancel in length without preserving the original string.
#[test]
fn unchanged_case_mapping() {
    check(
        r#"
        const text = "\uD800\u{1f331}ABC%2F";
        let log = "";
        const receiver = {toString() { log += "s"; return text; }};
        const second = {toString() { log += "l"; return "en"; }};
        const upper = String.prototype.toLocaleUpperCase.call(receiver, ["lt", second]);
        let caught = false;
        try { text.toLocaleUpperCase(["lt", "en--US"]); }
        catch (e) { caught = e instanceof RangeError; }
        upper === text && log === "sl" && caught &&
            "".toLowerCase() === "" &&
            "ßi\u0307".toLocaleUpperCase("lt") === "SSI" &&
            "ß".toUpperCase() === "SS" &&
            String.prototype.toLowerCase.call(42) === "42"
    "#,
    );
}

/// Every trailing locale must be valid. Abrupt completion propagates
/// immediately, and ordinary casing ignores locale arguments altogether.
#[test]
fn locale_case_failures() {
    check(
        r#"
        var caught = 0;
        var marker = {};
        var bad = {toString: function() { throw marker; }};
        try { "i".toLocaleUpperCase(["tr", bad]); }
        catch(e) { if (e === marker) caught++; }
        try { "i".toLocaleUpperCase(["tr", "tr--TR", bad]); }
        catch(e) { if (e instanceof RangeError) caught++; }
        try { "i".toLocaleLowerCase([undefined, bad]); }
        catch(e) { if (e instanceof TypeError) caught++; }
        try { String.prototype.toLocaleLowerCase.call(Symbol("s"), [bad]); }
        catch(e) { if (e instanceof TypeError) caught++; }
        caught === 4 && "i".toUpperCase([bad]) === "I"
    "#,
    );
}

/// `CreateHTML` converts the receiver before the attribute. It preserves lone
/// surrogates and escapes every double quote in the attribute alone.
#[test]
fn html_attribute_coercion() {
    check(
        r#"
        const p = String.prototype, marker = {};
        let order = "", failures = 0;
        const subject = { toString() { order += "s"; return '"<&\ud800'; } };
        const attribute = { toString() { order += "a"; return '<""&\udfff'; } };
        const result = p.link.call(subject, attribute);
        try { p.anchor.call(null, attribute); }
        catch (e) { if (e instanceof TypeError) failures++; }
        try { p.fontsize.call({toString() { throw marker; }}, attribute); }
        catch (e) { if (e === marker) failures++; }
        try { p.fontcolor.call(subject, Symbol()); }
        catch (e) { if (e instanceof TypeError) failures++; }
        failures === 3 && order === "sas" &&
            result === '<a href="<&quot;&quot;&\udfff">"<&\ud800</a>' &&
            "x".anchor() === '<a name="undefined">x</a>' &&
            p.fontsize.call(false, 42n) === '<font size="42">false</font>' &&
            p.fontcolor.call(7, null) === '<font color="null">7</font>'
        "#,
    );
}

/// Tag-only methods emit the prescribed tag and never observe an extra argument.
#[test]
fn html_ignores_unused_arguments() {
    check(
        r#"
        const tags = {
            big: "big", blink: "blink", bold: "b", fixed: "tt", italics: "i",
            small: "small", strike: "strike", sub: "sub", sup: "sup"
        };
        const ignored = { get [Symbol.toPrimitive]() { throw 1; } };
        let count = 0;
        for (const method of Object.keys(tags)) {
            const tag = tags[method];
            const result = String.prototype[method].call(17, ignored);
            if (result !== "<" + tag + ">17</" + tag + ">") throw method;
            count++;
        }
        count === 9
        "#,
    );
}

/// `substr` clamps indices in UTF-16 units and still converts a supplied
/// length when the start already lies past the end of the string.
#[test]
fn substr_clamps_after_ordered_conversions() {
    check(
        r#"
        let order = "";
        const text = "A\ud83d\ude00Z", marker = {};
        const receiver = { toString() { order += "r"; return text; } };
        const start = { valueOf() { order += "s"; return -2.9; } };
        const length = { valueOf() { order += "l"; return 1.5; } };
        const half = String.prototype.substr.call(receiver, start, length);
        let caught = false;
        try { text.substr(Infinity, { valueOf() { throw marker; } }); }
        catch (e) { caught = e === marker; }
        caught && order === "rsl" && half === "\ude00" &&
            text.substr(-Infinity, Infinity) === text && text.substr(-1) === "Z" &&
            text.substr(1, -Infinity) === "" && text.substr(1, NaN) === ""
        "#,
    );
}
