try {
  z.toString({
    calendarName: "bad",
    get offset() {
      throw 46;
    },
  });
  false;
} catch (e) {
  e instanceof RangeError;
}
