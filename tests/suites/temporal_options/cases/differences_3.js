const date = new Temporal.PlainDate(2024, 2, 28);
date.until(new Temporal.PlainDate(2024, 3, 1)).days === 2;
