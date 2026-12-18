let log = 0, reason = {}, d = Promise.withResolvers(), w, i = {};
i.next = () => ({ value: d.promise });
