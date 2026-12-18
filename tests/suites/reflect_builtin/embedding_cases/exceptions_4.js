Reflect.has(null, {
  toString() {
    throw sentinel;
  },
});
