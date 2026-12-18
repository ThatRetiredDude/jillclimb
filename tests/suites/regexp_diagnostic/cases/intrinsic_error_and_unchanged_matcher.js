const S = SyntaxError;
SyntaxError = function() {
  throw 1;
};
Object.defineProperty(S.prototype, "message", {
  set(n) {
    throw 2;
  },
});
const re = /x/g;
re.lastIndex = 1;
let first, second;
try {
  re.compile("(?i:x)(a)\\2", "u");
} catch (e) {
  first = e;
}
try {
  new RegExp("\\k<privateName>", "v");
} catch (e) {
  second = e;
}
const d = Object.getOwnPropertyDescriptor(first, "message");
first !== second && first instanceof S && second instanceof S
  && first.message === "invalid backreference"
  && second.message === first.message
  && !d.enumerable && d.writable && d.configurable
  && re.source === "x" && re.flags === "g" && re.lastIndex === 1
  && re.test("-x") && re.lastIndex === 2;
