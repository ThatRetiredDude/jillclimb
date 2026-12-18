var b = new ArrayBuffer(3, { maxByteLength: 4 });
var a = new Uint8Array(b);
var from = {
  valueOf: function() {
    b.resize(1);
    return 0;
  },
};
var present = a.includes(undefined, from);
b.resize(3);
present && a.indexOf(undefined, from) === -1;
