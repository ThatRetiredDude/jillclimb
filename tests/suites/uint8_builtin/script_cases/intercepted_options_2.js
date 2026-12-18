var log = "",
  a = Uint8Array.fromHex("ff"),
  p = new Proxy(
    {},
    {
      get: function(t, k, r) {
        if (r !== p) throw 1;
        log += k;
        if (k === "alphabet") return "base64url";
        return true;
      },
    },
  );
a.toBase64(p) === "_w" && log === "alphabetomitPadding" && a.toHex(p) === "ff"
  && log === "alphabetomitPadding";
