var a = new Uint8Array(1);
Object.defineProperty(a, "length", {
  get: function() {
    throw 1;
  },
});
a.every(function(v) {
  return v === 0;
});
