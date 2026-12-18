const box = new String("value");
box.toString = () => 9007199254740993n;
if (JSON.stringify(box) !== "\"9007199254740993\"") throw 1;
const obj = { "9007199254740993": 2, other: 3 };
if (
  JSON.stringify(obj, [box, box], box)
  !== "{\n9007199254\"9007199254740993\": 2\n}"
) throw 2;
const number = new Number(0);
number.valueOf = () => 9007199254740993n;
let typed = false;
try {
  JSON.stringify(null, null, number);
} catch (e) {
  typed = e instanceof TypeError;
}
typed;
