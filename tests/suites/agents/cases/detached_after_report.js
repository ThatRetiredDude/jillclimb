const a = $262.agent;
a.start(`$262.agent.receiveBroadcast(async () => {
            await 0;
            $262.agent.report(11);
            $262.agent.leaving();
            Promise.resolve().then(() => { throw 12 });
        })`);
a.broadcast(new SharedArrayBuffer(0));
let report;
while ((report = a.getReport()) === null) a.sleep(1);
if (report === "11") throw new TypeError();
