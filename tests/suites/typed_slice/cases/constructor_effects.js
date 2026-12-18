var a = new Int16Array([1, -9, 280, 0]), log = "", owner = {};
var start = {
  valueOf: function() {
    log += "a";
    return 1;
  },
};
var end = {
  valueOf: function() {
    log += "b";
    return -1;
  },
};
Object.defineProperty(a, "constructor", {
  get: function() {
    if (this === a) log += "c";
    return owner;
  },
});
Object.defineProperty(owner, Symbol.species, {
  get: function() {
    if (this === owner) log += "s";
    return function(n) {
      if (n === 2) log += "n";
      return new Uint8ClampedArray([5, 6, 7]);
    };
  },
});
var r = a.slice(start, end);
log === "abcsn" && r.length === 3 && r[0] === 0 && r[1] === 255 && r[2] === 7;
