//! Temporal arithmetic and option order through the public embedding API.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::Local;
use jillclimb_interpreter::{Policy, Realm};
use jillclimb_temporal_options::State;
use jillclimb_temporal_test::check;

/// Clock fields reset half-even parity at the next larger field.
/// Instant rounding uses epoch parity and accepts divisors of a day.
#[test]
fn clocks_and_instants() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const t = new Temporal.PlainTime(1,10);
         const opt = {smallestUnit:'minutes',roundingIncrement:20,roundingMode:'halfEven'};
         t.round(opt).toString() === '01:00:00'",
        "const i = Temporal.Instant.fromEpochMilliseconds(4200000);
         i.round(opt).toString() === '1970-01-01T01:20:00Z'",
        "i.round({smallestUnit:'minute',roundingIncrement:90}).epochMilliseconds === 5400000",
        "new Temporal.Instant(-1n).round({smallestUnit:'second',roundingMode:'trunc'})
             .epochNanoseconds === -1000000000n",
        "new Temporal.PlainTime(23,59,59,600).round('seconds').toString() === '00:00:00'",
        "new Temporal.PlainDateTime(1999,12,31,12).round('day').toString() === '2000-01-01T00:00:00'",
        "new Temporal.PlainTime(1,3).round({smallestUnit:'minute',roundingIncrement:2.8}).minute === 4",
    ] {
        check(&realm, script);
    }
}

/// The default largest unit depends on the receiver. Directed rounding
/// for since reverses the mode before the final negation.
#[test]
fn differences() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const a = new Temporal.PlainTime(1,23,4);
         const b = new Temporal.PlainTime(1,23,5,500);
         const o = {smallestUnit:'second',roundingMode:'ceil'};
         a.until(b,o).seconds === 2 && a.since(b,o).seconds === -1 &&
         b.since(a,o).seconds === 2 && a.until(b).milliseconds === 500",
        "const i = new Temporal.Instant(0n);
         const j = new Temporal.Instant(3900000000000n);
         i.until(j).seconds === 3900 && i.until(j,{largestUnit:'hours'}).minutes === 5",
        "const date = new Temporal.PlainDate(2024,2,28);
         date.until(new Temporal.PlainDate(2024,3,1)).days === 2",
        "const ym = new Temporal.PlainYearMonth(2001,1);
         const end = new Temporal.PlainYearMonth(2002,2);
         ym.until(end).years === 1 && ym.until(end).months === 1 &&
         ym.since(end,{largestUnit:'months'}).months === -13",
        "const dt = new Temporal.PlainDateTime(2001,1,1,23);
         dt.until(new Temporal.PlainDateTime(2001,1,3,1)).toString() === 'P1DT2H'",
    ] {
        check(&realm, script);
    }
}

/// A short day rounds at the midpoint of its elapsed length. A calendar
/// difference preserves the day even when the elapsed hours differ.
#[test]
fn spring_transition() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "function ny(d,h,m){return new Temporal.PlainDateTime(2024,3,d,h,m)
             .toZonedDateTime('America/New_York')}
         ny(10,12,0).round('day').day === 10 && ny(10,12,30).round('day').day === 11",
        "const first = ny(10,0,0);
         const next = ny(11,0,0);
         first.until(next).hours === 23 && first.until(next,{largestUnit:'day'}).days === 1",
        "const day = new Temporal.Duration(0,0,0,1);
         day.total('hours') === 24 && day.total({unit:'hour',relativeTo:first}) === 23",
        "const other = next.withTimeZone('UTC');
         first.until(other).hours === 23 && next.until(other).blank",
        "try { next.until(other,{largestUnit:'day'}); false } catch(e) { e instanceof RangeError }",
    ] {
        check(&realm, script);
    }
}

/// Month rounding uses the relative calendar. An explicitly supplied
/// automatic largest unit satisfies the requirement for a unit.
#[test]
fn duration_options() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const half = new Temporal.Duration(0,0,0,14,12);
         const start = new Temporal.PlainDate(2024,2,1);
         half.total({unit:'month',relativeTo:start}) === 0.5",
        "half.round({smallestUnit:'month',relativeTo:start}).months === 1 &&
         half.round({smallestUnit:'month',relativeTo:start,roundingMode:'halfEven'}).blank",
        "half.round({largestUnit:'auto'}).toString() === 'P14DT12H' &&
         half.round({largestUnit:'hours'}).hours === 348",
        "const minus = new Temporal.Duration(0,0,0,0,0,-1,-30);
         minus.round('minute').minutes === -2 && minus.total('minutes') === -1.5",
    ] {
        check(&realm, script);
    }
}

