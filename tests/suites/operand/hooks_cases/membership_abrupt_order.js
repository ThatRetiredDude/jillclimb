let effects = 0, checks = 0;
const reason = {};
const pair = Proxy.revocable(
  {},
  {
    has() {
      throw 1;
    },
  },
);
const key = {
  toString() {
    ++effects;
    pair.revoke();
    return "x";
  },
};
try {
  key in null;
} catch (e) {
  if (e instanceof TypeError && effects === 0) ++checks;
}
try {
  key in pair.proxy;
} catch (e) {
  if (e instanceof TypeError && effects === 1) ++checks;
}
const bad = {
  toString() {
    ++effects;
    throw reason;
  },
};
try {
  bad in pair.proxy;
} catch (e) {
  if (e === reason && effects === 2) ++checks;
}
const target = Object.defineProperty({}, "x", { value: undefined });
const hidden = new Proxy(target, {
  has() {
    return false;
  },
});
try {
  "x" in hidden;
} catch (e) {
  if (e instanceof TypeError) ++checks;
}
checks === 4;
