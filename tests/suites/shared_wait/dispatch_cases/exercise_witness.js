var mem = new SharedArrayBuffer(8);
var all = new Int32Array(mem), part = new Int32Array(mem, 4, 1);
var seen = 0, reply = "";
var arm = (v => () => {
  seen = 0;
  reply = "";
  let r = Atomics.waitAsync(v, 0, 0);
  if (r.async)
    r.value.then(result => {
      seen++;
      reply = result;
    });
  else reply = r.value;
  return r.async;
})(part);
mem;
