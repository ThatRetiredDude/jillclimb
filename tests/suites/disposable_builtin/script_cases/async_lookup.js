const s = new AsyncDisposableStack();
let n = 0, rejected, thrown;
const x = {
  get [Symbol.asyncDispose]() {
    n++;
    return null;
  },
  get [Symbol.dispose]() {
    n++;
    return function() {};
  },
};
if (s.use(x) !== x || s.use(undefined) !== undefined) throw 1;
const y = {
  [Symbol.asyncDispose]: 0,
  get [Symbol.dispose]() {
    n++;
  },
};
try {
  s.use(y);
} catch (e) {
  rejected = e instanceof TypeError;
}
try {
  s.use({
    get [Symbol.asyncDispose]() {
      throw x;
    },
  });
} catch (e) {
  thrown = e;
}
n === 2 && rejected && thrown === x && !s.disposed;
