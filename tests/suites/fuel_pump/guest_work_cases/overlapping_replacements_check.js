"xy".replace(rx, template) === "a".repeat(1024) + "xy"
  && calls === 65 && reads === 64;
