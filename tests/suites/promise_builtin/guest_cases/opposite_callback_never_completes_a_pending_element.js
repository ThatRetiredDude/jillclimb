let yes, no, last, calls = 0, result;
function C(e) {
  e(xs => {
    calls++;
    result = xs;
  }, () => {});
}
C.allSettled = Promise.allSettled;
C.resolve = n => ({
  then(a, b) {
    if (n === 0) {
      yes = a;
      no = b;
    } else { last = b; }
  },
});
C.allSettled([0, 1]);
yes(1);
