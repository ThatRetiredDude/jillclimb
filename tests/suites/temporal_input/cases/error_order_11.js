Temporal.PlainTime.from(
  {},
  {
    get overflow() {
      throw 42;
    },
  },
);
