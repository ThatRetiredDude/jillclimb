const s = new Intl.Segmenter("en");
const parts = s.segment("ab");
const it = parts[Symbol.iterator]();
let hints = "";
const bad = {
  [Symbol.toPrimitive](hint) {
    hints += hint;
    return Symbol.iterator;
  },
};
function rejected(call, value) {
  try {
    call(value);
    return false;
  } catch (error) {
    return error instanceof TypeError;
  }
}
for (const value of [Symbol.iterator, bad]) {
  if (
    !rejected(x => s.segment(x), value)
    || !rejected(x => parts.containing(x), value)
    || !rejected(x => Intl.supportedValuesOf(x), value)
    || !rejected(x => new Intl.Segmenter("en", { granularity: x }), value)
  )
    throw "expected a TypeError";
}
hints === "stringnumberstringstring"
  && rejected(x => parts.containing(x), 1n) && it.next().value.index === 0;
