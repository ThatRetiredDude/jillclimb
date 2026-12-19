const g = new WebAssembly.Global({ value: "i64" }, 71n);
let refused = false;
try {
  g.value;
} catch (error) {
  refused = error === null;
}
refused && g.value === 71n;
