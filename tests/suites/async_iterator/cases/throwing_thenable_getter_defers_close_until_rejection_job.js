let w,
  log = 0,
  reason = {},
  v = {
    get then() {
      log = 1;
      throw reason;
    },
  };
let i = {
  next() {
    return { value: v };
  },
  return() {
    log = 7;
  },
};
