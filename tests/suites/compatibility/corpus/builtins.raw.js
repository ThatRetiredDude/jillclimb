// Parsed integer lexemes must survive the lossy conversion of JSON numbers.
const source = '{"id":9007199254740993,"values":[3,1,4,1,5]}';
const row = JSON.parse(source, (key, value, context) =>
    key === "id" ? BigInt(context.source) : value);
const raw = JSON.rawJSON(row.id.toString());
const id = Symbol("id");
const columns = Object.create(null, {
    [id]: {value: row.id, enumerable: true},
    total: {get() { return this.values.reduce((sum, n) => sum + n, 0); }, configurable: true},
    values: {value: row.values, enumerable: true}
});

// Proxy traps forward to the original target and preserve the supplied receiver.
const {proxy, revoke} = Proxy.revocable(columns, Reflect);
function Record(...values) { this.values = values; }
const Builder = new Proxy(Record, Reflect);
const maximum = new Proxy(Math.max, Reflect);
const groups = Map.groupBy(row.values, x => x % 2);
const unique = new Set(row.values);
const primes = new Set([2, 3, 5]);

// Retain a partially consumed inner iterator and an incomplete final chunk.
const pairs = Iterator.concat([1, 2, 3], [4, 5, 6, 7])
    .filter(x => x % 2).flatMap(x => [x, -x]).map((x, i) => x + i).chunks(3);
const first = pairs.next().value;
const bytes = Uint8Array.fromBase64("AAEC/v8=");
const half = Float16Array.from([1.5, -0, 3.25, -1.25]);
const sparse = [3, , 1, , 2];
const errors = new AggregateError([row, columns], "records", {cause: proxy});
first.join() === "1,0,5" && proxy.total === 14;
