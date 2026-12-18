const s = new Intl.Segmenter("en");
const ignored = {
  [Symbol.toPrimitive]() {
    throw "unexpected conversion";
  },
};
let trace = "";
const arg = {
  [Symbol.toPrimitive](hint) {
    trace += hint;
    return hint === "string" ? "calendar" : 2;
  },
};
const parts = s.segment(arg);
const it = parts[Symbol.iterator](ignored);
const values = Intl.supportedValuesOf({
  [Symbol.toPrimitive](hint) {
    trace += hint;
    const found = parts.containing(arg);
    if (found.segment !== "l" || found.index !== 2) throw "wrong segment";
    return found.input;
  },
});
const first = it.next(ignored).value;
first.index === 0 && first.segment === "c"
  && values.includes("gregory")
  && s.resolvedOptions(ignored).granularity === "grapheme"
  && trace === "stringstringnumber";
