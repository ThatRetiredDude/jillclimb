var observed = false;
(() => {
  let pair;
  new Promise((resolve, reject) => {
    pair = [resolve, reject];
    resolve();
  });
  const source = Promise.resolve();
  source.constructor = {
    [Symbol.species]: class {
      constructor(executor) {
        executor(pair[0], pair[1]);
      }
    },
  };
  source.then(() => {
    observed = true;
  });
})();
!observed;
