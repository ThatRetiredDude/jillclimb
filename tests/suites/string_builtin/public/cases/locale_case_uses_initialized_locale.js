const first = new Intl.Locale("AZJ");
first[Symbol.toPrimitive] = () => {
  throw "unexpected coercion";
};
let rejected = false;
try {
  "i".toLocaleUpperCase([first, null]);
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && first.language === "az"
  && "i".toLocaleUpperCase([first]) === "\u0130"
  && "I\u0323\u0307".toLocaleLowerCase(first) === "i\u0323";
