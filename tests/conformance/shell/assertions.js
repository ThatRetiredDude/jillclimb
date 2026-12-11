// Detached assertions count only after the original harness accepted them.
const $checkAssertions = (() => {
    const sameValue = assert.sameValue;
    let count = 0;
    assert.sameValue = function (...args) {
        sameValue.apply(this, args);
        ++count;
    };
    return expected => sameValue(count, expected);
})();
