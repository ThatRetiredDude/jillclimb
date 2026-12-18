let calls = 0,
  handler = x => {
    calls += x;
  };
const p = Promise.resolve(1);
for (let i = 0; i < 4224; i++) handler = new Proxy(handler, {});
