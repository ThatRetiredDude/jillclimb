// Drain ready jobs before saving. Four native frames must keep the exact
// step that blocked them: two mappers and two closes after different failures.
const gate = Promise.withResolvers(), token = {};
let trace = "", indexed, mapped, thrown, denied;
function source(label) {
    let done = false;
    return {
        [Symbol.asyncIterator]() { return this; },
        next() {
            if (done) return {done: true};
            done = true;
            return {value: token};
        },
        return() { trace += label; return gate.promise; }
    };
}
function map(value) {
    if (value !== token) throw value;
    trace += "m";
    return gate.promise;
}
const input = source("unexpected");
Array.fromAsync.call(null, {0: token, length: 1}, map).then(a => { indexed = a; });
Array.fromAsync(input, map).then(a => { mapped = a; });
input.next = null;
Array.fromAsync(source("t"), v => { throw v; }).catch(e => { thrown = e; });
function Frozen() { return Object.freeze({}); }
Array.fromAsync.call(Frozen, source("f")).catch(e => { denied = e; });

// Unlike a generator still awaiting a value, this one is parked at yield.
async function* receive() {
    const value = yield token;
    return value;
}
const channel = receive();
const first = channel.next();
trace === "";
