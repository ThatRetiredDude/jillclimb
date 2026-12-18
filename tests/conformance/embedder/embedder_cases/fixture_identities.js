import { id as first } from "./é.js";
import { id as again } from "./\u00e9.js";
import { id as second } from "./e\u0301.js";
if (first !== again || first === second) throw new Error();
