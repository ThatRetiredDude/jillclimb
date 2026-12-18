const f = Intl.ListFormat.supportedLocalesOf;
const trap = {
  get localeMatcher() {
    throw 7;
  },
};
let n = 0;
try {
  f(["en", "bad_tag"], trap);
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  f([undefined], trap);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  f([{
    toString() {
      throw 21;
    },
  }], trap);
} catch (e) {
  if (e === 21) n++;
}
try {
  f({
    length: 9007199254740991,
    get 0() {
      throw 22;
    },
  }, trap);
} catch (e) {
  if (e === 22) n++;
}
try {
  f(["zz"], trap);
} catch (e) {
  if (e === 7) n++;
}
try {
  f([], null);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  f([], { localeMatcher: Symbol() });
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  f([], { localeMatcher: { toString() {} } });
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  f([], { localeMatcher: 12n });
} catch (e) {
  if (e instanceof RangeError) n++;
}
n === 9;
