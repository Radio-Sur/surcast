import { keepPreviousData, useMutation, useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import type { DjStatus } from "@/types/dj";
import { djService } from "./service";

const STATUS_POLL_MS = 5_000;
const RECORDINGS_POLL_MS = 15_000;

export interface TimedDjStatus extends DjStatus {
  /** How far the clock of the server is ahead of the one of the browser, in milliseconds. */
  clockAhead: number;
}

/** Asks again and again while the page is visible, and at once when it becomes visible. */
export function useDjStatus() {
  return useQuery({
    queryKey: ["dj", "status"],
    queryFn: async (): Promise<TimedDjStatus> => {
      const status = await djService.status();
      return { ...status, clockAhead: Date.parse(status.now) - Date.now() };
    },
    refetchInterval: STATUS_POLL_MS,
    refetchOnWindowFocus: "always",
  });
}

export function useDjRecordings(page: number, perPage: number) {
  return useQuery({
    queryKey: ["dj", "recordings", page, perPage],
    queryFn: () => djService.recordings(page, perPage),
    placeholderData: keepPreviousData,
    refetchInterval: RECORDINGS_POLL_MS,
  });
}

/** The server gives them only to the DJ on air. */
export function useDjJingles() {
  return useQuery({ queryKey: ["dj", "jingles"], queryFn: djService.jingles });
}

export function usePlayDjJingle() {
  return useMutation({ mutationFn: djService.playJingle });
}

export function useStopDjJingle() {
  return useMutation({ mutationFn: djService.stopJingle });
}

/** The clock of the browser, once a second. */
export function useNow() {
  const [now, setNow] = useState(Date.now);

  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, []);

  return now;
}

/** Whole seconds until `moment` by the clock of the server, 0 once it has passed. */
export function secondsUntil(moment: string, now: number, clockAhead: number) {
  return Math.max(0, Math.ceil((Date.parse(moment) - now - clockAhead) / 1000));
}
