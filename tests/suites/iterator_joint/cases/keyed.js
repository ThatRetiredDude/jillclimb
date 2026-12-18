const s = Symbol("key");
let log = "";
const source = {
  get a() {
    log += "a";
    delete source.b;
    Object.defineProperty(source, "c", { enumerable: true });
    source.late = 4;
    return [];
  },
  b: [],
  c: [3, 4],
  missing: undefined,
  [s]: [6],
};
Object.defineProperty(source, "c", { enumerable: false });
const padding = {
  get a() {
    log += "A";
    return 9;
  },
  get c() {
    log += "C";
  },
  get [s]() {
    log += "S";
    return 7;
  },
};
const h = Iterator.zipKeyed(source, { mode: "longest", padding });
const x = h.next().value, y = h.next().value;
log === "aACS" && Object.getPrototypeOf(x) === null
  && Reflect.ownKeys(x).length === 3
  && x.a === 9 && x.c === 3 && x[s] === 6 && y[s] === 7 && y.c === 4
  && h.next().done;
