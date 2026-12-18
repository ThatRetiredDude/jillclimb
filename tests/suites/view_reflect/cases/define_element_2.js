var b = new ArrayBuffer(0, { maxByteLength: 2 });
var a = new Uint8Array(b);
var k = {
  toString: function() {
    b.resize(1);
    return "1";
  },
};
var d = {
  get value() {
    b.resize(2);
    return {
      valueOf: function() {
        return 259;
      },
    };
  },
};
Object.defineProperty(a, k, d) === a && a[1] === 3;
