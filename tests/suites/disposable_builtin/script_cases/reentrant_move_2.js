const s = new DisposableStack();
const x = {
  get [Symbol.dispose]() {
    s.dispose();
    return function() {
      throw 1;
    };
  },
};
s.use(x) === x && s.disposed && s.dispose() === undefined;
