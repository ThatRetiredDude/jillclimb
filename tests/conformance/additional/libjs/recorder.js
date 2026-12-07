// Installed inside test-common.js after its original matcher definitions.
// Count attempts too. A caught assertion failure does not earn credit.
let requested = 0;
let entered = 0;
let returned = 0;
let active = false;
let closed = false;
const report = print;
const originalMatcher = Expector.prototype.__doMatcher;
const originalExpect = Expector.prototype.__expect;
expect = value => {
    if (!active) report("expect outside a test");
    ++requested;
    return new Expector(value);
};
Expector.prototype.__doMatcher = function (matcher) {
    if (!active) report("matcher outside a test");
    ++entered;
    originalMatcher.call(this, matcher);
    ++returned;
};
Expector.prototype.__expect = function (value, details) {
    if (!active) report("precondition outside a test");
    return originalExpect.call(this, value, details);
};

const top = "__$$TOP_LEVEL$$__";
let suite = top;
// This profile records synchronous callbacks. Do not invoke a guest
// getter to infer whether an unobserved return value is a thenable.
function checkReturn(value) {
    if ((typeof value === "object" && value !== null) || typeof value === "function")
        report("unverified callback return");
}
describe = (name, body) => {
    if (closed) report("late suite");
    suite = name;
    checkReturn(body());
    suite = top;
};
test = (name, body) => {
    if (closed) report("late test");
    requested = 0;
    entered = 0;
    returned = 0;
    let status = "throw";
    let detail = "";
    active = true;
    try {
        checkReturn(body());
        status = "return";
    } catch (error) {
        detail = String(error);
    }
    active = false;
    report(suite + "\0" + name + "\0" + status + "\0" +
        requested + "\0" + entered + "\0" + returned + "\0" + detail + "\0");
};

// The host closes registration after the script and before its queued jobs.
return () => { closed = true; return closed; };
