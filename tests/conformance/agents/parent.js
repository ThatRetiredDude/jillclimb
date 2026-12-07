// Marshal strings and Int32/BigInt broadcast tags without generating source
// from messages. Capture the pristine helpers before running any guest code.
(function(agent) {
    "use strict";
    const bind = agent.bind;
    const send = agent.broadcast;
    const next = agent.getReport;
    const unit = agent.unit;
    const char = String.fromCharCode;
    // atomicsHelper uses this host task queue if present. Its fallback
    // continually enqueues microtasks, starving external notifications.
    globalThis.setTimeout = agent.schedule;
    delete agent.schedule;
    delete agent.bind;
    delete agent.unit;

    agent.broadcast = function broadcast(buffer, id) {
        const tag = typeof id === "bigint" ? `${id}` : id | 0;
        // The host distributes a grant only after the interpreter has
        // committed the attachment and a fresh argument check confirms it.
        bind(buffer);
        send(buffer, tag);
    };
    agent.getReport = function getReport() {
        if (!next()) return null;
        let message = "";
        for (let u = unit(); u !== null; u = unit()) {
            message += char(u);
        }
        return message;
    };
})($262.agent);
