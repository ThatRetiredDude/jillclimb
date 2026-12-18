let gate = Promise.withResolvers(), x = {};
async function* make() {
  yield await gate.promise;
}
let g = make(), h = make();
let a = g.next(x), b = h.next(x), c = g.return(x);
let d = (async () => await gate.promise)();
a.then(() => {});
Promise.resolve().then(() => {});
x;
