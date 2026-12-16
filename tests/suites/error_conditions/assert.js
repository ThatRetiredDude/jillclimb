// Keep the checks usable in a plain JS shell, without a suite-specific harness.
function check(condition) {
    if (!condition) throw new Error("assertion failed");
}

function throws(type, action) {
    try {
        action();
    } catch (error) {
        if (error instanceof type) return;
        throw error;
    }
    throw new Error("expected " + type.name + " from " + action);
}
