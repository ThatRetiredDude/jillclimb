import * as leaf from "leaf";
export { leaf };
export let count = start;
export function bump() {
  return ++count;
}
globalThis.link = leaf;
effects += "M";
await new Promise(r => {
  globalThis.wake = r;
});
leaf.root.bump();
effects += "R";
