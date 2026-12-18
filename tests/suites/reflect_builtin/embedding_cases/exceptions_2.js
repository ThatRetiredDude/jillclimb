Reflect.defineProperty(obj, "x", {
  get value() {
    throw sentinel;
  },
});
