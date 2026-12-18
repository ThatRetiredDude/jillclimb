const md = d.toPlainMonthDay();
md.toPlainDate({ year: 2023 }).day === 28 && md.with({ year: 2024 }).equals(md);
