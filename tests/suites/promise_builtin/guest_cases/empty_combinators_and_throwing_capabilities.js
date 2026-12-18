let trace = 0;
function C(e) {
  e(xs => {
    trace = trace * 10 + xs.length + 1;
    throw 2;
  }, n => {
    if (n === 2 || n === 3) {
      trace = 10 * trace + n;
      return;
    }
    const desc = Object.getOwnPropertyDescriptor(n, "errors");
    if (
      desc.value.length === 0 && !desc.enumerable && desc.writable
      && desc.configurable
    ) throw 3;
  });
}
C.resolve = Promise.resolve;
C.all = Promise.all;
C.any = Promise.any;
C.allSettled = Promise.allSettled;
C.all([]);
C.allSettled([]);
C.any([]);
trace;
