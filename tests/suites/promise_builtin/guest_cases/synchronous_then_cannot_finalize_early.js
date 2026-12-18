let calls = 0, values, old;
function C(e) {
  e(v => {
    calls++;
    values = v;
  }, e => {
    throw e;
  });
}
C.allSettled = Promise.allSettled;
C.resolve = function(n) {
  return {
    then: function(yes, no) {
      if (
        yes.length !== 1 || no.length !== 1 || yes.name !== "" || no.name !== ""
      ) throw 1;
      if (n === 1) {
        old = yes;
        no(4);
        yes(n);
      } else {
        yes(5);
        no(n);
      }
      if (calls !== 0) throw 2;
    },
  };
};
C.allSettled([1, 2]);
old(7);
calls === 1 && values.length === 2 && values[0].reason === 4
  && values[1].value === 5;
