let trace = "";
const source = [, 4, 5, 6],
  dest = new Proxy(
    {},
    {
      defineProperty(t, k, d) {
        if (!d.configurable || !d.enumerable || !d.writable) throw 1;
        trace += "d" + k + d.value;
        source[2] = 9;
        return d.value !== 9;
      },
      set() {
        throw 2;
      },
    },
  );
source.constructor = {
  [Symbol.species]: function(n) {
    trace += "s" + n;
    return dest;
  },
};
Reflect.defineProperty = () => {
  throw 3;
};
function visit(x, i) {
  trace += "m" + i;
  return x;
}
try {
  source.map(visit);
} catch (e) {
  if (e instanceof TypeError) trace += "x";
}
source[2] = 5;
try {
  source.filter(visit);
} catch (e) {
  if (e instanceof TypeError) trace += "y";
}
trace === "s4m1d14m2d29xs0m1d04m2d19y";
