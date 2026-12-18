var b = new ArrayBuffer(4, { maxByteLength: 8 }), order = "";
var f = DataView.bind(null);
var offset = {
  valueOf: function() {
    order += "o";
    return 2;
  },
};
var length = {
  valueOf: function() {
    order += "l";
    return 2;
  },
};
Object.defineProperty(f, "prototype", {
  get: function() {
    order += "p";
    b.resize(3);
    return null;
  },
});
try {
  Reflect.construct(DataView, [b, offset, length], f);
  false;
} catch (e) {
  e instanceof RangeError && order === "olp";
}
