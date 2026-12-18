import { trace } from "./dep.js";
Promise.resolve().then(() => trace.push("before"));
await 1;
trace.push("middle");
Promise.resolve().then(() => trace.push("after"));
await 2;
if (trace.join("|") !== "dep|before|middle|after") throw new Error();
print("Test262:AsyncTestComplete");
