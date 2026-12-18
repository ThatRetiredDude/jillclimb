var p = Promise.resolve(0), token = {}, seen = 0;
Object.defineProperty(p, "constructor", {
  get() {
    throw token;
  },
});
async function f() {
  try {
    await p;
  } catch (e) {
    if (e === token) seen = 40;
  }
  return 2;
}
f().then(n => seen += n);
seen;
