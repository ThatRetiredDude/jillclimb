let o = {
  x: 1,
  get [Symbol.unscopables]() {
    delete this.x;
  },
};
with (o) x === undefined;
