// An unrelated exception or an assertion that silently succeeds cannot
// witness a deliberate mismatch. Require the original mjsunit error class.
(function() {
  function rejects(callback) {
    try {
      callback();
    } catch (error) {
      return error instanceof MjsUnitAssertionError;
    }
    return false;
  }

  assertEquals({ nested: [NaN, -0] }, { nested: [NaN, -0] });
  assertThrows(
    () => {
      throw new TypeError("expected");
    },
    TypeError,
    "expected",
  );

  return rejects(() => assertEquals({ nested: [1] }, { nested: [2] }))
    && rejects(() => assertEquals([,], [undefined]))
    && rejects(() => assertEquals(-0, 0))
    && rejects(() => assertArrayEquals([1], [2]))
    && rejects(() =>
      assertDoesNotThrow(() => {
        throw 1;
      })
    )
    && rejects(() => assertFalse(true))
    && rejects(() => assertInstanceof(new TypeError(), SyntaxError))
    && rejects(() => assertSame({}, {}))
    && rejects(() => assertThrows(() => {}))
    && rejects(() =>
      assertThrows(() => {
        throw new TypeError();
      }, SyntaxError)
    )
    && rejects(() =>
      assertThrows(
        () => {
          throw new TypeError("a");
        },
        TypeError,
        "b",
      )
    )
    && rejects(() =>
      assertThrowsEquals(() => {
        throw 1;
      }, 2)
    )
    && rejects(() => assertTrue(false));
})();
