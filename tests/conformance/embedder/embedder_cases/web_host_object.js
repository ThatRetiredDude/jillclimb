let object = $262.IsHTMLDDA;
if (object === undefined || object === null || object !== (object ?? 1))
  throw 1;
if (object || typeof object !== "undefined" || !(object == null)) throw 2;
if (object() !== null || object("") !== null || object?.() !== null) throw 3;
