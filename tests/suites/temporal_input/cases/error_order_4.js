Temporal.PlainDate.from({
  monthCode: {
    toString() {
      return 1;
    },
  },
  get year() {
    throw 42;
  },
});
