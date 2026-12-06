//! Temporal scripts through the public compilation and execution API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use host::{Local, run};
use jillclimb::{CompileOptions, ExecutionError, Fault, Policy, Realm, Value, compile};

fn check(realm: &Realm<'_, Local>, script: &str) {
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {script}: {e}"));
    let value = run(realm.execute(&program)).unwrap_or_else(|e| panic!("execute {script}: {e}"));
    assert_eq!(value, Value::Boolean(true), "{script}");
}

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