/// Rounding reads options in alphabetical order and validates the relative
/// operand before proceeding to the increment or total unit.
#[test]
fn observable_reads() {
    assert!(size_of::<State>() <= 24);
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "const d = new Temporal.Duration(0,0,0,0,0,45);
         let log = '';
         function text(c,s){log+=c;return {toString(){log+='.';return s}}}
         const opts = {
             get largestUnit(){return text('L','hour')},
             get relativeTo(){log+='T'; return new Temporal.PlainDate(2020,1,1)},
             get roundingIncrement(){log+='I'; return {valueOf(){log+='.';return 30}}},
             get roundingMode(){return text('R','halfExpand')},
             get smallestUnit(){return text('S','minute')}
         };
         d.round(opts).hours === 1 && log === 'L.TI.R.S.'",
    );
    for script in [
        "try { d.round({relativeTo:{get calendar(){throw 42}},get roundingIncrement(){throw 43}});
               false } catch(e) { e === 42 }",
        "try { d.total({relativeTo:'bad',get unit(){throw 44}}); false }
         catch(e) { e instanceof RangeError }",
        "try { d.round({largestUnit:'typo',get relativeTo(){throw 45}}); false }
         catch(e) { e instanceof RangeError }",
        "try { d.round({roundingIncrement:0,get roundingMode(){throw 46}}); false }
         catch(e) { e instanceof RangeError }",
        "const i = new Temporal.Instant(0n);
         try { i.until(i,{largestUnit:'day',get smallestUnit(){throw 47}}); false }
         catch(e) { e === 47 }",
        "const z = new Temporal.ZonedDateTime(0n,'UTC');
         try { z.until(z.withCalendar('gregory'),{get largestUnit(){throw 48}}); false }
         catch(e) { e instanceof RangeError }",
        "try { z.until(z.withTimeZone('+00:00'),{largestUnit:'day',get roundingMode(){throw 49}});
               false } catch(e) { e === 49 }",
    ] {
        check(&realm, script);
    }
}

/// Missing required arguments, invalid units and increments produce the
/// correct guest error even when the two operands are identical.
#[test]
fn malformed_options() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        const t=new Temporal.PlainTime();
        const ym=new Temporal.PlainYearMonth(2024,1);
        const d=new Temporal.Duration();
        const date=new Temporal.PlainDate(2024,1,1);
        true",
    );
    for (operation, expected) in [
        ("t.round()", "TypeError"),
        ("t.round(null)", "TypeError"),
        ("t.until(t,'minute')", "TypeError"),
        ("t.round({roundingIncrement:2n})", "TypeError"),
        ("d.total()", "TypeError"),
        ("d.round()", "TypeError"),
        ("t.round({})", "RangeError"),
        ("t.round('auto')", "RangeError"),
        ("t.round('day')", "RangeError"),
        (
            "t.round({smallestUnit:'minute',roundingIncrement:90})",
            "RangeError",
        ),
        (
            "t.round({smallestUnit:'second',roundingIncrement:7})",
            "RangeError",
        ),
        (
            "t.round({smallestUnit:'second',roundingIncrement:{valueOf(){}}})",
            "RangeError",
        ),
        ("t.until(t,{smallestUnit:'auto'})", "RangeError"),
        ("date.until(date,{largestUnit:'second'})", "RangeError"),
        ("ym.since(ym,{smallestUnit:'week'})", "RangeError"),
        ("ym.until(ym,{smallestUnit:'day'})", "RangeError"),
        ("d.total({})", "RangeError"),
        ("d.total('auto')", "RangeError"),
        ("d.round({})", "RangeError"),
        (
            "d.round({relativeTo:date,largestUnit:'year',smallestUnit:'month',roundingIncrement:2})",
            "RangeError",
        ),
        ("new Temporal.Duration(0,1).total('days')", "RangeError"),
    ] {
        check(
            &realm,
            &format!("try {{ {operation}; false }} catch(e) {{ e instanceof {expected} }}"),
        );
    }
}
