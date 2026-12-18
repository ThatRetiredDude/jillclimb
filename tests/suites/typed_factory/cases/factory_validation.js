let source = {}, n = 0;
Object.defineProperty(source, Symbol.iterator, {
  get() {
    throw 9;
  },
});
try {
  Uint8Array.from.call(() => {}, source);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  Uint8Array.from(source, null);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  Uint8Array.from(source);
} catch (e) {
  if (e === 9) n++;
}
let a = Uint8Array.from("12");
n === 3 && a.length === 2 && a[0] === 1 && a[1] === 2
  && new Uint8Array("12").length === 12;
