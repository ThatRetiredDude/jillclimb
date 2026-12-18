let o = {
  n: 1,
  get [Symbol.unscopables]() {
    delete this.n;
  },
};
with (o) typeof n === "undefined";
