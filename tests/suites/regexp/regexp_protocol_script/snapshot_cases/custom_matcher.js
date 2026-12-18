(function() {
  let calls = 0, reads = 0, index = 0;
  const hit = {
    get 0() {
      reads++;
      return calls === 1 ? "first" : "";
    },
  };
  function make(rx, flags) {
    if (rx !== src || flags !== "vg") throw 1;
    return src;
  }
  const src = {
    constructor: { [Symbol.species]: make },
    flags: "vg",
    exec(s) {
      if (s !== "🐛" || this !== src) throw 2;
      calls++;
      return calls > 2 ? null : hit;
    },
    get lastIndex() {
      return index;
    },
    set lastIndex(value) {
      index = value;
    },
  };
  const it = RegExp.prototype[Symbol.matchAll].call(src, "🐛");
  const alias = it;
  const first = alias.next().value;
  src.flags = "";
  return function() {
    if (alias !== it || first !== hit) throw 3;
    const second = it.next();
    if (!second.done && second.value !== first) throw 4;
    return 1000 * calls + 100 * reads + 10 * index + (second.done ? 1 : 0);
  };
})();
