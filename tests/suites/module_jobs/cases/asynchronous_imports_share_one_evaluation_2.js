globalThis.calls = 0;
const get = () => import("dep");
const p = get(), q = get();
let seen;
p.then(m => {
  seen = m.n;
});
p;
