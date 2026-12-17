import { readFileSync } from "node:fs";
import { verifyApplication } from "./application-verification.mjs";
try {
  const proof=JSON.parse(readFileSync(0,"utf8"));
  const accepted=await verifyApplication(proof,async (url,req)=>{
    if (url!=="https://api.dingtalk.com/v1.0/oauth2/accessToken" || req.redirect!=="error")
      throw new Error("protocol mismatch");
    const input=JSON.parse(req.body);
    return input.appKey==="local-managed-test-app" && input.appSecret===process.env.SPECUS_OFFLINE_APPLICATION_SECRET
      ? new Response(JSON.stringify({accessToken:"memory-only-test-token",expireIn:60}),{status:200})
      : new Response(null,{status:400});
  });
  process.exitCode=accepted?0:10;
} catch { process.exitCode=11; }

