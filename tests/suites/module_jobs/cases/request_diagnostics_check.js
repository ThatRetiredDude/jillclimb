errors.length === 2 && conversions === 2 && errors[0] !== errors[1]
  && errors.every((e, i) => {
    const d = Object.getOwnPropertyDescriptor(e, "message");
    return e instanceof Original && d.writable && !d.enumerable && d.configurable
      && d.value === "loader rejected module " + JSON.stringify(requests[i]);
  }) && hooks === 0;
