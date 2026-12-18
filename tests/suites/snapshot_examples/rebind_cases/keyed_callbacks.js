const saved = record;
const bound = record.bind(null);
delete globalThis.record;
Object.defineProperty(other, "name", { value: "record" });
other.key = 0;
globalThis.record = other;
Promise.resolve(3).then(bound).then(saved);
