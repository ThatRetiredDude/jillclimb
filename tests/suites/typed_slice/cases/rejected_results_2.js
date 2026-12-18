var a = new Uint16Array(0), o = {}, log = "";
a.constructor = o;
Object.defineProperty(o, Symbol.species, {
  get: function() {
    throw 8;
  },
});
try {
  a.subarray({
    valueOf: function() {
      throw 4;
    },
  });
} catch (e) {
  log += e;
}
try {
  a.slice();
} catch (e) {
  log += e;
}
log === "48";
