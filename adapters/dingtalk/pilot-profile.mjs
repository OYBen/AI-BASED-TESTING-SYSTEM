import { randomUUID } from "node:crypto";
import { readFile, rename, rm, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { validatePilotProfile } from "./master-pilot.mjs";

const load = async file => JSON.parse((await readFile(file, "utf8")).replace(/^\uFEFF/, ""));
const [action, output, scopeFile, releaseFile] = process.argv.slice(2);
if (!output || !["stage", "revoke"].includes(action)) {
  throw new Error("Usage: node pilot-profile.mjs stage <profile> <approved-scope> <release-manifest> | revoke <profile>");
}
const target = resolve(output);
const temporary = target + "." + randomUUID() + ".tmp";
const closed = { receiveEnabled: false, sendEnabled: false, masterGuardVerified: false };
try {
  if (action === "stage") {
    if (!scopeFile || !releaseFile) throw new Error("Stage requires approved scope and a release manifest");
    const scope = await load(scopeFile);
    const release = await load(releaseFile);
    const profile = validatePilotProfile({
      ...scope, origin: "http://127.0.0.1:8791",
      releaseSha256: release.binarySha256 ?? release.binariesSha256?.["coordinator.exe"] ?? release.launch?.sha256,
      revision: release.revision ?? release.launch?.revision, ...closed
    });
    // Write only the whitelisted profile fields. Raw credentials and callback URLs stay outside the file.
    const keys = ["origin", "releaseSha256", "revision", "workspaceId", "appId", "corpId", "conversationId",
      "senderStaffId", "chatbotUserId", "robotCode", "approvedCommand", "opensAt", "expiresAt", "sendExpiresAt", "untilRevoked"];
    const staged = Object.fromEntries(keys.map(key => [key, profile[key]]));
    await writeFile(target, JSON.stringify({ ...staged, ...closed, stagedAt: new Date().toISOString() }, null, 2) + "\n",
      { encoding: "utf8", flag: "wx" });
  } else {
    const prior = validatePilotProfile(await load(target));
    const revoked = { ...prior, ...closed, revokedAt: new Date().toISOString() };
    await writeFile(temporary, JSON.stringify(revoked, null, 2) + "\n", { encoding: "utf8", flag: "wx" });
    await rename(temporary, target);
  }
  console.log(JSON.stringify({ outcome: action === "stage" ? "staged_closed" : "revoked", ...closed }));
} finally {
  await rm(temporary, { force: true });
}
