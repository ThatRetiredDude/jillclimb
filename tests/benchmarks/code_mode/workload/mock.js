// The only host service reads a numbered, in-memory UTF-8 buffer. Delay
// means promise turns. This synthetic adapter measures neither tool IO nor
// wall-clock waiting. Expected calls, traces and outputs stay on the host.
((read) => {
  delete globalThis.readFixture;
  const { steps, keys } = JSON.parse(read(0));
  const namesSlot = 1;
  const catalogSlot = 2;
  const replyStart = 3;
  const savedStart = replyStart + steps.length;
  const writes = new Map();
  let writeCount = 0;
  const emissions = [];
  const events = [];
  let next = 0;

  async function dispatch(name, args) {
    const i = next++;
    events.push(["call", i, name, JSON.stringify(args)]);
    const [ticks, reject] = steps[i];
    let turns = 0;
    while (turns < ticks) {
      await Promise.resolve();
      ++turns;
    }
    const reply = JSON.parse(read(replyStart + i));
    if (reject) {
      events.push(["reject", i, turns, reply]);
      throw new Error(reply);
    }
    events.push(["fulfill", i, turns]);
    return reply;
  }

  function lazy(name, initialize) {
    Object.defineProperty(globalThis, name, {
      configurable: true,
      get() {
        const value = initialize();
        Object.defineProperty(globalThis, name, { value, writable: true });
        return value;
      },
    });
  }
  lazy("ALL_TOOLS", () => JSON.parse(read(catalogSlot)));
  lazy("tools", () => {
    const names = JSON.parse(read(namesSlot));
    return Object.fromEntries(
      names.map(name => [name, args => dispatch(name, args)]),
    );
  });

  globalThis.load = key => {
    key = String(key);
    if (writes.has(key)) return JSON.parse(writes.get(key));
    const index = keys.indexOf(key);
    if (index >= 0) return JSON.parse(read(savedStart + index));
  };
  globalThis.store = (key, value) => {
    ++writeCount;
    writes.set(String(key), JSON.stringify(value));
  };
  globalThis.text = value => {
    const text = typeof value === "string" ? value : JSON.stringify(value);
    emissions.push({ type: "text", text });
  };
  globalThis.image = value => emissions.push(JSON.parse(JSON.stringify(value)));
  globalThis.yield_control = async () => {
    emissions.push({ type: "yield" });
  };
  // Only the zero-delay timer control requests a timer. No real clock runs.
  globalThis.setTimeout = callback => {
    Promise.resolve().then(callback);
  };

  // Called only after job drain and sampling. Preserve event order, even
  // when a caught error or reordered settlement has no effect on the output.
  return () => {
    const calls = [];
    let active = 0;
    let peak = 0;
    for (const event of events) {
      if (event[0] === "call") {
        calls.push(event[2]);
        peak = Math.max(peak, ++active);
      } else {
        --active;
      }
    }
    if (active || next !== steps.length) throw Error("incomplete calls");
    if (writeCount !== writes.size) throw Error("duplicate write");
    const saved = {};
    for (const [key, value] of writes) saved[key] = JSON.parse(value);
    return JSON.stringify([peak, events]) + "\n"
      + JSON.stringify({ emissions, writes: saved, calls });
  };
})(readFixture);
