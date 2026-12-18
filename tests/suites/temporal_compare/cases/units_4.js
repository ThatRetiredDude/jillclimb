cmp({ months: 1 }, "P29D", {
  relativeTo: new Temporal.PlainDateTime(2024, 1, 31, 23),
}) === 0;
