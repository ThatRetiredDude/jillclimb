import { n } from "./0.mjs";
const meta = import.meta;
export function* count() {
  yield n;
  log += meta === import.meta;
  return n;
}
