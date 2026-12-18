let trace = 0;
function C(e) {
  this.tag = 1;
  e(n => {
    trace = trace * 10 + n;
  }, e => {
    trace = trace * 10 + e;
  });
}
C.race = Promise.race;
C.resolve = function(n) {
  if (this !== C) throw 1;
  C.resolve = null;
  return {
    then: function(yes) {
      if (n === 2) throw 5;
      yes(3);
    },
  };
};
const iterable = {};
iterable[Symbol.iterator] = function() {
  let next = 0;
  return {
    next: () => {
      next += 1;
      return { value: next };
    },
    return: () => {
      trace = trace * 10 + 4;
      throw 6;
    },
  };
};
const result = C.race(iterable);
trace === 345 && result.tag === 1;
