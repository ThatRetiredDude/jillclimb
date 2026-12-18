let result = 0;
Object.defineProperty(globalThis, "alias", {
  set: function(f) {
    result = f();
  },
});
true;
