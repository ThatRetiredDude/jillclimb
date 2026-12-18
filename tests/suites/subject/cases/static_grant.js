import { read } from "./child";
export let n = 0;
Promise.resolve().then(() => n++);
await 0;
if (read() !== 1) throw n;
