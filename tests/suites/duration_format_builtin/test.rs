//! Duration formatting through the public compiler, execution and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_temporal_test::check;

/// Numeric fields share a sign and preserve exact unbalanced subseconds.
/// Parts mark the owning unit and leave inter-unit separators unmarked.
#[test]
fn text_and_parts() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const digital=new Intl.DurationFormat('en',{style:'digital'}); digital.format('-PT0.125S')==='-0:00:00.125'",
        "digital.format({ nanoseconds: 1e24 })==='0:00:999999999999999.983222784'",
        "const short=new Intl.DurationFormat(); short.format({ nanoseconds: 1e24 })==='999,999,999,999,999,983,222,784 ns'",
        "short.format({ months: 0 })==='' && short.formatToParts('PT0S').length===0",
        "const mixed=new Intl.DurationFormat('en',{minutes:'numeric',minutesDisplay:'auto'}); mixed.format({hours:1,seconds:1})==='1 hr, 01'",
        "const p=digital.formatToParts({ seconds: -1 }); p.length===6 && p[0].type==='minusSign' && p[0].unit==='hour' && p[2].value===':' && !('unit' in p[2]) && p[3].value==='00' && p[3].unit==='minute' && p[5].value==='01'",
        "const named=short.formatToParts({ hours: 1 }); named[1].type==='literal' && named[1].unit==='hour' && named[2].type==='unit' && named[2].value==='hr'",
    ] {
        check(&realm, script);
    }
}

/// All three entry points use the first available canonical locale.
/// One digital clock occupies one list position and keeps its inner zero.
#[test]
fn locale_and_clock() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, "
        const tags = ['zz', 'DE-at-u-ca-buddhist-nu-thai', 'ja'];
        const options = {style:'digital', minutesDisplay:'auto', secondsDisplay:'auto', fractionalDigits:3};
        const f = new Intl.DurationFormat(tags, options);
        const d = Temporal.Duration.from({ years:-1, months:-2, hours:-1, milliseconds:-125 });
        const text = '-๑ J, ๒ Mon. und ๑:๐๐:๐๐,๑๒๕';
        const parts = f.formatToParts(d);
        const gaps = parts.filter(p => !('unit' in p));
        Intl.DurationFormat.supportedLocalesOf(tags).join() === 'de-AT-u-ca-buddhist-nu-thai,ja' &&
            f.resolvedOptions().locale === 'de-u-nu-thai' &&
            f.format(d) === text && d.toLocaleString(tags, options) === text &&
            parts.map(p => p.value).join('') === text &&
            gaps.map(p => p.value).join('|') === ', | und |:|:' &&
            new Intl.DurationFormat(tags, {numberingSystem:'latn'}).resolvedOptions().locale === 'de'
    ");
}

/// When zero hours and minutes are omitted, the first numeric field
/// joins the label list normally. Fractional values remain exact.
#[test]
fn omitted_clock_fields() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, "
        const f = new Intl.DurationFormat('de', {style:'digital',
            hoursDisplay:'auto', minutesDisplay:'auto', secondsDisplay:'auto'});
        const g = new Intl.DurationFormat('de', {minutes:'numeric', minutesDisplay:'auto'});
        f.format({years:1, days:1, milliseconds:17}) === '1 J, 1 Tg. und 00,017' &&
            f.format({seconds:2, milliseconds:1, microseconds:8226040, nanoseconds:2}) === '10,227040002' &&
            g.format({hours:1, seconds:1}) === '1 Std., 01'
    ");
}

/// Adjacent list elements have no literal. Regional grouping and
/// fractional digits come from the same profiles as `NumberFormat`.
#[test]
fn regional_parts() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, "
        const f = new Intl.DurationFormat('zh-CN');
        const parts = f.formatToParts({days:3, hours:1, minutes:3, seconds:4});
        const india = new Intl.DurationFormat('en-IN', {style:'long'});
        const portuguese = new Intl.DurationFormat('pt-PT', {style:'digital', fractionalDigits:3});
        parts.map(p => p.value).join('') === '3天1小时3分钟4秒' &&
            parts.every(p => 'unit' in p) &&
            india.format({hours:12345678}) === '1,23,45,678 hours' &&
            portuguese.format({years:1, months:2, milliseconds:125}) === '1 ano, 2 meses e 0:00:00,125'
    ");
}

