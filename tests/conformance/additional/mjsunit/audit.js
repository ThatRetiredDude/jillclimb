// This runs only on replay, after the unmodified helper and fixture succeeded
// together in another realm. Leave nested mjsunit assertions out of the count.
const mjsunitCount = (function () {
    'use strict';
    const apply = Reflect.apply;
    let depth = 0;
    let count = 0;

    function observe(original) {
        return function () {
            depth++;
            // A thrown assertion deliberately leaves depth nonzero, even if
            // the caller swallows it. Never iterate arguments here because
            // iterator-close temporarily replaces Array.prototype[Symbol.iterator].
            const result = apply(original, this, arguments);
            if (--depth === 0) count++;
            return result;
        };
    }

    assertArrayEquals = observe(assertArrayEquals);
    assertDoesNotThrow = observe(assertDoesNotThrow);
    assertEquals = observe(assertEquals);
    assertFalse = observe(assertFalse);
    assertInstanceof = observe(assertInstanceof);
    assertSame = observe(assertSame);
    assertThrows = observe(assertThrows);
    assertThrowsEquals = observe(assertThrowsEquals);
    assertTrue = observe(assertTrue);
    return () => depth === 0 ? count : -1;
})();
