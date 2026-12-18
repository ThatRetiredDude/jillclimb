let p = Promise.reject(null);
Object.setPrototypeOf(p, null);
Object.defineProperty(p, "then", {
  get() {
    throw 1;
  },
});
"text";
