function descend(n) {
  if (n > 0) return 1 + descend(n - 1);
  $262.agent.sleep(1);
  return 5;
}
$262.agent.start("$262.agent.report(2); $262.agent.leaving()");
setTimeout(() => {
  if (descend(300) !== 305) throw 1;
}, 0);
let r;
while ((r = $262.agent.getReport()) === null) $262.agent.sleep(1);
r === "2" && descend(200) === 205;
