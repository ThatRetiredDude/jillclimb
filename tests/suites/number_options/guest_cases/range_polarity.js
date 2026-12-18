var fmt = new Intl.NumberFormat("pt-PT-u-nu-arab");
fmt.formatRange(-2, -5) === fmt.format(-2) + " - " + fmt.format(-5)
  && fmt.formatRange(-2, 5) === fmt.format(-2) + " - " + fmt.format(5)
  && fmt.formatRange(-2, -5) !== fmt.formatRange(-2, 5);
