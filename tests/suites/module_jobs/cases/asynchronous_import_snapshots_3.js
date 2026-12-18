globalThis.calls = 0;
globalThis.reason = {};
const get = () => import("dep");
let a, b;
const got = x => {
  a = x;
};
get().then(got, got);
