const other = Promise.withResolvers();
source.constructor = {
  [Symbol.species]: function(executor) {
    executor(other.resolve, other.reject);
    return product;
  },
};
observe(other.promise);
source.then(handler) === product;
