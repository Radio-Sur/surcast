import type { WebSettings } from "@/types/web";

/** Where this server itself answers over HTTPS, for someone who uses `hostname`. */
export function ownHttpsAddress(settings: WebSettings, hostname: string) {
  return `https://${hostname}${settings.https_port === 443 ? "" : `:${settings.https_port}`}`;
}

/** The server opens the port only with a certificate. */
export function isServingHttps(settings: WebSettings) {
  return settings.https_enabled && settings.certificate !== null && settings.error !== "port_unavailable";
}

/**
 * Where the redirect leads, as the server decides it: the public address, or
 * the HTTPS port of the same host. `null` while nothing answers over HTTPS.
 */
export function redirectAddress(settings: WebSettings, hostname: string) {
  if (settings.https_enabled && !isServingHttps(settings)) return null;
  if (settings.public_url.startsWith("https://")) return settings.public_url;
  return settings.https_enabled ? ownHttpsAddress(settings, hostname) : null;
}
