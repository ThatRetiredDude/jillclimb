import { allocate } from "./dep.js";
const bytes = await Promise.resolve().then(allocate);
if (bytes !== 67108865) throw new RangeError();
print("Test262:AsyncTestComplete");
