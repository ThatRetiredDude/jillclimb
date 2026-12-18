let a = new Uint8Array(1), n = 120;
let src = {
  length: 1,
  get 0() {
    if (--n > 0) a.set(src);
    return a[0] + 1;
  },
};
a.set(src);
a[0] === 120;
