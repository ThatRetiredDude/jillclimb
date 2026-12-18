function run(n) {
  const source = new Proxy(
    {},
    {
      ownKeys() {
        return ["x"];
      },
      getOwnPropertyDescriptor() {
        return { enumerable: true, configurable: true };
      },
      get() {
        return [n === 0 ? 5 : run(n - 1)];
      },
    },
  );
  return 1 + Iterator.zipKeyed(source).next().value.x;
}
try {
  run(64) === 70;
} catch (e) {
  false;
}
