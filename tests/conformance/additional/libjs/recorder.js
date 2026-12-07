// Installed inside test-common.js after its original matcher definitions.
// Count attempts too. A caught assertion failure does not earn credit.
let requested = 0;
let entered = 0;
let returned = 0;
const originalMatcher = Expector.prototype.__doMatcher;
expect = value => {
    ++requested;
    return new Expector(value);
};
Expector.prototype.__doMatcher = function (matcher) {
    ++entered;
    originalMatcher.call(this, matcher);
    ++returned;
};

const top = "__$$TOP_LEVEL$$__";
let suite = top;
describe = (name, body) => {
    suite = name;
    body();
    suite = top;
};
test = (name, body) => {
    requested = 0;
    entered = 0;
    returned = 0;
    let status = "throw";
    let detail = "";
    try {
        body();
        status = "return";
    } catch (error) {
        detail = String(error);
    }
    print(suite + "\0" + name + "\0" + status + "\0" +
        requested + "\0" + entered + "\0" + returned + "\0" + detail + "\0");
};
