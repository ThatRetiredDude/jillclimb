const rx = /a/;
let log = "";
const candidate = Proxy.revocable(function() {}, {
  construct() {
    log += "M";
    return {
      exec() {
        return null;
      },
    };
  },
});
rx.constructor = { [Symbol.species]: candidate.proxy };
Object.defineProperty(rx, "flags", {
  get() {
    log += "F";
    return "";
  },
});
const all = RegExp.prototype[Symbol.matchAll];
const ended = all.call(rx, "a").next().done;
candidate.revoke();
let first = false, second = false;
try {
  all.call(rx, "a");
} catch (e) {
  first = e instanceof TypeError;
}
rx.constructor[Symbol.species] = new Proxy(() => {}, {});
try {
  all.call(rx, "a");
} catch (e) {
  second = e instanceof TypeError;
}
ended && first && second && log === "FMF";
