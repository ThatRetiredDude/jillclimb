const g = new WebAssembly.Global({ value: "i32", mutable: true }, 7);
let calls = 0;
const value = {
  valueOf() {
    calls++;
    return 21;
  },
};
let refused = false;
try {
  g.value = value;
} catch (error) {
  refused = error === null;
}
const unchanged = refused && calls === 0 && g.value === 7;
g.value = value;
unchanged && g.value === 21 && calls === 1;
