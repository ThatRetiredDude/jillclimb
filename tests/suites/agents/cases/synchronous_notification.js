const a = $262.agent;
const block = new SharedArrayBuffer(8);
const words = new Int32Array(block);
if (Atomics.notify(words, 0) !== 0) throw 1;
a.start(`$262.agent.receiveBroadcast(block => {
            const view = new Int32Array(block);
            $262.agent.report(Atomics.wait(view, 0, 0));
            $262.agent.leaving();
        })`);
a.broadcast(block);
let count;
while ((count = Atomics.notify(words, 0)) === 0) a.sleep(1);
let message;
while ((message = a.getReport()) === null) a.sleep(1);
count === 1 && message === "ok" && Atomics.notify(words, 0) === 0;
