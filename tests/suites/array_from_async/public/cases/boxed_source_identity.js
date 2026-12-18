let ok = false, box;
Object.defineProperty(Number.prototype, "length", {
  get() {
    box = this;
    return 1;
  },
});
Object.defineProperty(Number.prototype, "0", {
  get() {
    return this;
  },
});
Array.fromAsync(-0).then(a => {
  ok = a[0] === box && Object.is(+box, -0);
});
!ok;
