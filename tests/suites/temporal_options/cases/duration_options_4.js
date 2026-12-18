const minus = new Temporal.Duration(0, 0, 0, 0, 0, -1, -30);
minus.round("minute").minutes === -2 && minus.total("minutes") === -1.5;
