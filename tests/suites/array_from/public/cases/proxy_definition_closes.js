var token = {},
  closed = 0,
  s = {
    next() {
      return { value: 1 };
    },
    return() {
      closed++;
      throw 9;
    },
  },
  bad = false;
s[Symbol.iterator] = function() {
  return this;
};
function C() {
  return new Proxy(
    {},
    {
      defineProperty() {
        if (bad) throw token;
        return false;
      },
    },
  );
}
var seen = 0;
try {
  Array.from.call(C, s);
} catch (e) {
  if (e instanceof TypeError) seen++;
}
bad = true;
try {
  Array.from.call(C, s);
} catch (e) {
  if (e === token) seen++;
}
seen === 2 && closed === 2;
