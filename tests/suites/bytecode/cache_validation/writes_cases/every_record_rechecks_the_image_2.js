export function answer(n) {
  return n + "🪁".length;
}
export { answer as alias };
if (answer(40) !== 42) throw 7;
