Temporal.PlainTime.from(
  { minute: { valueOf() {} } },
  {
    get overflow() {
      throw 42;
    },
  },
);
