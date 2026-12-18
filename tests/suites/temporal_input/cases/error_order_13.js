Temporal.Duration.from({
  days: 1.5,
  get hours() {
    throw 42;
  },
});
