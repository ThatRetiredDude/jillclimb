import "4";
const privateCallable = globalThis.late;
delete globalThis.late;
throw privateCallable;
