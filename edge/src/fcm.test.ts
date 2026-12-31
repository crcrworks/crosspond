import { describe, expect, it } from "vitest";
import { isDeadFcmToken, parseFcmConfig } from "./fcm";

describe("FCM configuration and results", () => {
  it("reads the service account's project, email and key", () => {
    const cfg = parseFcmConfig(
      JSON.stringify({
        project_id: "zeron-prod",
        client_email: "push@zeron-prod.iam.gserviceaccount.com",
        private_key: "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\n"
      })
    );
    expect(cfg).toEqual({
      projectId: "zeron-prod",
      clientEmail: "push@zeron-prod.iam.gserviceaccount.com",
      privateKey: "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\n"
    });
  });

  it("stays unconfigured for unset, malformed or partial keys", () => {
    expect(parseFcmConfig(undefined)).toBeUndefined();
    expect(parseFcmConfig("not json")).toBeUndefined();
    expect(parseFcmConfig(JSON.stringify({ project_id: "p", client_email: "e" }))).toBeUndefined();
  });

  it("drops only tokens FCM says are gone", () => {
    expect(isDeadFcmToken({ status: 404, reason: "UNREGISTERED" })).toBe(true);
    expect(isDeadFcmToken({ status: 400, reason: "INVALID_ARGUMENT" })).toBe(false);
    expect(isDeadFcmToken({ status: 503 })).toBe(false);
  });
});
