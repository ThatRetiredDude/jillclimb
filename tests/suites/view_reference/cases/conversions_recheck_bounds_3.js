var b = new ArrayBuffer(1);
var a = new Uint8Array(b);
var moved;
a[0] = {
  valueOf: function() {
    moved = b.transfer();
    return 9;
  },
};
a[0] === undefined && new Uint8Array(moved)[0] === 0;
