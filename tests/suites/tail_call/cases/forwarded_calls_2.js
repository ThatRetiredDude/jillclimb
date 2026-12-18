f.apply(o, {
  length: 1,
  get 0() {
    effects++;
    return n - 1;
  },
});
