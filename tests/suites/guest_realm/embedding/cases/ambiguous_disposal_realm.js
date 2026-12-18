const other = create(), stack = new AsyncDisposableStack();
other.AsyncDisposableStack.prototype.use.call(stack, {
  [Symbol.dispose]() {
    throw 1;
  },
});
try {
  stack.disposeAsync();
} catch (e) {
  throw 2;
}
