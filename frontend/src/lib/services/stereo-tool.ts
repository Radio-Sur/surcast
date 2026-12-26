import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { StationStereoTool, StereoToolSoftware } from "@/types/stereo-tool";

export function createStereoToolService(client: HttpClient) {
  return {
    software: () => client.get<StereoToolSoftware>("/admin/stereo-tool"),
    /** An empty key removes it. */
    saveLicenseKey: (licenseKey: string) =>
      client.put<StereoToolSoftware>("/admin/stereo-tool", { license_key: licenseKey }),
    install: (file: File) => client.sendFile<StereoToolSoftware>("post", "/admin/stereo-tool/software", file),
    uninstall: () => client.delete("/admin/stereo-tool/software"),
    station: (stationId: string) => client.get<StationStereoTool>(`/stations/${stationId}/stereo-tool`),
    setEnabled: (stationId: string, enabled: boolean) =>
      client.put<StationStereoTool>(`/stations/${stationId}/stereo-tool`, { enabled }),
    uploadPreset: (stationId: string, file: File) =>
      client.sendFile<StationStereoTool>(
        "put",
        `/stations/${stationId}/stereo-tool/preset?file_name=${encodeURIComponent(file.name)}`,
        file,
      ),
    removePreset: (stationId: string) => client.delete(`/stations/${stationId}/stereo-tool/preset`),
  };
}

export const stereoToolService = createStereoToolService(httpClient);
