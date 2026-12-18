const g = d.withCalendar("gregory");
!g.equals(d) && Temporal.PlainDate.compare(g, d) === 0;
