// Compare Horizon registry, model, wire capability and shim inventories via MMT.
import { oracle } from "./oracle.ts";
if (import.meta.main) oracle("oracle-diff");
