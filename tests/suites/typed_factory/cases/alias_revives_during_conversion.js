let b = new ArrayBuffer(3, { maxByteLength: 5 }), a = new Int8Array(b);
function C(n) {
  if (n !== 3) throw 1;
  return a;
}
let r = Uint8Array.from.call(C, [6, 8, 9], function(x, i) {
  if (i === 1) b.resize(1);
  return {
    valueOf() {
      if (i === 2) b.resize(4);
      return x;
    },
  };
});
r === a && r.length === 4 && r[0] === 6 && r[1] === 0 && r[2] === 9;
