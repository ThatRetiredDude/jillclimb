const a = $262.agent;
if (a.getReport() !== null) throw 1;
a.start(`
            const a = $262.agent;
            let calls = 0;
            const before = a.monotonicNow();
            a.sleep(3);
            if (a.monotonicNow() - before < 3) throw 2;
            a.report('');
            a.report({toString() { calls++; return String.fromCharCode(0xD800,0) + ');throw 3;'; }});
            a.report(calls);
            a.leaving();
        `);
const read = function() {
  let r;
  while ((r = a.getReport()) === null) a.sleep(1);
  return r;
};
read() === "" && read() === "\ud800\u0000);throw 3;" && read() === "1";
