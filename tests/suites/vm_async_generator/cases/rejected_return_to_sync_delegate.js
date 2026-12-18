let seen = false,
  it = (async function*() {
    yield* [1, 2];
  })();
it.next();
it.return(Promise.reject(3)).then(null, e => {
  seen = e instanceof TypeError;
});
