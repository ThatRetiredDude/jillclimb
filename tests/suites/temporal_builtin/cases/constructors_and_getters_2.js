const t = new Temporal.PlainTime(1, 2, 3, 4, 5, 6);
t.hour === 1 && t.millisecond === 4 && t.microsecond === 5
  && t.nanosecond === 6;
