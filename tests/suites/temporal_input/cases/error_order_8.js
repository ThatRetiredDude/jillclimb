Temporal.PlainDate.from(
  { monthCode: "M12", month: 1, day: 1, year: 2024 },
  {
    get overflow() {
      throw 42;
    },
  },
);
