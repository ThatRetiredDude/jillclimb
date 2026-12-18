let n = 0;
const o = {
  get f() {
    n = 1;
    return function(a, b, c) {
      if (this !== o || a !== 2 || b !== 3 || c !== 4) throw 1;
      return n;
    };
  },
};
const it = {};
it[Symbol.iterator] = function() {
  n = n * 10 + 3;
  let i = 0;
  return {
    get next() {
      n = n * 10 + 4;
      return function() {
        n = n * 10 + 5;
        if (i++)
          return {
            done: true,
            get value() {
              throw 2;
            },
          };
        return {
          get value() {
            n = n * 10 + 6;
            return 3;
          },
        };
      };
    },
  };
};
(o.f)((n = n * 10 + 2, 2), ...it, (n = n * 10 + 7, 4));