/// Persian digits use the same mark for the clock and decimal point.
/// The clock literals have no unit, while the decimal belongs to seconds.
#[test]
fn clock_separator() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        const f = new Intl.DurationFormat('de-u-nu-arabext', {style:'digital'});
        const d = {hours:1, minutes:2, seconds:3, milliseconds:125};
        const parts = f.formatToParts(d);
        const marks = parts.filter(part => part.value === '٫');
        f.format(d) === '۱٫۰۲٫۰۳٫۱۲۵' && marks.length === 3 &&
            marks[0].type === 'literal' && !('unit' in marks[0]) &&
            marks[1].type === 'literal' && !('unit' in marks[1]) &&
            marks[2].type === 'decimal' && marks[2].unit === 'second'
    ",
    );
}

/// Resolved fields are fresh and ordered. Branded durations and their
/// locale method consult internal slots and the original constructor.
#[test]
fn brands_and_options() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, "
        const f=new Intl.DurationFormat('en-u-nu-mathbold',{numberingSystem:'latn',style:'digital',fractionalDigits:2.99});
        const r=f.resolvedOptions();
        const keys=Object.keys(r);
        const units=['years','months','weeks','days','hours','minutes','seconds','milliseconds','microseconds','nanoseconds'];
        let ordered=keys.length===24 && keys[0]==='locale' && keys[1]==='numberingSystem' &&
            keys[2]==='style' && keys[23]==='fractionalDigits';
        for(let i=0; i<10; i++){
            ordered=ordered && keys[2*i+3]===units[i] && keys[2*i+4]===units[i]+'Display';
        }
        r.locale==='en' && r.numberingSystem==='latn' && r.hours==='numeric' && r.minutes==='2-digit' &&
        r.milliseconds==='numeric' && r.nanosecondsDisplay==='auto' && r.fractionalDigits===2 &&
        r!==f.resolvedOptions() && !('fractionalDigits' in new Intl.DurationFormat().resolvedOptions()) && ordered
    ");
    check(
        &realm,
        "
        const d=Temporal.Duration.from('PT1M1.239S');
        Object.defineProperty(d,'days',{get(){throw 17}});
        Intl.DurationFormat=function(){throw 19};
        f.format(d)==='0:01:01.23' && d.toLocaleString('en',{style:'digital'})==='0:01:01.239'
    ",
    );
}

/// A custom constructor supplies the result prototype. Omitted options
/// ignore Object.prototype, while explicit objects inherit getters.
#[test]
fn prototype_and_defaults() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        function Other(){}
        const saved=Intl.DurationFormat.prototype;
        Object.defineProperty(Object.prototype,'style',{get(){return 'narrow'}});
        const f=Reflect.construct(Intl.DurationFormat,['en'],Other);
        Object.getPrototypeOf(f)===Other.prototype &&
            saved.format.call(f,'PT2S')==='2 sec' &&
            new Intl.DurationFormat('en',{}).format('PT2S')==='2s'
    ",
    );
}

/// Locale selection, each option getter and primitive conversion finish
/// before the next read. Duration field reads use Temporal's own order.
#[test]
fn read_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm, "
        let log='';
        function n(k,v){log+=k;return {valueOf(){log+='.';return v}}}
        function s(k,v){log+=k;return {toString(){log+='.';return v}}}
        const locales={get length(){return n('L',1)},get 0(){return s('E','en')}};
        const options={
            get localeMatcher(){return s('M','lookup')},
            get numberingSystem(){return s('N','latn')},
            get style(){return s('S','digital')},
            get days(){return s('D','short')},
            get daysDisplay(){return s('d','auto')},
            get fractionalDigits(){return n('F',2)}
        };
        const f=new Intl.DurationFormat(locales,options);
        const result=f.format({get minutes(){return n('m',1)},get hours(){return n('h',0)},get microseconds(){return n('u',0)}});
        log==='L.E.M.N.S.D.d.F.h.u.m.' && result==='0:01:00.00'
    ");
}

/// A proxy newTarget is read before the locale list. A non-object
/// prototype requires checking that the target's realm still exists.
#[test]
fn proxy_target() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "let log=''; function Other(){} const proto={}; const target=new Proxy(Other,{get(t,k){log+=k;return proto}}); const locales={get length(){log+='L';return 0}}; const f=Reflect.construct(Intl.DurationFormat,[locales],target); log==='prototypeL' && Object.getPrototypeOf(f)===proto && Intl.DurationFormat.prototype.format.call(f,'PT1S')==='1 sec'",
        "const rev=Proxy.revocable(Other,{get(){rev.revoke();return 1}}); try{Reflect.construct(Intl.DurationFormat,[locales],rev.proxy);false}catch(e){e instanceof TypeError && log==='prototypeL'}",
        "const held=Proxy.revocable(Other,{get(){held.revoke();return proto}}); Object.getPrototypeOf(Reflect.construct(Intl.DurationFormat,[],held.proxy))===proto",
    ] {
        check(&realm, script);
    }
}

