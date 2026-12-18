$262.agent.start(
  `print('Test262:AsyncTestComplete'); $262.agent.report(7); $262.agent.leaving();`,
);
let msg;
while ((msg = $262.agent.getReport()) === null) $262.agent.sleep(1);
msg === "7";
