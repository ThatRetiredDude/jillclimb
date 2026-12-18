const s = new Intl.Segmenter("en");
const parts = s.segment(123), it = parts[Symbol.iterator]();
const second = parts.containing(1);
let calls = 0;
const probe = {
  toString() {
    calls++;
    return "x";
  },
  valueOf() {
    calls++;
    return 1;
  },
};
function rejected(method, receiver) {
  try {
    method.call(receiver, probe);
    return false;
  } catch (error) {
    return error instanceof TypeError;
  }
}
second.input === "123" && second.index === 1 && second.segment === "2"
  && rejected(s.segment, parts) && rejected(parts.containing, s)
  && rejected(s.resolvedOptions, it) && rejected(parts[Symbol.iterator], it)
  && rejected(it.next, parts) && calls === 0 && it.next().value.index === 0;
