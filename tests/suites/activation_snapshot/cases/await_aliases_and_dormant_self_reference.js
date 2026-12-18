let log = "", gate = Promise.withResolvers();
const self = (async () => {
  await 0;
  await self;
  log += "x";
})();
const first = (async n => {
  log += "a";
  return n + await gate.promise;
})(3);
const second = (async () => {
  try {
    return await gate.promise;
  } finally {
    log += "b";
  }
})();
first.then(n => log += n);
second.then(n => log += n);
log === "a";
