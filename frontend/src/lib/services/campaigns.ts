import { api, httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type {
  AdBreak,
  AdBreakSettings,
  Campaign,
  CampaignReport,
  CampaignSettings,
  ExportRows,
  PaginatedAdPlays,
  ReportPeriod,
  Spot,
  SpotUploadResult,
  UpdateSpot,
} from "@/types/campaigns";
import type { AudioUpload } from "./jingles";
import { queryString } from "./stats";

export interface SpotUpload extends AudioUpload {
  campaignId: string;
}

const campaigns = (stationId: string) => `/stations/${stationId}/campaigns`;
const breaks = (stationId: string) => `/stations/${stationId}/ad-breaks`;

export function createCampaignsService(client: HttpClient) {
  return {
    list: (stationId: string) => client.get<Campaign[]>(campaigns(stationId)),
    create: (stationId: string, data: CampaignSettings) => client.post<Campaign>(campaigns(stationId), data),
    update: (stationId: string, id: string, data: CampaignSettings) =>
      client.put<Campaign>(`${campaigns(stationId)}/${id}`, data),
    delete: (stationId: string, id: string) => client.delete(`${campaigns(stationId)}/${id}`),
    uploadSpot: (stationId: string, { campaignId, file, onProgress, signal }: SpotUpload) => {
      const data = new FormData();
      data.append("file", file);
      return api
        .post<SpotUploadResult>(`${campaigns(stationId)}/${campaignId}/spots`, data, {
          headers: { "Content-Type": "multipart/form-data" },
          signal,
          onUploadProgress: ({ progress }) => onProgress(progress ?? 0),
        })
        .then((response) => response.data);
    },
    updateSpot: (stationId: string, campaignId: string, spotId: string, data: UpdateSpot) =>
      client.put<Spot>(`${campaigns(stationId)}/${campaignId}/spots/${spotId}`, data),
    deleteSpot: (stationId: string, campaignId: string, spotId: string) =>
      client.delete(`${campaigns(stationId)}/${campaignId}/spots/${spotId}`),
    breaks: (stationId: string) => client.get<AdBreak[]>(breaks(stationId)),
    createBreak: (stationId: string, data: AdBreakSettings) => client.post<AdBreak>(breaks(stationId), data),
    updateBreak: (stationId: string, id: string, data: AdBreakSettings) =>
      client.put<AdBreak>(`${breaks(stationId)}/${id}`, data),
    deleteBreak: (stationId: string, id: string) => client.delete(`${breaks(stationId)}/${id}`),
    report: (stationId: string, { from, to }: ReportPeriod) =>
      client.get<CampaignReport[]>(`${campaigns(stationId)}/plays?${queryString({ from, to })}`),
    plays: (stationId: string, campaignId: string, { from, to }: ReportPeriod, page: number, per_page: number) =>
      client.get<PaginatedAdPlays>(
        `${campaigns(stationId)}/${campaignId}/plays?${queryString({ from, to, page, per_page })}`,
      ),
    exportPlays: (stationId: string, campaignId: string, { from, to }: ReportPeriod, rows: ExportRows) =>
      client.getBlob(`${campaigns(stationId)}/${campaignId}/plays/export?${queryString({ from, to, rows })}`),
  };
}

export const campaignsService = createCampaignsService(httpClient);

/** Address of a spot for `<audio>`, which cannot send headers. */
export function spotUrl(stationId: string, campaignId: string, spotId: string, token: string | null) {
  const query = new URLSearchParams({ token: token ?? "" });
  return `/api${campaigns(stationId)}/${campaignId}/spots/${spotId}/file?${query}`;
}
