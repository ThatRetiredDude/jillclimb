const g = child().global;
function standard(r) {
  return !("ShadowRealm" in r)
    && !("allKeyed" in r.Promise) && !("allSettledKeyed" in r.Promise)
    && typeof r.Promise.all === "function"
    && typeof r.Promise.allSettled === "function";
}
g.Promise !== Promise && standard(g) && standard(globalThis);
