const a = new AsyncDisposableStack(), b = new DisposableStack();
let n = 0;
const p = a.disposeAsync(), q = a[Symbol.asyncDispose]();
p.then(v => {
  if (v === undefined) n++;
});
a.disposeAsync.call(b).catch(e => {
  if (e instanceof TypeError) n++;
});
p !== q && a.disposed && !b.disposed && n === 0;
