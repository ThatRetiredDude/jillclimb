const b = a.toPlainDate();
b.toPlainYearMonth().year === 1970 && b.toPlainMonthDay().day === 1
  && b.toPlainDateTime().hour === 0;
