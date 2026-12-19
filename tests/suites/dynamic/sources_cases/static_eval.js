// Direct eval in a synthetic static block cannot see a caller's arguments.
function capture(secret) {
  class C {
    static {
      this.literal = eval("({ arguments: 41 }).arguments");
      this.read = text => eval(text);
      this.normal = function() {
        return eval("arguments[0]");
      };
      try {
        eval("arguments[0] = 0");
      } catch (error) {
        this.rejected = error instanceof SyntaxError;
      }
    }
    static method() {
      return eval("arguments[0]");
    }
  }
  return { C, secret: () => secret };
}
const saved = capture(42);
