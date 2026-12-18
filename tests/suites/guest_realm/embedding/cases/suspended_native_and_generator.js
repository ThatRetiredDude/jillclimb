let other = create();
let gen = other.eval("(async function* () { yield [3] })()");
let pending = other.Array.fromAsync(gen);
let seen = 0;
pending.then(a => {
  if (a instanceof other.Array && a[0] instanceof other.Array) seen = a[0][0];
});
pending instanceof other.Promise && seen === 0;
