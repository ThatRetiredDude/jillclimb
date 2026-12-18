let hits = 0;
const obj = {
  n: 1,
  get trap() {
    hits++;
  },
};
obj.self = obj;
const arr = [1, , 3];
const p = new Proxy(
  {},
  {
    ownKeys() {
      hits++;
      return [];
    },
  },
);
Object.defineProperty(globalThis, "trap", {
  enumerable: true,
  get() {
    hits++;
  },
});
globalThis.hits = 10;
{
  let hidden = 3;
}
throw 1;
const later = 2;
