let b = new ArrayBuffer(1, { maxByteLength: 4 }),
  a = new Uint8Array(b),
  order = "";
let src = {
  get length() {
    b.resize(0);
    return 2;
  },
  0: {
    valueOf() {
      order += "a";
      b.resize(3);
      return 5;
    },
  },
  get 1() {
    order += a[1];
    b.transfer();
    return {
      valueOf() {
        order += "b";
        return 6;
      },
    };
  },
};
a.set(src, {
  valueOf() {
    b.resize(3);
    return 1;
  },
}) === undefined
  && order === "a5b" && a.length === 0;
