// The wrapper must remember next but look up return on the original receiver.
let closed = "";
function stream(label, values) {
    let at = 0;
    const source = {
        next() {
            if (this !== source) throw "wrong receiver";
            return at < values.length ? {value: values[at++]} : {done: true};
        }
    };
    const wrapped = Iterator.from(source);
    source.next = null;
    source.return = function () {
        if (this !== source) throw "wrong receiver";
        closed += label;
        if (label === "X") throw source;
        return {done: true};
    };
    return wrapped;
}
const key = Symbol("column"), item = {}, name = {toString() { return "__proto__"; }};
const entries = stream("E", [null, [key, item], [name, 1], [name, item]]);
const values = [3, 4, 5, 6];
const columns = Iterator.zip([stream("L", values), stream("R", [7, 8, 9, 10])]);
const broken = stream("X", [item]);

// Save a live stack, not an in-progress disposal. The sync fallback closes
// an iterator even after the asynchronous disposer rejects.
let trace = "", failure;
const resource = {
    [Symbol.asyncDispose]() {
        if (this === resource) trace += "a";
        return Promise.reject(item);
    }
};
const stack = new AsyncDisposableStack();
stack.use(stream("D", []));
stack.adopt(key, k => { trace += "b"; throw k; });
stack.use(resource);
stack.use(null);
resource[Symbol.asyncDispose] = null;
entries.next().value === null && columns.next().value.join() === "3,7" && closed === "";
