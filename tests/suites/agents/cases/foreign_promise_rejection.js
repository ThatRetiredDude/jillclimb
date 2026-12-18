$262.agent.start(`$262.agent.receiveBroadcast(() => {
            const p = $262.createRealm().global.Promise.reject(42);
            p.then = function() { throw 99; };
            $262.agent.leaving();
            return p;
        })`);
$262.agent.broadcast(new SharedArrayBuffer(8));
