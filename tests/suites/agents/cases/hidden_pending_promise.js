$262.agent.start(`$262.agent.receiveBroadcast(() => {
            const p = new Promise(() => {});
            Object.setPrototypeOf(p, null);
            $262.agent.leaving();
            return p;
        })`);
$262.agent.broadcast(new SharedArrayBuffer(8));
