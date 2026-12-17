// Non-consuming application authentication. Callback authorization is checked separately.
const endpoint = "https://api.dingtalk.com/v1.0/oauth2/accessToken";

export async function verifyApplication({ clientId, secret }, request = fetch) {
  if (typeof clientId !== "string" || !/^[a-zA-Z0-9_.-]{1,128}$/.test(clientId) ||
      typeof secret !== "string" || secret.length < 1 || Buffer.byteLength(secret, "utf8") > 4096) {
    return false;
  }
  const response = await request(endpoint, {
    method: "POST",
    redirect: "error",
    headers: { "Content-Type": "application/json", Accept: "application/json" },
    body: JSON.stringify({ appKey: clientId, appSecret: secret }),
    signal: AbortSignal.timeout(6000)
  });
  if (response.status !== 200) {
    await response.body?.cancel();
    if (response.status === 400 || response.status === 401 || response.status === 403) return false;
    throw new Error("application verification failed");
  }
  const data = await response.json();
  if (typeof data.accessToken !== "string" || data.accessToken.length < 1 ||
      !Number.isSafeInteger(data.expireIn) || data.expireIn <= 0) {
    throw new Error("application verification returned invalid proof");
  }
  return true;
}

