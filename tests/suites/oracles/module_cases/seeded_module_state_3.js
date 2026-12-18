import { early } from "./1.mjs";
export function root() {
  return import.meta;
}
log += early === import.meta;
globalThis.finish = () => log += "F" + early.count;
