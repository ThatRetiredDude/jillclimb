const a = $262.agent;
const block = new SharedArrayBuffer(16);
const words = new Int32Array(block);
a.start(`$262.agent.receiveBroadcast(async block => {
            const wait = Atomics.waitAsync(new BigInt64Array(block), 1, 0n);
            $262.agent.report(wait.async);
            $262.agent.report(await wait.value);
            $262.agent.leaving();
        })`);
a.broadcast(block);
let message;
while ((message = a.getReport()) === null) a.sleep(1);
if (message !== "true") throw 1;
if (Atomics.notify(words, 1) !== 0) throw 2;
if (Atomics.notify(words, 2) !== 1) throw 3;
while ((message = a.getReport()) === null) a.sleep(1);
message === "ok" && Atomics.notify(words, 2) === 0;
