const t = d.toPlainDateTime({ minute: 9 });
t.with({ hour: 1 }).minute === 9 && t.withPlainTime().minute === 0
  && t.withPlainTime("12:00").hour === 12;
