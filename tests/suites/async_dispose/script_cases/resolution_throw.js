const s = new AsyncDisposableStack(), x = {}, p = Promise.resolve(0);
let stage = 0, caught;
Object.defineProperty(p, "constructor", {
  get() {
    stage++;
    throw x;
  },
});
s.defer(() => {
  stage++;
  throw 1;
});
s.defer(() => p);
s.use(null);
s.disposeAsync().catch(e => {
  caught = e;
});
stage === 2 && caught === undefined;
