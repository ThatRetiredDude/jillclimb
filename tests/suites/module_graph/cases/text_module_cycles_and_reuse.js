import "1";
export { default as value } from "2";
import data from "2";
import * as ns from "2";
globalThis.read = () => ns.default === data && data;
globalThis.keys = Object.keys(ns).join();
