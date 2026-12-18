const a = new Temporal.PlainDate(2019, 4, 30, "japanese");
const b = new Temporal.PlainDate(2019, 5, 1, "JAPANESE");
a.era === "heisei" && a.eraYear === 31 && b.era === "reiwa" && b.eraYear === 1;
