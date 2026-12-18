(() => {
  let calls = 0;
  const entries = 2300;
  const it = new Array(entries).values().flatMap(() => {
    ++calls;
    return [];
  });
  return it.next().done && it.next().done && calls === entries;
})();
