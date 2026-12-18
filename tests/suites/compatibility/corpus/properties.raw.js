// Property-key conversion and inherited accessors must use the original receiver.
const name = Symbol("field");
let lookups = 0;
const key = { [Symbol.toPrimitive]() { lookups++; return name; } };
const parent = {
    get [Symbol.toStringTag]() { return this.kind; },
    get [name]() { return this.n; },
    set [name](value) { this.n = value; }
};
const item = Object.create(parent, {
    n: {value: 40, writable: true},
    kind: {value: "Record"}
});
const get = item.__lookupGetter__(key);
const set = item.__lookupSetter__(key);
const failure = new SyntaxError("record", {cause: item});
const wrapper = new Proxy(item, Reflect);

// Integer-indexed properties can disappear and reappear on the same exotic object.
const block = new ArrayBuffer(16, {maxByteLength: 32});
const floats = new Float32Array(block);
floats.set([NaN, -0, 2, 2]);
const last = floats.subarray(2, 4);
const descriptor = Reflect.getOwnPropertyDescriptor(floats, 2);
const immutable = new Uint8Array([9, 8]).buffer.transferToImmutable();
const view = new Uint8Array(immutable);
block.resize(8);
lookups === 2 && last.length === 0 && /([a-z]+)-(\d+)/.test("<abc-123>");
