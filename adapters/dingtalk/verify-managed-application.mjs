import { readFileSync } from "node:fs";
import { verifyApplication } from "./application-verification.mjs";

try {
  const args = JSON.parse(readFileSync(0, "utf8"));
  process.exitCode = (await verifyApplication(args)) ? 0 : 10;
} catch {
  process.exitCode = 11;
}

