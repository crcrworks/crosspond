/**
 * Firebase Cloud Messaging HTTP v1 client: a service account's RS256 JWT is
 * exchanged for a short-lived OAuth2 access token, then each message is POSTed
 * to `https://fcm.googleapis.com/v1/projects/{project_id}/messages:send`.
 *
 * Configured by `FCM_SERVICE_ACCOUNT_JSON` (the JSON key Firebase Console
 * downloads for a service account). Unset ⇒ Android targets are decided and
 * logged on /stats, not sent — the same dormant shape as APNs.
 */
import { SignJWT, importPKCS8 } from "jose";

export interface FcmConfig {
  projectId: string;
  clientEmail: string;
  privateKey: string;
  /** Test/local overrides; production uses Google's endpoints. */
  tokenUrl?: string;
  apiBase?: string;
}

export interface FcmResult {
  status: number;
  /** FCM's error code/status on failure (UNREGISTERED, INVALID_ARGUMENT, …). */
  reason?: string;
}

const TOKEN_URL = "https://oauth2.googleapis.com/token";
const API_BASE = "https://fcm.googleapis.com";
const SCOPE = "https://www.googleapis.com/auth/firebase.messaging";
const ACCESS_TOKEN_TTL_MS = 50 * 60 * 1000;

/** Parse a service-account JSON key; malformed/partial keys disable FCM. */
export const parseFcmConfig = (raw: string | undefined): FcmConfig | undefined => {
  if (!raw) return undefined;
  let parsed: Record<string, unknown>;
  try {
    parsed = JSON.parse(raw) as Record<string, unknown>;
  } catch {
    return undefined;
  }
  const projectId = typeof parsed.project_id === "string" ? parsed.project_id : "";
  const clientEmail = typeof parsed.client_email === "string" ? parsed.client_email : "";
  const privateKey = typeof parsed.private_key === "string" ? parsed.private_key : "";
  if (!projectId || !clientEmail || !privateKey) return undefined;
  return { projectId, clientEmail, privateKey };
};

let cached: { key: string; token: string; at: number } | undefined;

/** Exchange the service account assertion for an access token, cached per isolate. */
export const fcmAccessToken = async (cfg: FcmConfig, now = Date.now()): Promise<string> => {
  const key = `${cfg.clientEmail}|${cfg.projectId}|${cfg.tokenUrl ?? TOKEN_URL}`;
  if (cached && cached.key === key && now - cached.at < ACCESS_TOKEN_TTL_MS) return cached.token;
  const privateKey = await importPKCS8(cfg.privateKey.replace(/\\n/g, "\n").trim(), "RS256");
  const assertion = await new SignJWT({ scope: SCOPE })
    .setProtectedHeader({ alg: "RS256", typ: "JWT" })
    .setIssuer(cfg.clientEmail)
    .setAudience(cfg.tokenUrl ?? TOKEN_URL)
    .setIssuedAt(Math.floor(now / 1000))
    .setExpirationTime(Math.floor(now / 1000) + 3600)
    .sign(privateKey);
  const response = await fetch(cfg.tokenUrl ?? TOKEN_URL, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
      assertion
    }).toString()
  });
  if (!response.ok) {
    let detail = "";
    try {
      const body = (await response.json()) as { error?: string; error_description?: string };
      detail = [body.error, body.error_description].filter(Boolean).join(": ");
    } catch {
      detail = "";
    }
    throw new Error(`fcm oauth ${response.status}${detail ? ` ${detail}` : ""}`);
  }
  const body = (await response.json()) as { access_token?: string };
  if (!body.access_token) throw new Error("fcm oauth: no access token");
  cached = { key, token: body.access_token, at: now };
  return body.access_token;
};

/** Tokens FCM says are gone for good — drop them. */
export const isDeadFcmToken = (r: FcmResult): boolean =>
  r.status === 404 || r.reason === "UNREGISTERED";

/** Send one FCM HTTP v1 message. `payload` is the message minus its token. */
export const sendFcm = async (
  cfg: FcmConfig,
  deviceToken: string,
  payload: Record<string, unknown>
): Promise<FcmResult> => {
  const access = await fcmAccessToken(cfg);
  const base = (cfg.apiBase ?? API_BASE).replace(/\/$/, "");
  const response = await fetch(`${base}/v1/projects/${encodeURIComponent(cfg.projectId)}/messages:send`, {
    method: "POST",
    headers: {
      authorization: `Bearer ${access}`,
      "content-type": "application/json"
    },
    body: JSON.stringify({ message: { token: deviceToken, ...payload } })
  });
  if (response.ok) return { status: response.status };
  let reason: string | undefined;
  try {
    const body = (await response.json()) as {
      error?: { status?: string; details?: Array<{ errorCode?: string }> };
    };
    const code = body.error?.details?.find((d) => typeof d.errorCode === "string")?.errorCode;
    reason = code ?? body.error?.status;
  } catch {
    reason = undefined;
  }
  return { status: response.status, reason };
};
