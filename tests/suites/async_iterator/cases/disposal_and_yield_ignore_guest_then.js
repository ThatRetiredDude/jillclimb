let w, d = Promise.withResolvers(), trace = 0;
let i = {
  next() {
    return { value: d.promise };
  },
};
Object.defineProperty(d.promise, "then", {
  get() {
    throw 9;
  },
});
