let v = 0;
Object.defineProperty(globalThis, "tmp", {
  get: function() {
    return v;
  },
  set: function(n) {
    v = this === globalThis ? n : -1;
  },
});
tmp = 7;
typeof tmp === "number" && tmp === 7;
