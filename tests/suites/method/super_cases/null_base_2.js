let n = 0,
  key = {
    toString() {
      n++;
      return "x";
    },
  };
let o = {
  __proto__: { x: 1 },
  f() {
    try {
      delete super[key];
    } catch (e) {
      return e.name === "ReferenceError";
    }
  },
};
o.f() && n === 0 && o.x === 1;
