// Create collection pressure during a nested start before resuming the outer call.
let nested;
const outer = new WebAssembly.Instance(image, {
  js: {
    effect(n) {
      if (n !== 0) return n + 1;
      nested = new WebAssembly.Instance(image, {
        js: { effect: (n) => n + 3 },
      });
      for (let i = 0; i < 12000; i++) marker.tmp = { value: i };
      return marker.tmp.value;
    },
  },
});
new Uint8Array(outer.exports.mem.buffer)[9] = 41;
marker;
