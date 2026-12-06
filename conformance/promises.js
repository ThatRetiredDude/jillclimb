// Only the Node, Mocha and Sinon calls used by the pinned Promises/A+ tests.
// Run as a non-strict Script. Section 2.2.5 checks sloppy global this binding.
var global = this;
global.adapter = {
    resolved(value) { return Promise.resolve(value); },
    rejected(reason) { return Promise.reject(reason); },
    deferred() {
        const deferred = {};
        deferred.promise = new Promise((resolve, reject) => {
            deferred.resolve = resolve;
            deferred.reject = reject;
        });
        return deferred;
    }
};

// Promise handlers can turn a thrown assertion into an ignored rejection.
let failed = false;
function assert(condition) {
    if (!condition) {
        failed = true;
        throw new Error("Promises/A+ assertion failed");
    }
}
assert.strictEqual = (a, b) => assert(a === b);
assert.notStrictEqual = (a, b) => assert(a !== b);

let sequence = 0;
function spy(implementation) {
    function record(value) {
        record.calls.push({ value, order: ++sequence });
        if (implementation) return implementation.apply(this, arguments);
    }
    record.calls = [];
    record.returns = value => {
        implementation = () => value;
        return record;
    };
    record.throws = reason => {
        implementation = () => { throw reason; };
        return record;
    };
    return record;
}

const modules = {
    assert,
    sinon: {
        spy,
        stub: spy,
        match: { same: value => value },
        assert: {
            calledWith(fn, value) { assert(fn.calls.some(call => call.value === value)); },
            notCalled(fn) { assert(fn.calls.length === 0); },
            callOrder(...handlers) {
                let previous = 0;
                for (const handler of handlers) {
                    assert(handler.calls.length > 0 && handler.calls[0].order > previous);
                    previous = handler.calls[0].order;
                }
            }
        }
    }
};
function require(name) {
    assert(Object.prototype.hasOwnProperty.call(modules, name));
    return modules[name];
}

const cases = [];
let before = [];
let after = [];

function describe(name, register) {
    const parentBefore = before;
    const parentAfter = after;
    before = before.slice();
    after = after.slice();
    register();
    before = parentBefore;
    after = parentAfter;
}
function beforeEach(hook) { before.push(hook); }
function afterEach(hook) { after.unshift(hook); }
function specify(name, run) { cases.push({ run, before, after }); }

let clock = 0;
const timers = [];
function setTimeout(callback, delay) {
    timers.push({ callback, deadline: clock + delay });
}

let selected;
let completed = false;
function startPromiseTest(number, count) {
    assert(cases.length === count);
    selected = cases[number - 1];
    for (const hook of selected.before) hook();
    function done(error) {
        assert(!completed && error === undefined);
        completed = true;
    }
    if (selected.run.length === 0) {
        selected.run();
        done();
    } else {
        selected.run(done);
    }
}

// The host drains Promise jobs before every step. Equal deadlines are FIFO.
function stepPromiseTest() {
    assert(!failed);
    if (timers.length === 0) {
        assert(completed);
        for (const hook of selected.after) hook();
        return "pass";
    }
    timers.sort((a, b) => a.deadline - b.deadline);
    const timer = timers.shift();
    clock = timer.deadline;
    timer.callback();
    return "pending";
}
