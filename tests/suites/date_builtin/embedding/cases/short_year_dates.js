const hints = [];
const input = {
  [Symbol.toPrimitive](hint) {
    hints.push(hint);
    return hint === "string" ? "12/31/69" : "69 dEc 31";
  },
};
const parsed = Date.parse(input);
const constructed = new Date(input).getTime();
hints.join() === "string,default"
  && parsed === -86400000 && constructed === parsed
  && new Date("0/1/1").getUTCFullYear() === 2000
  && Date.parse("1 JAN 50") === -631152000000
  && new Date("4/30/49").getUTCFullYear() === 2049
  && new Date("0049-04-30").getUTCFullYear() === 49
  && Date.parse("275760/9/13") === 8640000000000000
  && Number.isNaN(Date.parse("275760/9/14"))
  && Number.isNaN(new Date("31/1/70").getTime());
