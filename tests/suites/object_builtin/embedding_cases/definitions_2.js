let target = {}, reason = {}, caught;
try {
  Object.defineProperties(target, {
    first: { value: 1 },
    get bad() {
      throw reason;
    },
  });
} catch (e) {
  caught = e;
}
caught === reason && !Object.hasOwn(target, "first");
