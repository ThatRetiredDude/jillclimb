let child = Object.create(ns);
fails(() => {
  for (let k in ns) throw 2;
}, ReferenceError);
fails(() => {
  for (let k in new Proxy(ns, {})) throw 3;
}, ReferenceError);
fails(() => {
  for (let k in child) throw 4;
}, ReferenceError);
export let value = 3;
let seen = "";
for (let k in ns) {
  value++;
  seen += k + ns[k];
}
if (seen !== "value4") throw 5;
Object.defineProperty(child, "value", { value: 7 });
for (let k in child) throw 6;
