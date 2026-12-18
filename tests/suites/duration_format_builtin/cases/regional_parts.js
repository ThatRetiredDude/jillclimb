const f = new Intl.DurationFormat("zh-CN");
const parts = f.formatToParts({ days: 3, hours: 1, minutes: 3, seconds: 4 });
const india = new Intl.DurationFormat("en-IN", { style: "long" });
const portuguese = new Intl.DurationFormat("pt-PT", {
  style: "digital",
  fractionalDigits: 3,
});
parts.map(p => p.value).join("") === "3天1小时3分钟4秒"
  && parts.every(p => "unit" in p)
  && india.format({ hours: 12345678 }) === "1,23,45,678 hours"
  && portuguese.format({ years: 1, months: 2, milliseconds: 125 })
    === "1 ano, 2 meses e 0:00:00,125";
