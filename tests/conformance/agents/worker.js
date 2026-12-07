// The worker receives a local wrapper around the original live data block.
(function(agent) {
    "use strict";
    const receive = agent.receiveBroadcast;
    const maximum = agent.maximum;
    const bind = agent.bind;
    const tag = agent.tag;
    const unit = agent.unit;
    const received = agent.received;
    const completed = agent.completed;
    const rejected = agent.rejected;
    const report = agent.report;
    const Shared = SharedArrayBuffer;
    const char = String.fromCharCode;
    const integer = BigInt;
    const then = Function.prototype.call.bind(Promise.prototype.then);
    delete agent.maximum;
    delete agent.bind;
    delete agent.tag;
    delete agent.unit;
    delete agent.received;
    delete agent.completed;
    delete agent.rejected;

    function observe(result) {
        // Native then checks the promise brand across realms and prototypes.
        // Fail closed for other object results whose completion is unclear.
        if (result !== null && (typeof result === "object" || typeof result === "function")) {
            then(result, completed, rejected);
        } else {
            completed();
        }
    }

    agent.receiveBroadcast = function receiveBroadcast(callback) {
        const size = receive();
        const limit = maximum();
        const block = limit === null ? new Shared(size) :
            new Shared(size, { maxByteLength: limit });
        bind(block);
        let id = tag();
        if (id === null) {
            let digits = "";
            for (let u = unit(); u !== null; u = unit()) {
                digits += char(u);
            }
            id = integer(digits);
        }
        received(block);
        observe(callback(block, id));
    };
    agent.report = function(message) {
        report(`${message}`);
    };
    // Retained by the host for the top-level script completion. A worker
    // can return a promise from an async IIFE without receiving a broadcast.
    return observe;
})($262.agent);
