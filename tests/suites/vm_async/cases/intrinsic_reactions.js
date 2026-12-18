var v = 0, p = Promise.resolve(19);
function fail() {
  throw 0;
}
p.then = fail;
Promise.resolve = fail;
(async () => {
  v = await p;
  v += await 23;
})();
