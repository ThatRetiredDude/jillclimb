function f(n) {
  const child = [];
  Object.defineProperty(child, "0", {
    get() {
      return n === 0 ? 0 : 1 + f(n - 1);
    },
  });
  return [n].flatMap(() => child)[0];
}
f(60) === 60;
