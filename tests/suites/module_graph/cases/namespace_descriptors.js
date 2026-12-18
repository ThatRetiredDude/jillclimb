let seen = "",
  dest = {},
  fields = {
    get value() {
      seen += "v";
      return 4;
    },
  };
fails(() => Object.defineProperty(ns, "value", fields), ReferenceError);
fails(
  () => Object.defineProperties(ns, { value: fields, bad: null }),
  TypeError,
);
fails(() => Object.defineProperty(dest, "x", ns), ReferenceError);
fails(() => Object.defineProperties(dest, ns), ReferenceError);
if (seen !== "vv" || Object.keys(dest).length !== 0) throw 2;
let forwarded = new Proxy(ns, {}),
  checked = new Proxy(ns, {
    ownKeys(t) {
      seen += "k";
      return Reflect.ownKeys(t);
    },
    getOwnPropertyDescriptor() {
      seen += "d";
    },
  });
if (Object.getOwnPropertyNames(forwarded)[0] !== "value") throw 3;
fails(() => Object.getOwnPropertySymbols(checked), ReferenceError);
fails(() => Object.hasOwn(checked, "value"), ReferenceError);
if (seen !== "vvkd") throw 4;
export let value = 4;
if (Object.defineProperty(dest, "x", ns) !== dest || dest.x !== 4) throw 5;
if (Object.defineProperties(ns, { value: fields }) !== ns) throw 6;
value = 8;
fails(() => Object.defineProperties(ns, { value: fields }), TypeError);
if (dest.x !== 4 || ns.value !== 8 || seen !== "vvkdvv") throw 7;