/// Every property is read through the original receiver in table or
/// alphabetical order. A proxy cannot forward an internal receiver brand.
#[test]
fn proxy_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm,"
        let log='';
        const opts=new Proxy({style:'digital'},{
            get(t,k,r){if(r!==opts)throw 1;log+=k+' ';return t[k]}
        });
        const f=new Intl.DurationFormat('en',opts);
        log==='localeMatcher numberingSystem style years yearsDisplay months monthsDisplay weeks weeksDisplay days daysDisplay hours hoursDisplay minutes minutesDisplay seconds secondsDisplay milliseconds millisecondsDisplay microseconds microsecondsDisplay nanoseconds nanosecondsDisplay fractionalDigits '
    ");
    check(&realm,"
        log='';
        const bag=Object.create(new Proxy({ seconds: 1 },{
            get(t,k,r){if(r!==bag)throw 2;log+=k+' ';return t[k]}
        }));
        f.format(bag)==='0:00:01' && log==='days hours microseconds milliseconds minutes months nanoseconds seconds weeks years '
    ");
    check(
        &realm,
        "try{f.format.call(new Proxy(f,{}),bag);false}catch(e){e instanceof TypeError}",
    );
}

/// Invalid styles and brands reject before later reads, while dependent
/// display restrictions run after the display getter. Guest throws survive.
#[test]
fn abrupt_completion() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "const f=new Intl.DurationFormat(); const marker={}; true",
    );
    for (expr, expected) in [
        ("Intl.DurationFormat()", "e instanceof TypeError"),
        ("new Intl.DurationFormat('en',1)", "e instanceof TypeError"),
        (
            "new Intl.DurationFormat('en',{ fractionalDigits: 1n })",
            "e instanceof TypeError",
        ),
        (
            "new Intl.DurationFormat('en',{ fractionalDigits: 9.01 })",
            "e instanceof RangeError",
        ),
        (
            "new Intl.DurationFormat('en',{years:'numeric',get yearsDisplay(){throw marker}})",
            "e instanceof RangeError",
        ),
        (
            "new Intl.DurationFormat('en',{style:'digital',minutes:'short',get minutesDisplay(){throw marker}})",
            "e===marker",
        ),
        (
            "new Intl.DurationFormat('en',{milliseconds:'numeric',millisecondsDisplay:'always'})",
            "e instanceof RangeError",
        ),
        (
            "f.format.call({}, {get days(){throw marker}})",
            "e instanceof TypeError",
        ),
        (
            "f.format({days:-1,months:1,get years(){throw marker}})",
            "e===marker",
        ),
        (
            "f.formatToParts({seconds:{valueOf(){throw marker}}})",
            "e===marker",
        ),
        ("f.format({days:-1,years:1})", "e instanceof RangeError"),
        ("f.format('P')", "e instanceof RangeError"),
        ("f.format(0)", "e instanceof TypeError"),
    ] {
        check(
            &realm,
            &format!("try{{{expr};false}}catch(e){{{expected}}}"),
        );
    }
}

/// Both example codecs preserve aliases, the supported numbering
/// extension, the duration's own brand and the cumulative fuel budget.
#[test]
fn snapshot() {
    let policy = Policy::default();
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        check(
            &realm,
            "
            const f=new Intl.DurationFormat('en-u-nu-mathbold',{style:'digital'});
            const a=f;
            const regional = new Intl.DurationFormat('de-AT-u-nu-thai');
            const d=Temporal.Duration.from('PT1S');
            true
        ",
        );
        let mut output = Output::new(codec);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            check(
                instance,
                "
                regional.resolvedOptions().locale==='de-u-nu-thai' && regional.format(d)==='๑ Sek.' &&
                a===f && f instanceof Intl.DurationFormat &&
                f.resolvedOptions().locale==='en-u-nu-mathbold' && f.format(d)==='𝟎:𝟎𝟎:𝟎𝟏' &&
                a.formatToParts(d)[4].value==='𝟎𝟏' && d.toLocaleString('en')==='1 sec'
            ",
            );
        }
        let original = realm.snapshot(&mut Output::new(codec)).unwrap();
        let resumed = restored.snapshot(&mut Output::new(codec)).unwrap();
        assert_eq!(
            original.budget().used(Resource::Fuel),
            resumed.budget().used(Resource::Fuel)
        );
    }
}

