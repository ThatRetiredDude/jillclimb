const p = RegExp.prototype;
const global = Object.getOwnPropertyDescriptor(p, "global").get;
const r = /a/g;
Object.defineProperty(r, "source", { get: global });
let reads = 0;
const holder = {
  get flags() {
    reads++;
    return "i";
  },
};
Object.defineProperty(holder, "source", { get: global });
let errors = 0;
for (const receiver of [holder, Object.create(p)]) {
  try {
    p.toString.call(receiver);
  } catch (e) {
    if (e instanceof TypeError) errors++;
  }
}
const numbers = { source: -18446744073709551617n, flags: 12n };
p.toString.call(r) === "/true/g" && reads === 0 && errors === 2
  && p.toString.call(numbers) === "/-18446744073709551617/12";
