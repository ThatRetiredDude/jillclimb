const flags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get;
const p = new Proxy(
  { hasIndices: true, global: true, unicodeSets: 1, sticky: true },
  {},
);
let events = "";
const rev = Proxy.revocable(
  {
    get hasIndices() {
      if (this !== rev.proxy) throw 1;
      events += "d";
      rev.revoke();
      return true;
    },
    get global() {
      events += "g";
      return true;
    },
  },
  {},
);
let failed = false;
try {
  flags.call(rev.proxy);
} catch (e) {
  failed = e instanceof TypeError;
}
flags.call(p) === "dgvy" && failed && events === "d";
