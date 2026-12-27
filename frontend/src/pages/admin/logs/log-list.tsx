import ArrowUpward from "@mui/icons-material/ArrowUpward";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLiveLogs, useLogs, useReloadLogs } from "@/hooks/use-logs";
import { reportHttpError } from "@/lib/report-error";
import { LoadError } from "@/pages/admin/tts/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { LogEntry, LogQuery } from "@/types/logs";
import { LogRow } from "./log-row";

/** With more new entries than this the list starts over instead of growing without end. */
const MAX_NEW = 1000;
/** Pixels from the top that still count as the top. */
const TOP = 8;

export function LogList({
  query,
  live,
  filtered,
  stationNames,
}: {
  /** `null` while the filters make no sense. */
  query: LogQuery | null;
  live: boolean;
  filtered: boolean;
  stationNames: Map<string, string>;
}) {
  const { t } = useTranslation("logs");
  const { showError } = useSnackbar();
  const { data, error, refetch, hasNextPage, fetchNextPage, isFetchingNextPage } = useLogs(query);
  const reload = useReloadLogs();
  const list = useRef<HTMLUListElement>(null);
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(new Set());
  /** The newest entry shown while somebody reads further down. Newer ones wait. */
  const [frozenAt, setFrozenAt] = useState<number | null>(null);
  const [gap, setGap] = useState(false);

  const entries = data?.pages.flatMap((page) => page.entries) ?? [];
  const outdated = gap || (data?.pages[0].entries.length ?? 0) > MAX_NEW;
  const connected = useLiveLogs(query, live && !!data && !outdated, () => setGap(true));

  const start =
    frozenAt === null
      ? 0
      : Math.max(
          0,
          entries.findIndex((entry) => entry.id <= frozenAt),
        );
  const newest = entries[start]?.id ?? 0;
  const latest = useRef({ newest, expanded });
  latest.current = { newest, expanded };

  /** New entries come in only at the top and while nothing is open there. */
  const settle = useCallback((open: ReadonlySet<number>) => {
    const reading = open.size > 0 || (list.current?.scrollTop ?? 0) > TOP;
    setFrozenAt((frozen) => (reading ? (frozen ?? latest.current.newest) : null));
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: only a change of these two may start the list over
  useEffect(() => {
    if (!outdated || frozenAt !== null || !query) return;
    setGap(false);
    void reload(query);
  }, [outdated, frozenAt]);

  const toggle = useCallback(
    (id: number) => {
      const next = new Set(latest.current.expanded);
      if (!next.delete(id)) next.add(id);
      setExpanded(next);
      settle(next);
    },
    [settle],
  );

  const showNew = () => {
    setExpanded(new Set());
    setFrozenAt(null);
    list.current?.scrollTo({ top: 0 });
  };

  const loadOlder = async () => {
    const result = await fetchNextPage();
    if (result.isFetchNextPageError) reportHttpError(showError, result.error, "Failed to load older log entries");
  };

  if (!query) return null;
  if (!data) {
    return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={400} />;
  }

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>
      {live && !connected && !outdated && (
        <Typography variant="caption" color="text.secondary" role="status">
          {t("live_connecting")}
        </Typography>
      )}
      <Paper variant="outlined" sx={{ position: "relative", borderRadius: 2, overflow: "hidden" }}>
        {(start > 0 || (outdated && frozenAt !== null)) && (
          <Button
            size="small"
            variant="contained"
            startIcon={<ArrowUpward />}
            onClick={showNew}
            sx={{ position: "absolute", top: 8, left: "50%", transform: "translateX(-50%)", zIndex: 1 }}
          >
            {outdated ? t("new_overflow") : t("new", { count: start })}
          </Button>
        )}
        {entries.length === 0 ? (
          <Typography color="text.secondary" sx={{ py: 6, px: 2, textAlign: "center" }}>
            {t(filtered ? "no_match" : "empty")}
          </Typography>
        ) : (
          <Box
            component="ul"
            ref={list}
            aria-label={t("entries")}
            onScroll={() => settle(expanded)}
            // Reachable with the keyboard, as it scrolls on its own.
            tabIndex={0}
            sx={{
              listStyle: "none",
              m: 0,
              p: 0,
              height: { xs: "70dvh", md: "calc(100dvh - 400px)" },
              minHeight: 360,
              overflowY: "auto",
            }}
          >
            {entries.slice(start).map((entry: LogEntry) => (
              <LogRow
                key={entry.id}
                entry={entry}
                stationName={stationNames.get(String(entry.fields.station_id))}
                expanded={expanded.has(entry.id)}
                onToggle={toggle}
              />
            ))}
            {hasNextPage && (
              <Box component="li" sx={{ p: 1, textAlign: "center" }}>
                <Button onClick={loadOlder} disabled={isFetchingNextPage}>
                  {t(isFetchingNextPage ? "loading_older" : "load_older")}
                </Button>
              </Box>
            )}
          </Box>
        )}
      </Paper>
    </Box>
  );
}
