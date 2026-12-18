export function allocate() {
  return $262.createRealm().evalScript("new ArrayBuffer(67108865).byteLength");
}
