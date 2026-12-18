let n = 0;
const it = (async function*() {
  return yield 2;
})();
Object.defineProperty(Object.prototype, "then", {
  get() {
    if (this.done === false) {
      n = 1;
      it.next(3).then(r => {
        if (r.done) n = n * 10 + r.value;
      });
    }
  },
});
it.next().then(r => n = n * 10 + r.value);
