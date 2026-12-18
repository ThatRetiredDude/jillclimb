Temporal.PlainDate.from({
  day: 0,
  get month() {
    throw 42;
  },
});