/// Recursive guest getters consume guest frames on a fixed native stack.
/// Frame exhaustion bypasses the guest catch clause in either preset.
#[test]
fn nested_reads() {
    let script = "
        let depth=128;
        const f=new Intl.DurationFormat();
        const d=Temporal.Duration.from('PT1S');
        const input={get seconds(){
            if(depth>0){depth--;return f.format(input)==='1 sec'?1:0}
            return d.toLocaleString('en',{style:'digital'})==='0:00:01'?1:0
        }};
        try {f.format(input)==='1 sec' && depth===0} catch(e){false}
    ";
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            check(&Realm::new(&Local, &Policy::permissive()), script);
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(4));
                let realm = Realm::new(&Local, &policy);
                let program =
                    run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A subsecond smaller than the chosen precision still exposes seconds.
/// Text hours stay outside the clock, so they cannot force a zero minute.
#[test]
fn partial_clock_before_truncation() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        const f = new Intl.DurationFormat('en', {
            minutes:'numeric', minutesDisplay:'auto', secondsDisplay:'auto', fractionalDigits:2
        });
        const d = {hours:-1, nanoseconds:-1};
        const parts = f.formatToParts(d);
        f.format(d) === '-1 hr, 00.00' && parts.map(p => p.value).join('') === f.format(d) &&
            parts.filter(p => !('unit' in p)).map(p => p.value).join('') === ', ' &&
            !parts.some(p => p.unit === 'minute') && f.format({hours:-1}) === '-1 hr'
    ",
    );
}

/// A supported numbering system override is canonicalized. An unknown
/// well-formed system preserves the locale extension and fractional defaults.
#[test]
fn numbering_system_override() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        const f = new Intl.DurationFormat('en-u-nu-latn', {numberingSystem:'tHaI'});
        const r = f.resolvedOptions();
        const g = new Intl.DurationFormat('en-u-nu-thai', {
            numberingSystem:'foobar', microseconds:'numeric'
        });
        const s = g.resolvedOptions();
        r.locale === 'en' && r.numberingSystem === 'thai' && f.format({seconds:1}) === '๑ sec' &&
            s.locale === 'en-u-nu-thai' && s.numberingSystem === 'thai' &&
            s.microsecondsDisplay === 'auto' && g.format({microseconds:1}) === '๐.๐๐๑ ms'
    ",
    );
}

/// Invalid receivers and locale options reject before any later getter
/// can replace the required error with an unrelated guest exception.
#[test]
fn reject_before_later_reads() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        let reads = 0;
        const bad = new Proxy({}, {get() { ++reads; throw 1 }});
        function rejects(C, f) {
            try { f(); } catch (e) { return e instanceof C; }
            return false;
        }
        rejects(TypeError, () => Intl.DurationFormat.prototype.format.call(null, bad)) &&
        rejects(TypeError, () => Temporal.Duration.prototype.toLocaleString.call({}, bad)) &&
        rejects(RangeError, () => new Intl.DurationFormat('en', {
            localeMatcher:'invalid', get numberingSystem() { return bad.x }
        })) &&
        rejects(RangeError, () => new Intl.DurationFormat('en', {
            numberingSystem:'ab', get style() { return bad.x }
        })) && reads === 0
    ",
    );
}

/// A primitive prototype from a proxy requires a metered walk to the
/// target realm. Exhaustion after the getter returns bypasses guest catch.
#[test]
fn prototype_fallback_fuel() {
    let policy = Policy::default();
    let [direct, fallback] = [0, 1].map(|i| {
        let source = format!(
            "let t = function(){{}};
             for (let k=0; k<48; ++k) t = t.bind(null);
             const proto = [{{}}, 0][{i}];
             const target = new Proxy(t, {{get() {{return proto}}}});
             try {{ Reflect.construct(Intl.DurationFormat, [], target) }} catch(e) {{ false }}"
        );
        run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap()
    });
    for mut policy in [policy, Policy::permissive()] {
        let [direct_cost, fallback_cost] = [&direct, &fallback].map(|program| {
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(run(realm.execute(program)), Ok(Value::Object(_))));
            let checkpoint = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            checkpoint.budget().used(Resource::Fuel)
        });
        assert!(fallback_cost > direct_cost);
        policy.set(Resource::Fuel, Limit::Finite(direct_cost));
        assert!(matches!(
            run(Realm::new(&Local, &policy).execute(&direct)),
            Ok(Value::Object(_))
        ));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&fallback)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
        assert!(matches!(
            run(realm.execute(&direct)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}
