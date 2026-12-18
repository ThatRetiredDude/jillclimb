let seen = false, token = {};
async function* child() {
  yield 1;
  return 2;
}
let it = (async function*() {
  return yield* child();
})();
it.next();
it.return(Promise.reject(token)).then(null, e => {
  seen = e === token;
});
