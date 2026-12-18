let events = "";
setTimeout(() => {
  events += "a";
  Promise.resolve().then(() => events += "b");
  setTimeout(() => events += "d", 0);
}, 0);
setTimeout(() => events += "c", 0);
Promise.resolve().then(() => events += "j");
let fired = false;
const start = $262.agent.monotonicNow();
setTimeout(() => fired = $262.agent.monotonicNow() >= start + 3, 3);
