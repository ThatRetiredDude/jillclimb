const d = Promise.withResolvers();
d.promise.then();
d.promise.then();
try {
  d.resolve(9);
} catch (e) {
  throw 1;
}
