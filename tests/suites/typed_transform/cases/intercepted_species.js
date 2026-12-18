var a = new Uint8Array([1, 2]),
  trace = "",
  o = new Proxy(
    {},
    {
      get(t, k, r) {
        if (k !== Symbol.species || r !== o) throw 1;
        trace += "s";
        return Float32Array;
      },
    },
  );
a.constructor = o;
Reflect.get = function() {
  throw 3;
};
var r = a.map(function(x, i) {
  trace += i;
  return x + 0.5;
});
trace === "s01" && r[0] === 1.5 && r[1] === 2.5;
