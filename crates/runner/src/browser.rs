use std::{
    path::Path,
    process::{Command, Stdio},
};

const GATED_IMPORT: &str = r#"
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { basename } from "node:path";
import { pathToFileURL } from "node:url";
let started = false;
for await (const chunk of process.stdin) {
    if (String(chunk).trim() !== "start") process.exit(2);
    started = true;
    break;
}
if (!started) process.exit(2);
const workspaceId = basename(process.cwd());
if (workspaceId !== process.env.ABTS_ATTEMPT_WORKSPACE_ID) process.exit(2);
console.log(JSON.stringify({ event: "workspace_ready", workspace_id: workspaceId }));
const observer = pathToFileURL(process.argv[1]);
const expectedDigest = process.env.ABTS_REFUND_OBSERVER_DIGEST;
registerHooks({
    load(url, context, nextLoad) {
        if (url !== observer.href) return nextLoad(url, context);
        const source = readFileSync(observer);
        if (createHash("sha256").update(source).digest("hex") !== expectedDigest) {
            throw new Error("refund-web-observer changed before import");
        }
        return { format: "module", shortCircuit: true, source };
    }
});
await import(observer);
"#;

pub fn configure(
    command: &mut Command,
    script: &Path,
    script_digest: &str,
    origin: &str,
    scenario: &str,
    workspace_id: &str,
) {
    command
        .args(["--input-type=module", "--eval", GATED_IMPORT, "--"])
        .arg(script)
        .args([origin, scenario])
        .env("ABTS_REFUND_OBSERVER_DIGEST", script_digest)
        .env("ABTS_ATTEMPT_WORKSPACE_ID", workspace_id)
        .env_remove("COORDINATOR_INSPECTOR_TOKEN")
        .env_remove("COORDINATOR_URL")
        .env_remove("COORDINATOR_ADDR")
        .env_remove("RUNNER_INSPECTOR_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
}
