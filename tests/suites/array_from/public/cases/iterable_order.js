let trace = 0, source = {}, dest = {}, nth = 0, seen;
function mark(x) {
  trace = 10 * trace + x;
}
let iterator = {
  get next() {
    mark(4);
    return function() {
      mark(5);
      if (++nth === 2) return { done: true };
      return { value: seen };
    };
  },
};
function iter() {
  mark(3);
  seen = this;
  return iterator;
}
Object.defineProperty(source, Symbol.iterator, {
  configurable: true,
  get: function() {
    mark(1);
    return iter;
  },
});
function C() {
  if (arguments.length !== 0) throw 1;
  mark(2);
  Object.defineProperty(source, Symbol.iterator, { value: 7 });
  return dest;
}
let result = Array.from.call(C, source, function(v, i) {
  mark(6);
  return this === dest && arguments.length === 2 && i === 0 && v === source;
}, dest);
result === dest && result[0] && result.length === 1 && trace === 1234565;
