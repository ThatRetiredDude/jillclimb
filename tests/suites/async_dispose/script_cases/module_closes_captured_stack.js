const x = globalThis.x = {
  body: {},
  early: {},
  late: {},
  trace: "",
  ok: false,
};
try {
  await using stack = new AsyncDisposableStack();
  x.stack = stack;
  stack.defer(() => {
    x.trace += "F";
    throw x.early;
  });
  stack.adopt(x.late, reason => {
    x.trace += "L";
    return Promise.reject(reason);
  });
  Object.defineProperty(stack, Symbol.asyncDispose, {
    value() {
      x.trace += "?";
    },
  });
  await 0;
  x.trace += "B";
  throw x.body;
} catch (e) {
  x.ok = e instanceof SuppressedError && e.suppressed === x.body
    && e.error instanceof SuppressedError
    && e.error.error === x.early && e.error.suppressed === x.late;
  x.trace += "C";
}
export { x };
