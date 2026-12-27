import {
  type InfiniteData,
  keepPreviousData,
  skipToken,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { logsService } from "@/lib/services/logs";
import type { AuditQuery, LogEntry, LogPage, LogQuery, LogSource } from "@/types/logs";

const RECONNECT_MS = 2000;

type Pages = InfiniteData<LogPage, number | undefined>;

const logsKey = (query: LogQuery) => ["logs", "entries", query] as const;

/** `query` is null while the filters make no sense. */
export function useLogs(query: LogQuery | null) {
  return useInfiniteQuery({
    queryKey: query ? logsKey(query) : ["logs", "entries", null],
    queryFn: query ? ({ pageParam }) => logsService.list(query, pageParam) : skipToken,
    initialPageParam: undefined as number | undefined,
    getNextPageParam: (last) => (last.has_more ? last.entries.at(-1)?.id : undefined),
    // Newer entries come from the live view; reading all pages again would only move them.
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: 0,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  });
}

/** Starts the list over with the newest entries. */
export function useReloadLogs() {
  const queryClient = useQueryClient();
  return (query: LogQuery) => queryClient.resetQueries({ queryKey: logsKey(query) });
}

/**
 * Adds new entries on top of the list of `useLogs`. `onMissed` is called when the server had to leave some out, so the
 * list has a gap.
 */
export function useLiveLogs(query: LogQuery | null, enabled: boolean, onMissed: () => void) {
  const queryClient = useQueryClient();
  const [connected, setConnected] = useState(false);
  const key = JSON.stringify(query);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `key` stands for the query, which is a new object on every render, like the callback
  useEffect(() => {
    if (!enabled || !query) return;
    const controller = new AbortController();
    const { signal } = controller;
    const newest = () => queryClient.getQueryData<Pages>(logsKey(query))?.pages[0]?.entries[0]?.id ?? 0;
    const add = (entries: LogEntry[]) =>
      queryClient.setQueryData<Pages>(logsKey(query), (data) => {
        if (!data) return data;
        const [first, ...older] = data.pages;
        return { ...data, pages: [{ ...first, entries: [...entries.reverse(), ...first.entries] }, ...older] };
      });

    const follow = async () => {
      while (!signal.aborted) {
        try {
          await logsService.follow(query, newest(), {
            signal,
            onOpen: () => setConnected(true),
            onEvents: (events) => {
              const entries = events.filter(({ name }) => name === "entry").map(({ data }) => JSON.parse(data));
              if (entries.length > 0) add(entries);
              if (events.some(({ name }) => name === "missed")) onMissed();
            },
          });
          // The server ends the stream from time to time to check the account again.
        } catch {
          if (!signal.aborted) setConnected(false);
        }
        await new Promise((resolve) => setTimeout(resolve, RECONNECT_MS));
      }
    };
    void follow();
    return () => {
      controller.abort();
      setConnected(false);
    };
  }, [key, enabled, queryClient]);

  return connected;
}

export function useLogDays() {
  return useQuery({ queryKey: ["logs", "days"], queryFn: () => logsService.days(), refetchInterval: 60_000 });
}

export function useDownloadLog() {
  return useMutation({
    mutationFn: ({ source, date }: { source: LogSource; date: string }) => logsService.download(source, date),
  });
}

const DETAIL_KEY = ["logs", "detail"];

export function useLogDetail() {
  return useQuery({ queryKey: DETAIL_KEY, queryFn: () => logsService.detail() });
}

export function useSetLogDetail() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: logsService.setDetail,
    onSuccess: (saved) => queryClient.setQueryData(DETAIL_KEY, saved),
  });
}

/** `query` is null while the filters make no sense. */
export function useAuditLog(query: AuditQuery | null) {
  return useQuery({
    queryKey: ["audit-log", query],
    queryFn: query ? () => logsService.audit(query) : skipToken,
    placeholderData: keepPreviousData,
    refetchInterval: 30_000,
  });
}
