export let cell = import.meta;
export function get() {
  return import.meta;
}
Promise.resolve().then(() => {
  cell = { n: cell.n };
  log += "D";
});
