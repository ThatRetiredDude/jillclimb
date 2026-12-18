// Neither mapper nor close may run again. The source's original next
// method must finish the pending iteration despite its replacement.
const reply = {};
let sent, received;
first.then(r => {
  sent = r;
});
channel.next(reply).then(r => {
  received = r;
});
gate.resolve(reply);
globalThis.check = () =>
  indexed.length === 1 && indexed[0] === reply
  && mapped.length === 1 && mapped[0] === reply
  && thrown === token && denied instanceof TypeError && trace === "mmtf"
  && !sent.done && sent.value === token && received.done
  && received.value === reply;
trace === "mmtf" && !indexed && !mapped && !thrown && !denied;
