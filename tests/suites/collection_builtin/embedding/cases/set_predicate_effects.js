let trace = 0, rejected = false, a = new Set([1]);
let b = {
  get size() {
    trace = 1;
    return {
      valueOf() {
        trace = trace * 10 + 2;
        return 0;
      },
    };
  },
  get has() {
    trace = trace * 10 + 3;
    return () => true;
  },
  get keys() {
    trace = trace * 10 + 4;
    return () => ({
      next() {
        trace = trace * 10 + 5;
        return { value: 1 };
      },
      return() {
        trace = trace * 10 + 6;
        return 0;
      },
    });
  },
};
try {
  a.isDisjointFrom(b);
} catch (e) {
  rejected = e instanceof TypeError;
}
trace === 123456 && rejected;
