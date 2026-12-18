const a = new Int8Array([1, 2]);
let reads = 0;
Object.defineProperty(a, "length", {
  get() {
    ++reads;
    return 4;
  },
});
a.toLocaleString() === "1,2" && reads === 0
  && Array.prototype.toLocaleString.call(a) === "1,2,," && reads === 1;
