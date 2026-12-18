import { second } from "./dep.js";
const third = $262.createRealm().evalScript("(" + resize + ")(3)");
const last = await Promise.resolve().then(() => resize(4));
if (first !== 1 || second !== 2 || third !== 3 || last !== 4)
  throw new RangeError();
print("Test262:AsyncTestComplete");
