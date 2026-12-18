let s = new AsyncDisposableStack(), done;
s.defer(() => {
  throw 1n;
});
s.adopt(3, v => {
  done = new ArrayBuffer(v);
});
s.use({
  [Symbol.dispose]() {
    throw 2n;
  },
});
s.use(null);
s.defer(() => {
  throw 3n;
});
try {
  s.move().disposeAsync("arg").catch(e => {
    done = e.error === 1n && e.suppressed.error === 2n
      && e.suppressed.suppressed === 3n && done.byteLength === 3;
  });
} catch (e) {
  done = false;
}
