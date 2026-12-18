const s = new AsyncDisposableStack();
let n = 0;
s.use(null);
s.defer(() => {
  throw 2;
});
s.use(undefined);
s.disposeAsync().catch(x => {
  n = n * 10 + x;
});
s.disposeAsync().then(() => {
  n = 1;
});
