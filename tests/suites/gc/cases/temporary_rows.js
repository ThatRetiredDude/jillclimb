function rows() {
  const list = [];
  for (let i = 0; i < 16000; i++) list[i] = { a: i, b: i + 1 };
  return list[15999];
}
const first = rows();
(async () => {
  await 0;
  await new Promise((resolve) => {
    globalThis.wake = resolve;
  });
  const last = rows();
  return first !== last && first.a === last.a && last.b === 16000;
})();
