BigInt.prototype.toString = () => "wrong";
let body = {
  toString() {
    return 9876543210123456789n;
  },
};
Function(body).toString()
  === "function anonymous(\n) {\n9876543210123456789\n}";
