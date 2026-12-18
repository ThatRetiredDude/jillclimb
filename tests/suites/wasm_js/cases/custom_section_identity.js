const W = WebAssembly.Module, view = Uint8Array;
// Two sections named U+10000, separated by one named U+FFFD.
const header = [0, 97, 115, 109, 1, 0, 0, 0];
const first = [0, 6, 4, 0xf0, 0x90, 0x80, 0x80, 11];
const other = [0, 5, 3, 0xef, 0xbf, 0xbd, 22];
const last = [0, 6, 4, 0xf0, 0x90, 0x80, 0x80, 33];
const module = new W(new view([...header, ...first, ...other, ...last]));
let reads = 0;
const key = {
  toString() {
    reads++;
    return "\u{10000}";
  },
};
Object.defineProperty(Array.prototype, 0, {
  set() {
    throw 1;
  },
});
const a = W.customSections(module, key);
new view(a[0])[0] = 55;
const b = W.customSections(module, "\u{10000}");
reads === 1 && a.length === 2 && b.length === 2
  && new view(b[0])[0] === 11 && new view(b[1])[0] === 33
  && W.customSections(module, "\ud800").length === 0
  && new view(W.customSections(module, "\ufffd")[0])[0] === 22;
