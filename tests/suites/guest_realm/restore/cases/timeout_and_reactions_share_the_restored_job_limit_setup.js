let a = child(), b = child(), log = "";
let view = new Int32Array(new SharedArrayBuffer(4));
a.wait = a.Atomics.waitAsync(view, 0, 0, 2).value;
let gen = a.eval("(async function*(){ yield wait })()");
gen.next().then(r => {
  log += !r.done && r.value === "timed-out" ? "Y" : "!";
});
gen.next().then(r => {
  log += r.done ? "D" : "!";
});
let pair = Proxy.revocable(b.Object, {});
a.wait.then(pair.proxy).catch(e => {
  log += e instanceof a.TypeError ? "A" : "!";
});
let ready = Promise.resolve().then(pair.proxy);
ready.catch(e => {
  log += e instanceof b.TypeError ? "B" : "!";
});
pair.revoke();
