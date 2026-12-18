const local = new Uint8Array([19]);
let observed = 0;
a[0] = 111;
Promise.resolve().then(() => {
  observed = alias[0];
});
