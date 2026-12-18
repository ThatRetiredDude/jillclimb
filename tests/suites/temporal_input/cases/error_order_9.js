Temporal.PlainDate.from("2024-02-31", {
  get overflow() {
    throw 42;
  },
});
