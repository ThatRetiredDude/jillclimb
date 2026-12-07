//! Operand conversion and field merging through the public interpreter API.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, compile,
};
use jillclimb_temporal_test::check;

/// The grammar and target class determine which annotations apply.
/// Year-month and month-day strings choose canonical reference dates.
#[test]
fn strings() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "Temporal.Instant.from('1970-01-01T00:00:00.000000001Z[u-ca=bad]').epochNanoseconds===1n",
        "Temporal.Instant.from({toString(){return '1970-01-01T00:01+00:01'}}).epochNanoseconds===0n",
        "Temporal.Duration.from('-P1DT1.25H').toString()==='-P1DT1H15M'",
        "Temporal.PlainDate.from('2024-02-29T18:00+01:00[Europe/Paris]').day===29",
        "Temporal.PlainTime.from('T03:04:05,000000006').nanosecond===6",
        "Temporal.PlainTime.from('2024-02-29T23:59:60').second===59",
        "Temporal.PlainDateTime.from('2024-02-29').hour===0",
        "Temporal.PlainYearMonth.from('2024-02-29').equals(new Temporal.PlainYearMonth(2024,2))",
        "Temporal.PlainMonthDay.from('2000-02-29').equals('--02-29')",
        "Temporal.ZonedDateTime.from('1900-01-01T00:00+00:09[Europe/Paris]').offset==='+00:09:21'",
        "Temporal.ZonedDateTime.from('1970-01-01T00:00Z[-05:00]',{offset:'ignore'}).epochNanoseconds===0n",
        "Temporal.ZonedDateTime.from('2011-12-30[Pacific/Apia]').day===31",
    ] {
        check(&realm, script);
    }
}

/// Comparing offsets checks the unadjusted day. UTC and fixed-offset
/// conversions that first balance the input retain both exact endpoints.
#[test]
fn offset_date_limit() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        const from=Temporal.ZonedDateTime.from;
        const lower='-271821-04-19T23:00-01:00[-01:00]';
        const upper='+275760-09-13T01:00+01:00[+01:00]';
        const min=from(lower,{offset:'use'}), max=from(upper);
        min.epochNanoseconds===-8640000000000000000000n &&
        max.epochNanoseconds===8640000000000000000000n &&
        min.equals(from(lower,{offset:'ignore'})) &&
        Temporal.ZonedDateTime.compare(max,upper)===0
    ",
    );
    for operation in [
        "from(lower)",
        "from(lower,{offset:'prefer'})",
        "min.equals(lower)",
        "Temporal.ZonedDateTime.compare(min,lower)",
    ] {
        check(
            &realm,
            &format!("try{{{operation};false}}catch(e){{e instanceof RangeError}}"),
        );
    }
}

/// Branded copies bypass individual field getters in the specified
/// conversions. Copies and comparisons remain independent of expando state.
#[test]
fn brands_and_ordering() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const dt=new Temporal.PlainDateTime(1999,1,2,3); Object.defineProperty(dt,'day',{get(){throw 1}}); const d=Temporal.PlainDate.from(dt); d.day===2 && Temporal.PlainTime.from(dt).hour===3",
        "const copy=Temporal.PlainDate.from(d); copy!==d && copy.equals(d)",
        "const g=d.withCalendar('gregory'); !g.equals(d) && Temporal.PlainDate.compare(g,d)===0",
        "Temporal.PlainTime.compare({ hour: 1 },'01:00:00.000000001')===-1",
        "Temporal.PlainDateTime.compare(dt,d)===1",
        "Temporal.PlainYearMonth.compare(new Temporal.PlainYearMonth(2024,2,'iso8601',29),'2024-02')===1",
        "const z=new Temporal.ZonedDateTime(-1n,'US/Eastern'); z.equals(z.withTimeZone('America/New_York')) && !z.equals(z.withTimeZone('-05:00'))",
        "Temporal.ZonedDateTime.compare(z,z.withTimeZone('Asia/Tokyo'))===0 && Temporal.Instant.compare(z,'1970-01-01T00:00Z')===-1",
        "Temporal.Duration.from(new Temporal.Duration(0,0,0,1,24)).hours===24",
    ] {
        check(&realm, script);
    }
}

