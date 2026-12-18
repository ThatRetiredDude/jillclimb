let w, reason = {}, d = Promise.withResolvers(), log = 0;
Object.defineProperty(d.promise, "constructor", {
  get() {
    log = 1;
    throw reason;
  },
});
let i = {
  next() {
    return { value: d.promise };
  },
  get return() {
    log = log * 10 + 2;
    throw 7;
  },
};
