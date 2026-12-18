Object.defineProperty(Test262Error.prototype, "constructor", {
  get() {
    return Test262Error;
  },
});
throw new Test262Error();
