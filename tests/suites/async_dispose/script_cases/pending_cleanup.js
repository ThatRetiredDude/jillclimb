const s = new AsyncDisposableStack(), gate = Promise.withResolvers();
let moved, trace = "", result;
s.use({
  [Symbol.dispose]() {
    trace += "s";
    return {
      get then() {
        throw 99;
      },
    };
  },
});
s.adopt(gate.promise, p => {
  trace += "p";
  return p;
});
s.use({
  get [Symbol.asyncDispose]() {
    moved = s.move();
    result = moved.disposeAsync();
    return () => {
      trace += "late";
    };
  },
});
result.then(() => {
  trace += "!";
});
