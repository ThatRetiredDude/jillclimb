Temporal.PlainTime.from("12:00").with({
  calendar: null,
  get timeZone() {
    throw 42;
  },
});
