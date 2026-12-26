import { HttpResponse, http } from "msw";
import type { CertificateUpload, WebCertificate, WebSettings, WebSettingsUpdate } from "@/types/web";

export function fakeCertificate(overrides?: Partial<WebCertificate>): WebCertificate {
  return {
    subject: "radio.example.com",
    issuer: "Test Authority",
    names: ["radio.example.com"],
    not_before: "2026-01-01T00:00:00Z",
    not_after: "2100-01-01T00:00:00Z",
    self_signed: false,
    fingerprint_sha256: "ab".repeat(32),
    ...overrides,
  };
}

const initial: WebSettings = {
  public_url: "",
  proxy_streams: true,
  https_enabled: false,
  certificate_source: "self_signed",
  certificate_path: "",
  private_key_path: "",
  redirect_to_https: false,
  https_port: 3443,
  certificate: null,
  error: null,
};

let settings = initial;

export function seedWebSettings(overrides: Partial<WebSettings>) {
  settings = { ...initial, ...overrides };
}

export function resetWebState() {
  settings = initial;
}

const selfSigned = (names: string[]) =>
  fakeCertificate({ names, subject: names[0], issuer: names[0], self_signed: true });

export const webHandlers = [
  http.get("/api/admin/web", () => HttpResponse.json(settings)),

  http.put("/api/admin/web", async ({ request }) => {
    const update = (await request.json()) as WebSettingsUpdate;
    const moved =
      (update.public_url !== undefined && update.public_url !== settings.public_url) ||
      (update.https_enabled !== undefined && update.https_enabled !== settings.https_enabled);
    settings = {
      ...settings,
      ...(moved && { redirect_to_https: false }),
      ...(update.https_enabled && !settings.certificate && { certificate: selfSigned(["localhost"]) }),
      ...update,
    };
    return HttpResponse.json(settings);
  }),

  http.put("/api/admin/web/certificate", async ({ request }) => {
    const { certificate_pem, private_key_pem } = (await request.json()) as CertificateUpload;
    if (!certificate_pem.includes("BEGIN CERTIFICATE") || !private_key_pem.includes("PRIVATE KEY")) {
      const details = certificate_pem.includes("BEGIN CERTIFICATE") ? "key_invalid" : "certificate_invalid";
      return HttpResponse.json({ code: "CERTIFICATE_INVALID", category: "validation", details }, { status: 400 });
    }
    settings = { ...settings, certificate_source: "uploaded", certificate: fakeCertificate(), error: null };
    return HttpResponse.json(settings);
  }),

  http.post("/api/admin/web/certificate/self-signed", async ({ request }) => {
    const { names } = (await request.json()) as { names: string[] };
    settings = { ...settings, certificate_source: "self_signed", certificate: selfSigned(names), error: null };
    return HttpResponse.json(settings);
  }),
];
