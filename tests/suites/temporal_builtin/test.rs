//! Temporal scripts through the public compilation and execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, ExecutionError, Fault, Policy, Realm, compile};
use jillclimb_temporal_test::check;

/// Temporal values use their own private slot and original prototype.
/// Getter results and Date conversion preserve subsecond precision.
#[test]
fn constructors_and_getters() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const d=new Temporal.PlainDate(2024,2,29); d.dayOfYear===60 && d.inLeapYear && d.monthCode==='M02' && d.calendarId==='iso8601'",
        "const t=new Temporal.PlainTime(1,2,3,4,5,6); t.hour===1 && t.millisecond===4 && t.microsecond===5 && t.nanosecond===6",
        "const dt=new Temporal.PlainDateTime(2021,1,1,23); dt.weekOfYear===53 && dt.yearOfWeek===2020 && dt.hour===23",
        "const ym=new Temporal.PlainYearMonth(0,2,'gregory'); ym.era==='bce' && ym.eraYear===1 && ym.daysInMonth===29",
        "const md=new Temporal.PlainMonthDay(2,29); md.monthCode==='M02' && md.day===29",
        "const dur=new Temporal.Duration(-2,-1); dur.sign===-1 && !dur.blank && dur.abs().months===1 && dur.negated().years===2",
        "const i=new Temporal.Instant(-1n); i.epochMilliseconds===-1 && i.epochNanoseconds===-1n",
        "Temporal.Instant.fromEpochNanoseconds('8640000000000000000000').epochMilliseconds===8640000000000000",
        "Temporal.Instant.fromEpochMilliseconds(-1).epochNanoseconds===-1000000n",
        "const z=new Temporal.ZonedDateTime(1710054000000000000n,'US/eastern'); z.hour===3 && z.hoursInDay===23 && z.timeZoneId==='US/Eastern'",
        "new Date(123).toTemporalInstant().epochNanoseconds===123000000n",
    ] {
        check(&realm, script);
    }
}

/// Guest coercions return to an explicit frame. Required arguments,
/// calendar errors and thrown values preserve their order and type.
#[test]
fn coercions_and_errors() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "let order=0; function n(v){return {valueOf:function(){order=order*10+v;return v}}} const date=new Temporal.PlainDate(n(1),n(2),n(3)); order===123 && date.day===3",
        "let thrown;try{new Temporal.PlainYearMonth(2024,1,null,n(4))}catch(e){thrown=e.name} thrown==='TypeError' && order===123",
        "try{new Temporal.PlainTime({valueOf:function(){throw 17}},n(5))}catch(e){thrown=e} thrown===17 && order===123",
        "try{new Temporal.Instant(0)}catch(e){thrown=e.name} thrown==='TypeError'",
        "try{new Temporal.PlainDate(1900,2,29)}catch(e){thrown=e.name} thrown==='RangeError'",
        "try{new Temporal.Duration(1,-2)}catch(e){thrown=e.name} thrown==='RangeError'",
    ] {
        check(&realm, script);
    }
}

/// Reading the deterministic default zone needs no clock. Missing clock
/// authority remains a terminal failure even when all quotas are disabled.
#[test]
fn clock_authority() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        check(&realm, "Temporal.Now.timeZoneId()==='UTC'");
        let source = "try{Temporal.Now.instant()}catch(e){42}";
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::MissingCapability(_)))
        ));
    }
}

/// Deep coercions use the metered guest stack on a small native stack.
#[test]
fn nested_constructor_coercions() {
    thread::Builder::new().stack_size(128*1024).spawn(||{
        let realm=Realm::new(&Local,&Policy::permissive());
        check(&realm,"let count=256;let obj={valueOf:function(){if(count===0)return 1;count-=1;return new Temporal.PlainTime(obj).hour}}; new Temporal.PlainTime(obj).hour===1 && count===0");
    }).unwrap().join().unwrap();
}

/// Constructor arguments always use ISO coordinates. The selected calendar
/// changes observable fields and era transitions without changing the day.
#[test]
fn calendar_fields() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "const a = new Temporal.PlainDate(2019,4,30,'japanese'); const b = new Temporal.PlainDate(2019,5,1,'JAPANESE'); a.era === 'heisei' && a.eraYear === 31 && b.era === 'reiwa' && b.eraYear === 1",
    );
    check(
        &realm,
        "new Temporal.PlainDate(1970,1,1,'buddhist').year===2513 && new Temporal.PlainDate(1912,1,1,'roc').year===1",
    );
}

/// Cross-conversions preserve nanoseconds and calendar identities.
#[test]
fn conversions() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const z=new Temporal.Instant(1n).toZonedDateTimeISO('-02:30'); z.offset==='-02:30' && z.timeZoneId==='-02:30' && z.day===31 && z.toInstant().epochNanoseconds===1n",
        "const a=z.withTimeZone('UTC').withCalendar('gregory'); a.calendarId==='gregory' && a.day===1 && a.toPlainTime().nanosecond===1 && a.toPlainDateTime().era==='ce'",
        "const b=a.toPlainDate(); b.toPlainYearMonth().year===1970 && b.toPlainMonthDay().day===1 && b.toPlainDateTime().hour===0",
        "z.getTimeZoneTransition('next')===null && a.startOfDay().epochNanoseconds===0n",
        "const paris=new Temporal.ZonedDateTime(-2208988800000000000n,'Europe/Paris'); paris.offset==='+00:09:21'",
    ] {
        check(&realm, script);
    }
}

