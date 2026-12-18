var ok = false, token = {}, closed = false, p = Promise.resolve({});
Object.defineProperty(p, "constructor", {
  get() {
    throw token;
  },
});
var s = {
  next() {
    return p;
  },
  return() {
    closed = true;
  },
};
s[Symbol.asyncIterator] = function() {
  return this;
};
var result = Array.fromAsync(s);
result.then(null, e => {
  ok = e === token && !closed;
});
result instanceof Promise && !ok;
