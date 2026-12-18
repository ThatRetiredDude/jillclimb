let o = new Test262Error();
Object.defineProperty(o, "constructor", {
  get() {
    return Test262Error;
  },
});
throw o;
