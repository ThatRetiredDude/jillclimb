cmp({ nanoseconds: 1 }, "PT0S") === 1 && cmp("-PT0.000000001S", "PT0S") === -1;