/// Zone direction and gap policy are read once, before transition lookup.
/// Errors from observable getter and coercion calls preserve guest identity.
#[test]
fn zone_options() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const dt=new Temporal.PlainDateTime(2024,3,10,2,30); const early=dt.toZonedDateTime('America/New_York',{disambiguation:'earlier'}); early.hour===1 && early.offset==='-05:00'",
        "let count=0; const opts={}; Object.defineProperty(opts,'direction',{get:function(){count++;return {toString:function(){count++;return 'next'}}}}); const next=early.getTimeZoneTransition(opts); count===2 && next.hour===3 && next.minute===0 && next.offset==='-04:00'",
        "let err; try{dt.toZonedDateTime(early,{disambiguation:'reject'})}catch(e){err=e.name} err==='RangeError'",
        "try{early.getTimeZoneTransition({direction:{toString:function(){throw dt}}})}catch(e){err=e} err===dt",
        "try{early.getTimeZoneTransition({})}catch(e){err=e.name} err==='RangeError'",
        "try{early.getTimeZoneTransition(null)}catch(e){err=e.name} err==='TypeError'",
    ] {
        check(&realm, script);
    }
}

/// Temporal continuations share storage with other VM activations.
#[test]
fn continuation_layout() {
    assert!(align_of::<jillclimb_temporal_builtin::Resume>() <= align_of::<u64>());
    assert!(size_of::<jillclimb_temporal_builtin::Resume>() <= 160);
}

/// Epoch limits are inclusive. Invalid epochs precede zone validation,
/// and a Date conversion rejects an unbranded receiver without coercion.
#[test]
fn epoch_boundaries() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        check(
            &realm,
            r"
            const from = Temporal.Instant.fromEpochMilliseconds;
            const convert = Date.prototype.toTemporalInstant;
            const limit = 8640000000000000, ns = 8640000000000000000000n;
            function rejects(kind, action) {
                try { action(); } catch (e) { return e instanceof kind; }
                return false;
            }
            const trap = { get [Symbol.toPrimitive]() { throw 42; } };
            from(-limit).epochNanoseconds === -ns && from(limit).epochNanoseconds === ns &&
            convert.call(new Date(-limit)).epochNanoseconds === -ns &&
            convert.call(new Date(limit)).epochNanoseconds === ns &&
            rejects(RangeError, () => from(limit + 1)) &&
            rejects(RangeError, () => from(-limit - 1)) &&
            rejects(RangeError, () => convert.call(new Date(NaN))) &&
            rejects(TypeError, () => convert.call(0)) &&
            rejects(TypeError, () => convert.call(trap)) &&
            rejects(RangeError, () => new Temporal.ZonedDateTime(ns + 1n, trap)) &&
            rejects(TypeError, () => new Temporal.ZonedDateTime(ns, trap))
            ",
        );
    }
}

/// Both numeric conversion hooks run before the prototype lookup.
/// An invalid calendar or date stops construction before that lookup.
#[test]
fn constructor_prototype_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        let log = '';
        const year = {
            get valueOf() { log += 'v'; return () => { log += 'o'; return this; }; },
            get toString() { log += 's'; return () => { log += 't'; return '2000.9'; }; }
        };
        const day = { valueOf() { log += 'd'; return 29; } };
        const target = new Proxy(function () {}, {
            get(t, key) { if (key !== 'prototype') throw key; log += 'p'; return null; }
        });
        function date(y,m,c) { return Reflect.construct(Temporal.PlainDate, [y,m,day,c], target); }
        const leap = date(year,2);
        const valid = log === 'vostdp' && leap.year === 2000 && leap.day === 29 &&
                      Object.getPrototypeOf(leap) === Temporal.PlainDate.prototype;
        log = '';
        let badYear, badMonth, badCalendar, called;
        try { date(4294967296,2); } catch(e) { badYear = e instanceof RangeError; }
        try { date(2000,-1); } catch(e) { badMonth = e instanceof RangeError; }
        try { date(2000,-1,null); } catch(e) { badCalendar = e instanceof TypeError; }
        try { Temporal.PlainDate(year,2,day); } catch(e) { called = e instanceof TypeError; }
        valid && badYear && badMonth && badCalendar && called && log === 'ddd'
        ",
    );
}

/// In a skipped local hour no offset can match. Applying an explicit
/// offset and resolving wall time can select instants one hour apart.
#[test]
fn offset_during_gap() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        const wall = '2024-03-10T02:30:00.012345678-05:00[America/New_York]';
        const from = Temporal.ZonedDateTime.from;
        let rejected;
        try { from(wall, { disambiguation: 'later' }); }
        catch(e) { rejected = e instanceof RangeError; }
        const earlier = from(wall, { offset: 'ignore', disambiguation: 'earlier' });
        const later = from(wall, { offset: 'use', disambiguation: 'reject' });
        const fixed = earlier.withTimeZone('-05:00');
        rejected && earlier.hour === 1 && later.hour === 3 && later.hoursInDay === 23 &&
        later.epochNanoseconds - earlier.epochNanoseconds === 3600000000000n &&
        later.offsetNanoseconds - earlier.offsetNanoseconds === 3600000000000 &&
        later.nanosecond === 678 && fixed.hoursInDay === 24 &&
        fixed.getTimeZoneTransition('previous') === null &&
        fixed.toPlainTime().toString({ smallestUnit: 'millisecond' }) === '01:30:00.012'
        ",
    );
}
