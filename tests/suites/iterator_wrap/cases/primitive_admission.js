const i = Iterator.from("𝄞x");
let count = 0;
Object.defineProperty(Number.prototype, Symbol.iterator, {
  get() {
    throw 9;
  },
});
for (const v of [undefined, null, 0, false, Symbol()]) {
  try {
    Iterator.from(v);
  } catch (e) {
    if (e instanceof TypeError) count++;
  }
}
String.prototype[Symbol.iterator] = null;
try {
  Iterator.from("s");
} catch (e) {
  if (e instanceof TypeError) count++;
}
count === 6 && i.next().value === "𝄞" && i.next().value === "x"
  && i.next().done;
