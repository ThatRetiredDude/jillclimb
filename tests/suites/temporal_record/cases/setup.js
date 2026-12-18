const zoned = Temporal.ZonedDateTime.from(
  "2024-11-03T01:30:00.000000001-05:00[US/Eastern]",
);
const date = zoned.toPlainDate().withCalendar("japanese");
const instant = new Temporal.Instant(-1n);
const time = zoned.toPlainTime();
function Parent() {}
const local = Reflect.construct(
  Temporal.PlainDateTime,
  [2020, 5, 6, 7],
  Parent,
);
const month = new Temporal.PlainYearMonth(2024, 11, "gregory", 21);
const day = new Temporal.PlainMonthDay(2, 29, "gregory", 2000);
const span = Temporal.Duration.from({
  months: 5,
  nanoseconds: 9007199254740992,
});
const remember = (function(item) {
  return function() {
    return item;
  };
})(span);
span.link = date;
date.link = zoned;
zoned.link = span;
true;
