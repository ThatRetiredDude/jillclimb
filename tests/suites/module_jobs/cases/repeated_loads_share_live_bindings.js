import * as ns from "self";
import { x } from "leaf";
export const same = ns;
export let count = x;
export function advance() {
  return ++count;
}
