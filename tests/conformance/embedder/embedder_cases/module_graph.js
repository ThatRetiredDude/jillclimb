import { count, increment } from "./\u0062.js";
export function initial() {
  return 40;
}
if (count !== 40) throw 1;
increment();
if (count !== 41) throw 2;
