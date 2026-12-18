var a = new Uint8Array(0), calls = 0;
Object.defineProperty(a, "constructor", {
  get: function() {
    calls++;
    return undefined;
  },
});
a.filter(() => 1).length === 0 && a.map(() => 1).length === 0 && calls === 2;
