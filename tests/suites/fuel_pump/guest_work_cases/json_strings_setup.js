const name = "k".repeat(8192),
  token = "\"" + "💡\\n".repeat(2048) + "\\ud800\"";
const json = "{\"" + name + "\":1,\"" + name + "\":" + token + "}";
let reads = 0, visits = 0;
