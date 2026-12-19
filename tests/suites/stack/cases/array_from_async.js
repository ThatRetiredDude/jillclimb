// The indexed path must finish an empty input and reach the first await.
(() => {
  let reads = 0;
  const empty = Array.fromAsync({});
  const first = Array.fromAsync({
    length: 1,
    get 0() {
      ++reads;
      return 42;
    },
  });
  return empty instanceof Promise && first instanceof Promise && reads === 1;
})();
