var ready, seen = 0;
var p = new Promise(resolve => ready = resolve);
async function f(x) {
  seen = (await p) + seen * 10 + x;
}
f;
