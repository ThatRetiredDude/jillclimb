var a = new BigInt64Array([1n, -7n]), k = Symbol();
a[k] = 3;
var calls = 0;
Object.defineProperty(a, "x", {
  get: function() {
    calls++;
    return 9;
  },
  enumerable: true,
});
Reflect.ownKeys = Reflect.getOwnPropertyDescriptor = function() {
  throw 8;
};
var d = Object.getOwnPropertyDescriptors(a),
  names = Object.keys(a),
  values = Object.values(a);
d[1].value === -7n && d[k].value === 3 && names.length === 3 && names[0] === "0"
  && names[2] === "x" && values[1] === -7n && values[2] === 9 && calls === 1;
