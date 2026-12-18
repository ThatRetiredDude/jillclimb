let b = new ArrayBuffer(1);
let a = new Uint8Array(b);
let k = {
  toString: function() {
    b.transfer();
    return "0";
  },
};
delete a[k] && a[0] === undefined;
