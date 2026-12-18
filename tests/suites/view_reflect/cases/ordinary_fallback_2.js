var a = new Uint8Array(1), n = 0;
var k = {
  toString: function() {
    throw 33;
  },
};
try {
  Reflect.has(a, k);
} catch (e) {
  n = e;
}
n === 33;
