describe("controls", () => {
  test("valid", () => {
    expect(NaN).toBe(NaN);
    expect(-0).not.toBe(0);
    expect({ x: [1] }).toEqual({ x: [1] });
    expect(() => {
      throw new TypeError("a message");
    }).toThrowWithMessage(TypeError, "message");
  });
  test("skipped", () => {
    if (false) expect(1).toBe(1);
  });
  test("swallowed", () => {
    try {
      expect(1).toBe(2);
    } catch {}
  });
  test("missing", () => {
    try {
      expect(1).unknown();
    } catch {}
  });
  test("wrong", () => expect([1]).toEqual([2]));
  test("absent", () => expect({}).not.toHaveGetterProperty("key"));
  test("class", () =>
    expect(() => {
      throw new RangeError("msg");
    }).toThrowWithMessage(TypeError, "msg"));
  test("text", () =>
    expect(() => {
      throw new TypeError("wrong");
    }).toThrowWithMessage(TypeError, "msg"));
  test("no throw", () => expect(() => {}).toThrowWithMessage(TypeError, "msg"));
  test("prerequisite", () => expect(() => ({}).absent()).toThrow(TypeError));
});
