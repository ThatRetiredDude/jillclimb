const a = $262.agent;
const block = new SharedArrayBuffer(8, { maxByteLength: 16 });
const v = new Int32Array(block);
a.start(`
            const a = $262.agent;
            a.receiveBroadcast(function(first, id) {
                if (id !== -9007199254740993n || !first.growable) throw 1;
                first.grow(16);
                const view = new Int32Array(first);
                view[3] = 27;
                a.receiveBroadcast(function(second, zero) {
                    if (zero !== 0 || second.byteLength !== 16) throw 2;
                    new Int32Array(second)[3] += 2;
                    a.report(view[3]);
                    a.leaving();
                });
            });
        `);
a.broadcast(block, -9007199254740993n);
a.broadcast(block);
let r;
while ((r = a.getReport()) === null) a.sleep(1);
r === "29" && v[3] === 29;
