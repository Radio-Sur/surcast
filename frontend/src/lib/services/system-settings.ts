import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { StorageUsage, SystemSettings } from "@/types/stats";

export function createSystemSettingsService(client: HttpClient) {
  return {
    get: () => client.get<SystemSettings>("/admin/settings"),
    save: (settings: SystemSettings) => client.put<SystemSettings>("/admin/settings", settings),
    usage: () => client.get<StorageUsage>("/admin/settings/usage"),
  };
}

export const systemSettingsService = createSystemSettingsService(httpClient);
