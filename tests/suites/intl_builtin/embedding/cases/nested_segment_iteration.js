const parts = new Intl.Segmenter("en").segment("a\u0301\u{10400}");
const a = parts[Symbol.iterator](), b = parts[Symbol.iterator]();
const sentinel = {};
let first, trace = "";
const match = parts.containing({
  valueOf() {
    trace += "a";
    first = a.next().value;
    first.index = 99;
    return 3;
  },
});
try {
  parts.containing({
    valueOf() {
      trace += b.next().value.index;
      throw sentinel;
    },
  });
} catch (e) {
  if (e === sentinel) trace += "!";
}
const second = a.next(), other = b.next();
const end = a.next(), again = a.next();
trace === "a0!" && first.segment === "a\u0301" && first.index === 99
  && match.index === 2 && match.segment === "\u{10400}"
  && !second.done && !other.done && second.value.index === 2
  && other.value.segment === match.segment && second.value !== match
  && other.value !== second.value && end !== again && end.done && again.done
  && again.value === undefined && b.next().done;
