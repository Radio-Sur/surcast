export type CertificateSource = "self_signed" | "uploaded" | "files";

/** Why HTTPS does not work, or why the configured certificate is not used. */
export type WebProblem =
  | "certificate_unreadable"
  | "key_unreadable"
  | "certificate_invalid"
  | "key_invalid"
  | "key_mismatch"
  | "names_missing"
  | "expired"
  | "not_yet_valid"
  | "port_unavailable";

export interface WebCertificate {
  subject: string;
  issuer: string;
  /** Host names and IP addresses. */
  names: string[];
  not_before: string;
  not_after: string;
  self_signed: boolean;
  fingerprint_sha256: string;
}

export interface EditableWebSettings {
  /** Scheme, host and port; empty when unknown. */
  public_url: string;
  /** Advertise streams as `<public_url>/listen/<mount>`. */
  proxy_streams: boolean;
  https_enabled: boolean;
  certificate_source: CertificateSource;
  certificate_path: string;
  private_key_path: string;
  redirect_to_https: boolean;
}

export interface WebSettings extends EditableWebSettings {
  https_port: number;
  /** The one in use, also while a newer one is broken. */
  certificate: WebCertificate | null;
  error: WebProblem | null;
}

export type WebSettingsUpdate = Partial<EditableWebSettings>;

export interface CertificateUpload {
  certificate_pem: string;
  private_key_pem: string;
}
