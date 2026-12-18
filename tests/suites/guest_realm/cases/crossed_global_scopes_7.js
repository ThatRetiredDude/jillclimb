var third = r.child();
third.exec("typeof n") === "undefined" && third.global.Object !== g.Object
  && third.global.Object !== Object;
