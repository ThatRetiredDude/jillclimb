var ok = false, s = {}, a = {}, i = 0, trace = 0, p = Promise.resolve(7);
function mark(v) {
  trace = 10 * trace + v;
}
var iter = {
  get next() {
    mark(3);
    return function() {
      if (this !== iter || arguments.length) throw 1;
      mark(5);
      if (i++)
        return {
          done: true,
          get value() {
            throw 2;
          },
        };
      return {
        then(resolve) {
          mark(6);
          resolve({ value: p });
        },
      };
    };
  },
};
Object.defineProperty(s, Symbol.asyncIterator, {
  get() {
    mark(1);
    return function() {
      mark(2);
      return this === s && iter;
    };
  },
});
Object.defineProperty(s, Symbol.iterator, {
  get() {
    throw 3;
  },
});
function C() {
  mark(4);
  if (arguments.length) throw 4;
  Object.defineProperty(iter, "next", { value: 0 });
  return a;
}
var pending = Array.fromAsync.call(C, s);
pending.then(v => {
  ok = v === a && v.length === 1 && v[0] === p && trace === 1234565;
});
pending instanceof Promise && trace === 12345 && !ok;
