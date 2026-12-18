var b = new ArrayBuffer(5, { maxByteLength: 9 }),
  a = new Uint8Array(b),
  dest = new ArrayBuffer(5),
  v = new Uint8Array(dest),
  log = "",
  c = {};
v[1] = 8;
v[2] = 7;
v[4] = 6;
Object.defineProperty(b, "constructor", {
  get: function() {
    if (this === b) log += "c";
    return c;
  },
});
Object.defineProperty(c, Symbol.species, {
  get: function() {
    if (this === c) log += "s";
    return function(n) {
      log += n;
      b.resize(2);
      a[1] = 42;
      return dest;
    };
  },
});
var t = b.slice(
  {
    valueOf: function() {
      log += "i";
      return 1;
    },
  },
  {
    valueOf: function() {
      log += "e";
      return 4;
    },
  },
);
t === dest && log === "iecs3" && v[0] === 42 && v[1] === 8 && v[2] === 7
  && v[4] === 6;
