let trace = 0, reason = {};
const t = {
  get then() {
    trace = trace * 10 + 3;
    return function(yes, no) {
      trace = trace * 10 + 4;
      no(reason);
      yes(null);
      throw 9;
    };
  },
};
function f() {
  return {
    get done() {
      trace = trace * 10 + 1;
      return done;
    },
    get value() {
      trace = trace * 10 + 2;
      return t;
    },
  };
}
i.next = f;
i.return = f;
i.throw = f;
