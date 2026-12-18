let n = 0;
let o = {
  get x() {
    n += 1;
    return n < 128 ? Reflect.get(o, "x") : n;
  },
};
Reflect.get(o, "x");
