function C() {
  return {
    set length(n) {
      if (n === 1) f(this[0]);
    },
  };
}
Array.fromAsync.call(C, { 0: 3, length: 1 }, x => {
  try {
    return f(x);
  } catch (e) {
    return 99;
  }
});
