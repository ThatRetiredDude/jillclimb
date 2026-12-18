let n = 0,
  token = {},
  it = (async function*() {
    throw 99;
  })();
let p = Promise.resolve(1);
Object.defineProperty(p, "constructor", {
  get() {
    it.next().then(r => {
      if (r.done) n = n * 10 + 4;
    });
    throw token;
  },
});
it.return(p).then(null, e => {
  if (e === token) n = n * 10 + 2;
});
