let seen = "";
const proto = Object.create(Intl.Collator.prototype);
const a = Proxy.revocable(function() {}, {
  get(t, k, receiver) {
    if (k !== "prototype" || receiver !== a.proxy) throw 1;
    seen += "a";
    a.revoke();
    return proto;
  },
});
const settings = {
  get numeric() {
    seen += "n";
    return 1n;
  },
};
const c = Reflect.construct(Intl.Collator, ["en", settings], a.proxy);
const b = Proxy.revocable(function() {}, {
  get(t, k) {
    seen += "b";
    b.revoke();
    return null;
  },
});
let failed = false;
try {
  Reflect.construct(Intl.Collator, ["en", settings], b.proxy);
} catch (error) {
  failed = error instanceof TypeError;
}
failed && seen === "anb" && Object.getPrototypeOf(c) === proto
  && c.compare(9007199254740993n, 9007199254740992n) > 0;
