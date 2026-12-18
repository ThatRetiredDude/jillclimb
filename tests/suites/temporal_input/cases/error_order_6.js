Temporal.PlainDate.from(
  { year: 2024 },
  {
    get overflow() {
      throw 42;
    },
  },
);
