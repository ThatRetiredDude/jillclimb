// Raw output and guest callbacks must fit the same native poll stack.
const number = new Number(7);
number.valueOf = () => 8;
const text = new String("x");
text.toString = () => "y";
JSON.stringify(number) === "8"
  && JSON.stringify(text) === "\"y\""
  && JSON.stringify(JSON.rawJSON("1")) === "1"
  && JSON.stringify({
    get item() {
      return JSON.parse({
        toString() {
          return "42";
        },
      }, (_, value, context) => JSON.rawJSON(context.source));
    },
  }) === "{\"item\":42}";
