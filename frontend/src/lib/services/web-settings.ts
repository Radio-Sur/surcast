import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { CertificateUpload, WebSettings, WebSettingsUpdate } from "@/types/web";

export function createWebSettingsService(client: HttpClient) {
  return {
    get: () => client.get<WebSettings>("/admin/web"),
    save: (update: WebSettingsUpdate) => client.put<WebSettings>("/admin/web", update),
    uploadCertificate: (upload: CertificateUpload) => client.put<WebSettings>("/admin/web/certificate", upload),
    createCertificate: (names: string[]) => client.post<WebSettings>("/admin/web/certificate/self-signed", { names }),
  };
}

export const webSettingsService = createWebSettingsService(httpClient);
