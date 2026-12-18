let log = "", n = 0;
const source = new Proxy(
  {},
  {
    ownKeys() {
      return ["a", "b", "c"];
    },
    getOwnPropertyDescriptor(t, k) {
      log += k;
      if (k === "c") throw 9;
      return { enumerable: true, configurable: true };
    },
    get(t, k) {
      return {
        return() {
          log += k;
          throw 8;
        },
      };
    },
  },
);
try {
  Iterator.zipKeyed(source);
} catch (e) {
  if (e === 9) n++;
}
const bad = new Proxy(
  {},
  {
    ownKeys() {
      return ["x", "x"];
    },
    getOwnPropertyDescriptor() {
      throw 1;
    },
  },
);
try {
  Iterator.zipKeyed(bad);
} catch (e) {
  if (e instanceof TypeError) n++;
}
const revoked = Proxy.revocable({}, {});
revoked.revoke();
try {
  Iterator.zipKeyed(revoked.proxy);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  Iterator.concat(revoked.proxy);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  Iterator.zip([], revoked.proxy);
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 5 && log === "abcba";
