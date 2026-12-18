let log = "";
const s = Symbol(), keys = [s, "a", "b", "gone", "missing"];
const name = k => k === s ? "s" : k;
const source = new Proxy(
  {},
  {
    ownKeys() {
      log += "K";
      return keys;
    },
    getOwnPropertyDescriptor(t, k) {
      log += "D" + name(k);
      if (k === "gone") return;
      return { enumerable: k !== "b", configurable: true, value: 0 };
    },
    get(t, k, r) {
      if (r !== source) throw 1;
      log += "G" + name(k);
      keys[1] = "changed";
      if (k !== "missing") return k === s ? [] : [4];
    },
  },
);
const padding = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== padding) throw 2;
      log += "P" + name(k);
      return 9;
    },
  },
);
const list = Reflect.ownKeys;
Reflect.ownKeys = Reflect.getOwnPropertyDescriptor = Reflect.get = () => {
  throw 3;
};
const h = Iterator.zipKeyed(source, { mode: "longest", padding });
const row = h.next().value;
log === "KDsGsDaGaDbDgoneDmissingGmissingPsPa"
  && row[s] === 9 && row.a === 4 && list(row).length === 2
  && Object.getPrototypeOf(row) === null && h.next().done;
