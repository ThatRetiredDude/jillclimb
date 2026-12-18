const a = $262.agent;
const block = new SharedArrayBuffer(8);
const words = new Int32Array(block);
function read() {
  let message;
  while ((message = a.getReport()) === null) a.sleep(1);
  return message;
}
a.start(`$262.agent.receiveBroadcast(async block => {
            const view = new Int32Array(block);
            const pending = Atomics.waitAsync(view, 0, 0);
            $262.agent.report(pending.async);
            if (await pending.value !== 'ok') throw 1;
            const mark = Atomics.add(view, 1, 1);
            $262.agent.report(mark);
            $262.agent.leaving();
            if (mark === 72) Promise.resolve().then(() => { throw 2; });
        });`);
a.broadcast(block);
read() === "true";
