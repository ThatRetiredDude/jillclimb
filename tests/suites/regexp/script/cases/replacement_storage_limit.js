const re = {
  flags: "",
  exec() {
    return { length: 10000000, 0: "a" };
  },
};
try {
  RegExp.prototype[Symbol.replace].call(re, "a", "b");
} catch (e) {
  42;
}
