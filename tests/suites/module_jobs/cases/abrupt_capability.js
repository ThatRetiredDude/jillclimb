var order = "";
Promise.resolve().then(() => {
  order += "a";
});
(() => {
  const marker = {};
  const source = Promise.resolve();
  source.constructor = {
    [Symbol.species]: class {
      constructor(executor) {
        executor(() => {
          throw marker;
        }, () => {
          throw marker;
        });
      }
    },
  };
  source.then(() => {
    order += "b";
  });
  source.then(() => {
    throw null;
  });
  source.then();
  Promise.resolve().then(() => {
    order += "c";
  });
  return marker;
})();
