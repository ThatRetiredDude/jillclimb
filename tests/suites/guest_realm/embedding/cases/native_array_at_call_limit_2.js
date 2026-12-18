let called = false;
Object.defineProperty(Array.prototype, "then", {
  get() {
    called = true;
  },
});
make({ length: 0 });
