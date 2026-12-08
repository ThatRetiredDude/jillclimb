//! Restore a graph of Temporal objects using two embedding formats.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

const SETUP: &str = "
    const zoned=Temporal.ZonedDateTime.from('2024-11-03T01:30:00.000000001-05:00[US/Eastern]');
    const date=zoned.toPlainDate().withCalendar('japanese');
    const instant=new Temporal.Instant(-1n);
    const time=zoned.toPlainTime();
    function Parent(){}
    const local=Reflect.construct(Temporal.PlainDateTime,[2020,5,6,7],Parent);
    const month=new Temporal.PlainYearMonth(2024,11,'gregory',21);
    const day=new Temporal.PlainMonthDay(2,29,'gregory',2000);
    const span=Temporal.Duration.from({months:5,nanoseconds:9007199254740992});
    const remember=(function(item){return function(){return item}})(span);
    span.link=date;
    date.link=zoned;
    zoned.link=span;
    true
";

const CHECK: &str = "
    remember()===span && span.link===date && date.link===zoned && zoned.link===span &&
    date.calendarId==='japanese' && date.era==='reiwa' && date.eraYear===6 &&
    zoned.hoursInDay===25 && zoned.offset==='-05:00' && zoned.timeZoneId==='US/Eastern' &&
    zoned.nanosecond===1 && zoned.with({ minute: 15 }).offset===zoned.offset &&
    time.equals(zoned) && instant.epochNanoseconds===-1n && instant.epochMilliseconds===-1 &&
    Object.getPrototypeOf(local)===Parent.prototype && Temporal.PlainDateTime.from(local).hour===7 &&
    month.toJSON()==='2024-11-21[u-ca=gregory]' && day.toJSON()==='2000-02-29[u-ca=gregory]' &&
    span.months===5 && span.nanoseconds===9007199254740992
";

/// Restore preserves references, internal slots and derived prototypes.
#[test]
fn restore_slots() {
    let policy = Policy::default();
    let configure = run(compile(&Local, SETUP, CompileOptions::default(), &policy)).unwrap();
    let inspect = run(compile(&Local, CHECK, CompileOptions::default(), &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&configure)).unwrap(),
            Value::Boolean(true)
        );
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(realm.execute(&inspect)).unwrap(), Value::Boolean(true));
        assert_eq!(
            run(restored.execute(&inspect)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Restoring a timestamp cannot grant clock access or extra execution fuel.
#[test]
fn restore_policy() {
    let policy = Policy::default();
    let plain = run(compile(
        &Local,
        "new Temporal.Instant(1n)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let clock = run(compile(
        &Local,
        "try{Temporal.Now.instant()}catch(e){false}",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&plain)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let mut policy = Policy::permissive();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restored.execute(&clock)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
        policy.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restricted.execute(&plain)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
}
