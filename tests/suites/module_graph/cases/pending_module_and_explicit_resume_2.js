Promise.prototype.then = () => {
  throw 1;
};
wake(42);
