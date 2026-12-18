// A pending return must unwrap its value once, then run finally once.
const token = {};
gate.resolve(token);
globalThis.check = () =>
  closed.done && closed.value === token && cleanups === 1;
!closed && !cleanups && !yielded.done && yielded.value === 1
  && [...inherited].join() === "e,f,g"
  && fresh.next().value === "A" && active.next().value === "B"
  && active.next().done;
