new Temporal.Instant(0n).toString({
  timeZone: new Temporal.ZonedDateTime(5n, "-03:30"),
})
  === "1969-12-31T20:30:00-03:30";