/// The pinned tzdb gives these four US rule sets their own zone identities.
/// Equality uses the primary identifier even when current offsets coincide.
#[test]
fn distinct_primary_zones() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        check(
            &realm,
            "
            const early = Temporal.Instant.from('1840-01-01T00:00Z');
            function distinct(id, region, link, historical) {
                const z = new Temporal.ZonedDateTime(0n, id);
                const city = z.withTimeZone(region);
                return z.offset === city.offset && !z.equals(city) &&
                    city.equals(z.withTimeZone(link)) &&
                    Temporal.ZonedDateTime.compare(z, city) === 0 &&
                    early.toZonedDateTimeISO(id).offset === z.offset &&
                    early.toZonedDateTimeISO(region).offset === historical;
            }
            distinct('CST6CDT', 'America/Chicago', 'US/Central', '-05:50:36') &&
            distinct('EST5EDT', 'America/New_York', 'US/Eastern', '-04:56:02') &&
            distinct('MST7MDT', 'America/Denver', 'US/Mountain', '-06:59:56') &&
            distinct('PST8PDT', 'America/Los_Angeles', 'US/Pacific', '-07:52:58')
        ",
        );
    }
}

/// Updates merge coupled calendar fields and retain omitted clock fields.
/// The source instance remains unchanged.
#[test]
fn property_bags() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const d=Temporal.PlainDate.from({year:2024,monthCode:'M02',day:99}); d.day===29 && d.with({ year: 2023 }).day===28 && d.with({ month: 12 }).monthCode==='M12'",
        "Temporal.PlainTime.from({hour:1e300,minute:-123,second:5.9}).toString()==='23:00:05'",
        "Temporal.PlainMonthDay.from({year:4e20,month:2,day:29}).day===29",
        "const md=d.toPlainMonthDay(); md.toPlainDate({ year: 2023 }).day===28 && md.with({ year: 2024 }).equals(md)",
        "d.toPlainYearMonth().toPlainDate({ day: 31 }).day===29",
        "const j=Temporal.PlainDate.from({calendar:'japanese',era:'reiwa',eraYear:1,month:5,day:1}); j.year===2019 && j.with({ month: 4 }).era==='heisei'",
        "const t=d.toPlainDateTime({ minute: 9 }); t.with({ hour: 1 }).minute===9 && t.withPlainTime().minute===0 && t.withPlainTime('12:00').hour===12",
        "const z=d.toZonedDateTime({timeZone:'+01:00',plainTime:{ hour: 8 }}); z.hour===8 && z.withPlainTime().hour===0 && d.toZonedDateTime(z).offset==='+01:00'",
        "const fold=Temporal.ZonedDateTime.from('2024-11-03T01:00-05:00[US/Eastern]'); fold.with({ minute: 15 }).offset==='-05:00' && fold.withPlainTime('01:15').offset==='-04:00'",
        "Temporal.Duration.from({months:1,minutes:2}).with({ months: 3 }).toString()==='P3MT2M'",
    ] {
        check(&realm, script);
    }
}

