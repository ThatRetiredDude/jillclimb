Temporal.PlainDate.from({
  monthCode: "bad",
  get year() {
    throw 42;
  },
});
