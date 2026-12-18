const dt = new Temporal.PlainDateTime(2001, 1, 1, 23);
dt.until(new Temporal.PlainDateTime(2001, 1, 3, 1)).toString() === "P1DT2H";
