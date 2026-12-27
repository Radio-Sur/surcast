import { keepPreviousData, skipToken, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { campaignsService, type SpotUpload } from "@/lib/services/campaigns";
import type { AdBreakSettings, CampaignSettings, ExportRows, ReportPeriod, UpdateSpot } from "@/types/campaigns";

/** The progress of the day changes with every break. */
const POLL_MS = 30_000;

export function useCampaigns(stationId: string) {
  return useQuery({
    queryKey: ["campaigns", stationId, "list"],
    queryFn: () => campaignsService.list(stationId),
    refetchInterval: POLL_MS,
  });
}

export function useAdBreaks(stationId: string) {
  return useQuery({
    queryKey: ["campaigns", stationId, "breaks"],
    queryFn: () => campaignsService.breaks(stationId),
  });
}

/** Campaigns, breaks and the report depend on each other, and changes can take rows out of the queue. */
function useInvalidateCampaigns(stationId: string) {
  const queryClient = useQueryClient();
  return () => {
    queryClient.invalidateQueries({ queryKey: ["station-queue", stationId] });
    return queryClient.invalidateQueries({ queryKey: ["campaigns", stationId] });
  };
}

/** Creates a campaign, or updates the one with the given `id`. */
export function useSaveCampaign(stationId: string) {
  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: CampaignSettings }) =>
      id ? campaignsService.update(stationId, id, data) : campaignsService.create(stationId, data),
    onSuccess: useInvalidateCampaigns(stationId),
  });
}

export function useDeleteCampaign(stationId: string) {
  return useMutation({
    mutationFn: (id: string) => campaignsService.delete(stationId, id),
    onSuccess: useInvalidateCampaigns(stationId),
  });
}

export function useUploadSpot(stationId: string) {
  return useMutation({
    mutationFn: (upload: SpotUpload) => campaignsService.uploadSpot(stationId, upload),
    onSuccess: useInvalidateCampaigns(stationId),
  });
}

export function useUpdateSpot(stationId: string, campaignId: string) {
  return useMutation({
    mutationFn: ({ id, data }: { id: string; data: UpdateSpot }) =>
      campaignsService.updateSpot(stationId, campaignId, id, data),
    onSuccess: useInvalidateCampaigns(stationId),
  });
}

export function useDeleteSpot(stationId: string, campaignId: string) {
  return useMutation({
    mutationFn: (id: string) => campaignsService.deleteSpot(stationId, campaignId, id),
    onSuccess: useInvalidateCampaigns(stationId),
  });
}

/** Creates a break, or updates the one with the given `id`. */
export function useSaveAdBreak(stationId: string) {
  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: AdBreakSettings }) =>
      id ? campaignsService.updateBreak(stationId, id, data) : campaignsService.createBreak(stationId, data),
    onSuccess: useInvalidateCampaigns(stationId),
  });
}

export function useDeleteAdBreak(stationId: string) {
  return useMutation({
    mutationFn: (id: string) => campaignsService.deleteBreak(stationId, id),
    onSuccess: useInvalidateCampaigns(stationId),
  });
}

/** `period` is null while the dates make no sense. */
export function useCampaignReport(stationId: string, period: ReportPeriod | null) {
  return useQuery({
    queryKey: ["campaigns", stationId, "report", period],
    queryFn: period ? () => campaignsService.report(stationId, period) : skipToken,
    placeholderData: keepPreviousData,
    refetchInterval: POLL_MS,
  });
}

/** `page` counts from 1. */
export function useAdPlays(
  stationId: string,
  campaignId: string,
  period: ReportPeriod,
  { page, perPage }: { page: number; perPage: number },
) {
  return useQuery({
    queryKey: ["campaigns", stationId, "plays", campaignId, period, page, perPage],
    queryFn: () => campaignsService.plays(stationId, campaignId, period, page, perPage),
    placeholderData: keepPreviousData,
  });
}

export function useExportAdPlays(stationId: string, campaignId: string) {
  return useMutation({
    mutationFn: ({ period, rows }: { period: ReportPeriod; rows: ExportRows }) =>
      campaignsService.exportPlays(stationId, campaignId, period, rows),
  });
}
