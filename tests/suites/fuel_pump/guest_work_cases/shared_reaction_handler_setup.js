let resolve, calls = 0;
const p = new Promise(r => {
  resolve = r;
});
let handler = x => {
  calls += x;
};
for (let i = 0; i < 96; i++) handler = new Proxy(handler, {});
for (let i = 0; i < 96; i++) p.then(handler);