/// Field getters run alphabetically and each conversion completes before
/// the next read. Options are observable even on an otherwise direct copy.
#[test]
fn field_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(&realm,"
        let log='';
        function n(mark,value){log+=mark;return {valueOf(){log+='.';return value}}}
        function s(mark,value){log+=mark;return {toString(){log+='.';return value}}}
        const z=Temporal.ZonedDateTime.from({
            get calendar(){log+='C';return 'gregory'},
            get year(){return n('Y',2024)}, get monthCode(){return s('B','M01')},
            get day(){return n('D',1)}, get era(){return s('E','ce')}, get eraYear(){return n('e',2024)},
            get hour(){return n('H',1)}, get microsecond(){return n('u',0)},
            get millisecond(){return n('l',0)}, get minute(){return n('m',0)}, get month(){return n('M',1)},
            get nanosecond(){return n('N',0)}, get second(){return n('S',0)},
            get offset(){return s('O','+00:00')}, get timeZone(){log+='Z';return 'UTC'}
        },{get overflow(){return s('v','reject')},get offset(){return s('o','reject')},
           get disambiguation(){return s('d','compatible')} });
        z.hour===1 && log==='CD.E.e.H.u.l.m.M.B.N.O.S.ZY.d.o.v.'");
    check(
        &realm,
        "log=''; Temporal.ZonedDateTime.from(z,{
        get disambiguation(){log+='d'},get offset(){log+='o'},get overflow(){log+='v'}
    }).equals(z) && log==='dov'",
    );
    check(
        &realm,
        "log=''; const u=Temporal.ZonedDateTime.from(z).with({
         get calendar(){log+='c'},get timeZone(){log+='t'},get hour(){return n('H',2)},
         get minute(){return n('m',7)}}); log==='ctH.m.' && u.minute===7",
    );
    check(
        &realm,
        "log=''; Temporal.PlainDate.compare(
         {get day(){return n('L',1)},month:2,year:2024},
         {day:1,month:2,get year(){return n('R',2024)}})===0 && log==='L.R.'",
    );
}

/// Errors intrinsic to a supplied field interrupt the next read.
/// Missing fields and date inconsistencies are resolved after the options.
#[test]
fn error_order() {
    let realm = Realm::new(&Local, &Policy::default());
    for (expr, expected) in [
        (
            "Temporal.PlainDate.from({day:0,get month(){throw 42}})",
            "e instanceof RangeError",
        ),
        (
            "Temporal.PlainDate.from({monthCode:'bad',get year(){throw 42}})",
            "e instanceof RangeError",
        ),
        (
            "Temporal.PlainDate.from({monthCode:{toString(){return 1}},get year(){throw 42}})",
            "e instanceof TypeError",
        ),
        (
            "Temporal.PlainDate.from({ year: 2024 }, {get overflow(){throw 42}})",
            "e===42",
        ),
        (
            "Temporal.PlainDate.from({monthCode:'M12',month:1,day:1,year:2024},{get overflow(){throw 42}})",
            "e===42",
        ),
        (
            "Temporal.PlainDate.from('2024-02-31',{get overflow(){throw 42}})",
            "e instanceof RangeError",
        ),
        (
            "Temporal.PlainTime.from({minute:{valueOf(){}}},{get overflow(){throw 42}})",
            "e instanceof RangeError",
        ),
        (
            "Temporal.PlainTime.from({}, {get overflow(){throw 42}})",
            "e instanceof TypeError",
        ),
        (
            "Temporal.PlainTime.from({ hour: -1 },{overflow:'reject'})",
            "e instanceof RangeError",
        ),
        (
            "Temporal.Duration.from({days:1.5,get hours(){throw 42}})",
            "e instanceof RangeError",
        ),
        (
            "Temporal.ZonedDateTime.from({get year(){throw 42}})",
            "e instanceof TypeError",
        ),
        (
            "Temporal.ZonedDateTime.from('1900-01-01T00:00+00:09:00[Europe/Paris]')",
            "e instanceof RangeError",
        ),
        (
            "Temporal.Instant.from({toString(){return 123}})",
            "e instanceof TypeError",
        ),
        (
            "Temporal.PlainTime.from('12:00').with({calendar:null,get timeZone(){throw 42}})",
            "e instanceof TypeError",
        ),
        (
            "Temporal.PlainDate.from('-271821-04-19').toPlainDateTime()",
            "e instanceof RangeError",
        ),
    ] {
        check(
            &realm,
            &format!("try{{{expr};false}}catch(e){{{expected}}}"),
        );
    }
}

/// Deeply nested field reads share one native stack. Quota exhaustion
/// bypasses guest exception handlers in either preset.
#[test]
fn nested_fields() {
    let script = "
        let depth=128;
        const input={get minute(){
            if(depth>0){depth--;return Temporal.PlainTime.from(input).minute}
            return 11
        }};
        try {Temporal.PlainTime.from(input).minute===11 && depth===0}
        catch(e) {false}";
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
