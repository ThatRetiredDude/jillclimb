let o = {
    k: 1,
    get [Symbol.unscopables]() {
      delete this.k;
    },
  },
  f;
with (o)
  f = () =>
    class {
      [typeof k]() {}
    };
