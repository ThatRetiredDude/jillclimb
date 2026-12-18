const a = $262.agent;
const block = new SharedArrayBuffer(8);
const v = new Int32Array(block);
v[0] = 13;
globalThis.parentSecret = 17;
for (let i = 0; i < 4; i++) {
  a.start(`
                const a = $262.agent;
                if (typeof parentSecret !== 'undefined' || a.start !== undefined ||
                    a.received !== undefined || a.bind !== undefined) throw 1;
                a.receiveBroadcast(function(block, id) {
                    if (id !== -42 || arguments.length !== 2) throw 2;
                    const v = new Int32Array(block);
                    for (let j = 0; j < 100; j++) Atomics.add(v, 0, 1);
                    a.report(Atomics.add(v, 1, 1));
                    a.leaving();
                });`);
}
a.broadcast(block, -42);
for (let j = 0; j < 100; j++) Atomics.add(v, 0, 1);
const observed = [];
while (observed.length < 4) {
  const r = a.getReport();
  if (r === null) a.sleep(1);
  else observed.push(r);
}
observed.sort().join() === "0,1,2,3" && v[0] === 513 && v[1] === 4
  && a.getReport() === null && a.report === undefined && a.bind === undefined;
