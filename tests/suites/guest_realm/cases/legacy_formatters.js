var g = child().global;
var D = Intl.DateTimeFormat, F = g.Intl.DateTimeFormat, G = g.Intl.NumberFormat;
var local = Object.create(D.prototype), foreign = Object.create(F.prototype);
var other = Object.create(G.prototype), own = Object.getOwnPropertySymbols;
var p = D.call(local, "en", { year: "numeric" });
var n = G.call(other, "en", { maximumFractionDigits: 0 });
var primaryKey = own(p)[0], remoteKey = own(n)[0], log = "";
var obj = new Proxy(foreign, {
  getPrototypeOf(t) {
    log += "p";
    return F.prototype;
  },
  defineProperty(t, k, d) {
    log += "d";
    if (k !== remoteKey || Object.getPrototypeOf(d.value) !== F.prototype)
      throw 1;
    return Reflect.defineProperty(t, k, d);
  },
  get(t, k, r) {
    log += "g";
    return Reflect.get(t, k, r);
  },
});
var q = F.call(obj, "en", {
  get year() {
    log += "y";
    return "numeric";
  },
});
var resolved = F.prototype.resolvedOptions.call(q);
var localGet = Object.getOwnPropertyDescriptor(D.prototype, "format").get;
var foreignGet = Object.getOwnPropertyDescriptor(F.prototype, "format").get;
var first = localGet.call(foreign[remoteKey]),
  second = foreignGet.call(p[primaryKey]);
var decoy = Object.create(F.prototype), err;
Object.defineProperty(decoy, primaryKey, { value: p[primaryKey] });
try {
  F.prototype.resolvedOptions.call(decoy);
} catch (e) {
  err = e;
}
p === local && q === obj && n === other && primaryKey !== remoteKey
  && primaryKey.description === remoteKey.description
  && own(foreign)[0] === remoteKey
  && log === "ypdpg" && resolved.year === "numeric"
  && Object.getPrototypeOf(resolved) === g.Object.prototype
  && Object.getPrototypeOf(first) === Function.prototype
  && first === foreignGet.call(q)
  && Object.getPrototypeOf(second) === g.Function.prototype
  && second === p.format
  && first(0) === "1970" && second(0) === "1970" && n.format(3) === "3"
  && err instanceof g.TypeError && !(err instanceof TypeError);
